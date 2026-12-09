"""Embedded libtorrent owner. Only the worker touches handles or the registry."""
import importlib
import json
import os
from pathlib import Path
import queue
import re
import sqlite3
import threading
import time
from concurrent.futures import Future


_UNSET = object()
_DELETE_ALERTS = frozenset({'torrent_deleted_alert', 'torrent_delete_failed_alert'})
_HANDLED_ALERTS = frozenset({
    'save_resume_data_alert', 'save_resume_data_failed_alert', 'torrent_checked_alert',
    'storage_moved_alert', 'storage_moved_failed_alert', 'torrent_finished_alert',
    'metadata_received_alert', 'torrent_paused_alert', 'torrent_error_alert', 'file_error_alert',
})


def _safe_error(value):
    # Native exceptions and alerts may contain tracker secrets even without a URL.
    # Only our own fixed messages are safe to relay to paired clients.
    if isinstance(value, TorrentError):
        return str(value)
    return 'Torrent engine operation failed. Check folder access and available disk space.'


class TorrentError(Exception):
    pass


class TorrentEngine:
    def __init__(self, data_dir, settings):
        self.data_dir = Path(data_dir).resolve()
        self.settings = dict(settings)
        self.ready = False
        self.error = ''
        self._commands = queue.Queue()
        self._thread = None
        self._guard = threading.Lock()
        self._closing = False
        self._started = threading.Event()
        self._handles = {}
        self._deleting = {}
        self._rows = {}
        self._pending = set()
        self._recheck_completed = set()
        self._recheck_checkpoint = set()
        self._metadata_dirty = set()
        self._metadata_checkpoint = set()
        self._recovery_fetches = {}
        self._observed = {}
        self._bases = {}

    def start(self):
        with self._guard:
            if self._thread is None:
                self._thread = threading.Thread(target=self._run, name='CouchCue-torrents', daemon=True)
                self._thread.start()
        if not self._started.wait(30):
            raise TorrentError('Torrent engine startup timed out.')
        if not self.ready:
            raise TorrentError(self.error or 'Torrent engine is unavailable.')
        return self

    def _call(self, method, *args):
        with self._guard:
            if not self.ready or self._closing:
                raise TorrentError(self.error or 'Torrent engine is not running.')
            future = Future()
            self._commands.put((method, args, future))
        # Commands are never abandoned after a timeout: an add must have an unambiguous result.
        return future.result()

    def add(self, torrent, kind):
        return self._call('add', torrent, kind)

    def list_torrents(self, limit=100, offset=0):
        return self._call('list', limit, offset)

    def relocate(self, torrent_id, destination):
        return self._call('relocate', torrent_id.lower(), destination)

    def recover_storage(self, torrent_id, choice):
        return self._call('recover_storage', torrent_id.lower(), choice)

    def remove(self, torrent_id, delete_files=False):
        return self._call('remove', torrent_id.lower(), delete_files)

    def pause(self, torrent_id):
        return self._call('pause', torrent_id.lower())

    def resume(self, torrent_id):
        return self._call('resume', torrent_id.lower())

    def update_settings(self, settings):
        return self._call('settings', dict(settings))

    def close(self):
        with self._guard:
            self._closing = True
            self._commands.put(None)
            thread = self._thread
        if thread and thread is not threading.current_thread():
            thread.join()

    def _lock(self):
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self._lockfile = open(self.data_dir / 'torrents.lock', 'a+b')
        try:
            self._lockfile.seek(0)
            if self._lockfile.read(1) == b'':
                self._lockfile.write(b'0')
                self._lockfile.flush()
            self._lockfile.seek(0)
            if os.name == 'nt':
                import msvcrt
                msvcrt.locking(self._lockfile.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(self._lockfile.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            raise TorrentError('Another Couch Cue process owns this torrent data directory.') from exc

    def _run(self):
        try:
            self._lock()
            self.lt = importlib.import_module('libtorrent')
            version = str(getattr(self.lt, '__version__', '2.1.1')).split('.')
            if version[:3] != ['2', '1', '1']:
                raise TorrentError('Couch Cue requires libtorrent 2.1.1. Run node scripts/setup-python.cjs to repair its runtime.')
            default_folder = Path.home() / 'Downloads' / 'CouchCue'
            if self.settings.get('downloadFolder') and Path(self.settings['downloadFolder']) == default_folder:
                default_folder.mkdir(parents=True, exist_ok=True)
            self.db = sqlite3.connect(self.data_dir / 'torrents.sqlite3')
            self.db.execute('PRAGMA journal_mode=WAL')
            self.db.execute('PRAGMA synchronous=FULL')
            self.db.execute('CREATE TABLE IF NOT EXISTS torrents (id TEXT PRIMARY KEY, record TEXT NOT NULL, resume BLOB)')
            self.db.execute('CREATE TABLE IF NOT EXISTS kept_torrent_paths (hash TEXT PRIMARY KEY, path TEXT NOT NULL)')
            columns = {row[1] for row in self.db.execute('PRAGMA table_info(torrents)')}
            if 'source' not in columns:
                self.db.execute('ALTER TABLE torrents ADD COLUMN source BLOB')
            self.db.commit()
            self.session = self.lt.session(self._session_settings(self.settings))
            rows_loaded = self.db.execute('SELECT id,record,resume,source FROM torrents').fetchall()
            for tid, record, blob, source in rows_loaded:
                row = json.loads(record)
                self._rows[tid] = row
                if row.get('deletion_pending'):
                    row['deletion_pending'] = False
                    row['deletion_failed'] = True
                    row['pause_reason'] = 'manual'
                    row['error'] = 'Deletion was interrupted. Files may remain; review them and retry removal.'
                    self._save(tid, commit=False)
                try:
                    self._restore(tid, row, blob, source=source, commit=False)
                except Exception as exc:
                    row['error'] = 'Recovery failed: ' + _safe_error(exc)
                    self._save(tid, commit=False)
            if rows_loaded:
                self.db.commit()
            with self._guard:
                self.ready = not self._closing
            self._started.set()
            checkpoint = time.monotonic()
            last_policy = checkpoint
            while True:
                if self._closing and self._commands.empty():
                    break
                try:
                    item = self._commands.get(timeout=.2)
                except queue.Empty:
                    item = None
                method = None
                if item is not None:
                    method, args, future = item
                    try:
                        future.set_result(getattr(self, '_cmd_' + method)(*args))
                    except Exception as exc:
                        future.set_exception(exc if isinstance(exc, TorrentError) else TorrentError(_safe_error(exc)))
                self._alerts()
                if self._recovery_fetches:
                    self._recovery_metadata_alerts()
                now = time.monotonic()
                if method != 'list' or now - last_policy >= 0.2:
                    self._policy()
                    last_policy = now
                if now - checkpoint >= 30:
                    self._checkpoint()
                    checkpoint = now
            self.session.pause()
            self._checkpoint()
            deadline = time.monotonic() + 10
            while self._pending and time.monotonic() < deadline:
                self._alerts()
                time.sleep(.05)
            self._checkpoint(request_resume=False)
        except Exception as exc:
            self.error = _safe_error(exc)
        finally:
            with self._guard:
                self.ready = False
            self._started.set()
            for tid in list(self._recovery_fetches):
                self._stop_recovery_metadata(tid)
            if hasattr(self, 'session'):
                # Destroy native handles/session while this thread still owns the directory lock.
                self._handles.clear()
                del self.session
            if hasattr(self, 'db'):
                self.db.close()
            if hasattr(self, '_lockfile'):
                self._lockfile.close()
            while True:
                try:
                    item = self._commands.get_nowait()
                    if item is not None:
                        _, _, future = item
                        future.set_exception(TorrentError(self.error or 'Torrent engine stopped.'))
                except queue.Empty:
                    break

    def _alert_mask(self):
        category = getattr(getattr(self.lt, 'alert', None), 'category_t', None)
        if category is not None:
            return int(category.error_notification | category.storage_notification | category.status_notification)
        return 0x49

    def _session_settings(self, settings):
        downloads = max(1, int(settings.get('maxDownloads', 3)))
        return {'download_rate_limit': max(0, int(settings.get('downloadLimitKiB', 0))) * 1024,
                'upload_rate_limit': max(0, int(settings.get('uploadLimitKiB', 0))) * 1024,
                'active_downloads': downloads, 'active_seeds': 5, 'active_limit': downloads + 5,
                'dont_count_slow_torrents': False,
                'ignore_limits_on_local_network': False,
                'alert_mask': self._alert_mask()}

    def _save(self, tid, blob=None, *, commit=True):
        row = self._rows[tid]
        if blob is None:
            self.db.execute('INSERT INTO torrents(id,record) VALUES (?,?) ON CONFLICT(id) DO UPDATE SET record=excluded.record',
                            (tid, json.dumps(row)))
        else:
            self.db.execute('INSERT INTO torrents(id,record,resume) VALUES (?,?,?) ON CONFLICT(id) DO UPDATE SET record=excluded.record,resume=excluded.resume',
                            (tid, json.dumps(row), blob))
        if commit:
            self.db.commit()

    def _hashes(self, hashes):
        result = {}
        for algorithm in ('v1', 'v2'):
            if getattr(hashes, 'has_' + algorithm, lambda: False)():
                value = str(getattr(hashes, algorithm)).lower()
                if not re.fullmatch('[0-9a-f]{%d}' % (40 if algorithm == 'v1' else 64), value):
                    raise TorrentError('Invalid torrent identity.')
                result[algorithm] = value
        if not result:
            raise TorrentError('Torrent has no supported info hash.')
        return result

    def _source_params(self, magnet=None, source=None):
        try:
            if source is not None:
                info = self.lt.torrent_info(bytes(source))
                params = self.lt.add_torrent_params()
                params.ti = info
                hashes = self._hashes(info.info_hashes())
            else:
                params = self.lt.parse_magnet_uri(magnet)
                hashes = self._hashes(params.info_hashes)
            return params, hashes
        except TorrentError:
            raise
        except Exception as exc:
            raise TorrentError('Invalid torrent source.') from exc

    def _restore(self, tid, row, blob, metadata_info=None, *, source=_UNSET, pre_parsed=None, commit=True):
        if source is _UNSET:
            source = self.db.execute('SELECT source FROM torrents WHERE id=?', (tid,)).fetchone()[0]
        if pre_parsed is not None:
            original, hashes = pre_parsed
        else:
            original, hashes = self._source_params(row.get('magnet'), source)
        if tid not in hashes.values():
            raise TorrentError('Stored torrent identity does not match its source.')
        saved_hashes = row.get('hashes', {})
        if any(saved_hashes.get(k) != v for k, v in hashes.items() if k in saved_hashes):
            raise TorrentError('Stored torrent identity does not match its source.')
        row['hashes'] = {**saved_hashes, **hashes}
        params = None
        if blob:
            try:
                candidate = self.lt.read_resume_data(bytes(blob))
                recovered_hashes = self._hashes(candidate.info_hashes)
                metadata = getattr(candidate, 'ti', None)
                if all(recovered_hashes.get(k) == v for k, v in hashes.items()):
                    if metadata is not None:
                        metadata_hashes = self._hashes(metadata.info_hashes())
                        if not all(metadata_hashes.get(k) == v for k, v in hashes.items()):
                            raise ValueError('Resume metadata identity mismatch')
                        row['hashes'].update(metadata_hashes)
                    if source is None or metadata is not None:
                        if source is not None:
                            # Resume fields can override the original torrent's announce
                            # URLs and web seeds despite an unchanged info hash. The
                            # durable file is authoritative for all outer metadata.
                            candidate.ti = original.ti
                            announces = list(original.ti.trackers())
                            urls = [entry.url for entry in announces]
                            tiers = [entry.tier for entry in announces]
                            candidate.trackers = urls
                            candidate.tracker_tiers = tiers
                            outer = self.lt.bdecode(bytes(source))
                            def seeds(key):
                                values = outer.get(key, [])
                                if isinstance(values, bytes):
                                    values = [values]
                                return [value.decode('utf-8') for value in values]
                            candidate.url_seeds = seeds(b'url-list')
                            candidate.http_seeds = seeds(b'httpseeds')
                            candidate.flags |= (self.lt.torrent_flags.override_trackers |
                                                self.lt.torrent_flags.override_web_seeds)
                        params = candidate
            except Exception:
                pass
        if params is None:
            blob = None
            params = original
            if metadata_info is not None:
                metadata_hashes = self._hashes(metadata_info.info_hashes())
                if not all(metadata_hashes.get(k) == v for k, v in hashes.items()):
                    raise TorrentError('Torrent metadata identity does not match its source.')
                params.ti = metadata_info
        recheck = False
        if row.get('storage_error') and not row.get('recovery_paths') and row.get('destination'):
            row['recovery_paths'] = [row['path'], row['destination']]
        if row.get('moving_to'):
            destination = row['moving_to']
            metadata = getattr(params, 'ti', None)
            if metadata is not None:
                files = metadata.files()
                names = [files.file_path(i) for i in range(files.num_files())]
                source_files = any((Path(row['path']) / name).is_file() for name in names)
                target_files = any((Path(destination) / name).is_file() for name in names)
            else:
                # Without file metadata the destination cannot be distinguished from unrelated media.
                source_files = target_files = True
            if target_files and not source_files:
                row['path'] = destination
                recheck = True
            elif target_files and source_files:
                row['error'] = 'Interrupted move left files in both ' + row['path'] + ' and ' + destination + '. Keep both folders and resolve the move before resuming.'
                row['pause_reason'] = 'storage_error'
                row['storage_error'] = row['error']
                row['recovery_paths'] = [row['path'], destination]
            row['moving_to'] = ''
        params.save_path = row['path']
        params.flags |= self.lt.torrent_flags.auto_managed
        params.flags &= ~self.lt.torrent_flags.paused
        if row.get('pause_reason'):
            params.flags &= ~self.lt.torrent_flags.auto_managed
            params.flags |= self.lt.torrent_flags.paused
        self._observed[tid] = (
            max(int(getattr(params, 'total_downloaded', 0)), row.get('native_downloaded', 0)) if blob else 0,
            max(int(getattr(params, 'total_uploaded', 0)), row.get('native_uploaded', 0)) if blob else 0)
        self._bases[tid] = (int(getattr(params, 'total_downloaded', 0)), int(getattr(params, 'total_uploaded', 0)))
        handle = self.session.add_torrent(params)
        self._handles[tid] = handle
        if row.get('pause_reason'):
            self._stop(handle)
        if recheck or row.get('recovery_recheck') or (blob is None and source is not None):
            handle.force_recheck()
        self._save(tid, commit=commit)

    def _cmd_add(self, torrent, kind):
        if kind not in ('movie', 'tv'):
            raise TorrentError('Torrent kind must be movie or tv.')
        if not isinstance(torrent, dict):
            raise TorrentError('Invalid torrent source.')
        magnet, source = torrent.get('magnetUri'), torrent.get('torrentBytes')
        if (magnet is None) == (source is None):
            raise TorrentError('Provide exactly one torrent source.')
        if magnet is not None:
            if not isinstance(magnet, str) or not magnet or len(magnet) > 16384 or any(ord(c) < 32 for c in magnet):
                raise TorrentError('Invalid magnet link.')
        elif not isinstance(source, bytes) or not source or len(source) > 10 * 1024 * 1024:
            raise TorrentError('Invalid torrent file.')
        params, hashes = self._source_params(magnet, source)
        supplied = torrent.get('hash')
        if supplied is not None and (not isinstance(supplied, str) or supplied.lower() not in hashes.values()):
            raise TorrentError('Advertised info hash does not match the torrent.')
        expected = torrent.get('expectedHashes', {})
        if not isinstance(expected, dict) or any(k not in ('v1', 'v2') or not isinstance(v, str) or hashes.get(k) != v.lower() for k, v in expected.items()):
            raise TorrentError('Advertised info hash does not match the torrent.')
        tid = hashes.get('v1') or hashes['v2']
        for existing_id, existing in self._rows.items():
            existing_hashes = existing.get('hashes', {})
            if existing_id in hashes.values() or any(existing_hashes.get(k) == v for k, v in hashes.items()):
                if existing.get('deletion_pending'):
                    raise TorrentError('Deletion is still pending. Wait for it to finish before adding this torrent.')
                if existing_id not in self._handles:
                    raise TorrentError(existing.get('error') or 'Torrent recovery failed. Resume it to retry.')
                existing.setdefault('hashes', {}).update(hashes)
                self._save(existing_id)
                return {'torrentId': existing_id, 'duplicate': True}
        root = Path(self.settings.get('downloadFolder') or self.data_dir / 'downloads').expanduser().resolve()
        staging = root / '.couchcue-staging' / tid
        staging.mkdir(parents=True, exist_ok=True)
        destination = self.settings.get('moviesFolder' if kind == 'movie' else 'tvFolder') or str(staging)
        kept_path = next((record[0] for value in hashes.values()
                          if (record := self.db.execute('SELECT path FROM kept_torrent_paths WHERE hash=?', (value,)).fetchone())
                          and Path(record[0]).is_dir()), None)
        row = {'magnet': magnet, 'hashes': hashes, 'kind': kind, 'destination': str(Path(destination).expanduser().resolve()),
               'path': kept_path or str(staging), 'pause_reason': '', 'ratio_override': False,
               'downloaded': 0, 'uploaded': 0, 'moving_to': '', 'error': '', 'name': torrent.get('title', tid)}
        self.db.execute('INSERT INTO torrents(id,record,source) VALUES (?,?,?)',
                        (tid, json.dumps(row), source))
        self.db.commit()  # Source and registry commit before native add or acknowledgement.
        self._rows[tid] = row
        try:
            self._restore(tid, row, None, source=source, pre_parsed=(params, hashes))
            self._request_resume(tid)
        except Exception as exc:
            row['error'] = 'Add failed: ' + _safe_error(exc)
            self._save(tid)
            raise TorrentError(row['error']) from exc
        return {'torrentId': tid, 'duplicate': False}

    def _get(self, tid):
        if tid not in self._rows:
            raise TorrentError('This torrent is no longer tracked. Refresh the list.')
        return self._rows[tid], self._handles.get(tid)

    def _stop(self, handle):
        handle.unset_flags(self.lt.torrent_flags.auto_managed)
        handle.pause()

    def _cmd_recover_storage(self, tid, choice):
        row, handle = self._get(tid)
        if row.get('deletion_pending'):
            raise TorrentError('Deletion is still pending.')
        paths = row.get('recovery_paths')
        if not row.get('storage_error') or not paths or choice not in ('source', 'destination'):
            raise TorrentError('No interrupted move is available for that choice.')
        saved = self.db.execute('SELECT resume FROM torrents WHERE id=?', (tid,)).fetchone()
        blob = saved[0] if saved else None
        if not handle:
            self._restore(tid, row, blob)
            handle = self._handles[tid]
        selected = paths[0 if choice == 'source' else 1]
        if not Path(selected).is_dir() or not handle:
            raise TorrentError('The selected folder or torrent is unavailable.')
        if handle.torrent_file() is None:
            if tid not in self._recovery_fetches:
                self._start_recovery_metadata(tid, row)
            return {'message': 'Fetching torrent metadata without downloading files. When it is ready, choose the folder again.'}
        files = handle.torrent_file().files()
        metadata_info = handle.torrent_file()
        names = [Path(files.file_path(i)) for i in range(files.num_files())]
        if not names or any(n.is_absolute() or '..' in n.parts for n in names) or not any((Path(selected) / n).is_file() for n in names):
            raise TorrentError('The selected folder does not contain torrent files.')
        # Keep the original, paused recovery record durable until the replacement
        # handle has been created. A crash at any point preserves both choices.
        self.session.remove_torrent(handle)
        self._handles.pop(tid, None)
        self._pending.discard(tid)
        self._recheck_completed.discard(tid)
        self._recheck_checkpoint.discard(tid)
        self._metadata_checkpoint.discard(tid)
        candidate = {**row, 'path': selected, 'destination': selected, 'pause_reason': 'manual',
                     'error': '', 'storage_error': '', 'recovery_paths': [], 'recovery_recheck': True}
        self._rows[tid] = candidate
        try:
            # Resume data describes the old location and can suppress a full
            # check of the newly selected path. Start from the durable source.
            self._restore(tid, candidate, None, metadata_info=metadata_info)
        except Exception:
            replacement = self._handles.pop(tid, None)
            if replacement:
                try:
                    self.session.remove_torrent(replacement)
                except Exception:
                    pass
            self._rows[tid] = row
            self._save(tid)
            raise
        return {'message': 'Folder selected. Files will be rechecked; resume when ready.'}

    def _start_recovery_metadata(self, tid, row):
        if not row.get('magnet'):
            raise TorrentError('Torrent metadata is unavailable. Check the original torrent source.')
        params, _ = self._source_params(row['magnet'], None)
        # A separate session and scratch directory keep metadata-only traffic
        # away from both folders involved in the interrupted move.
        scratch = self.data_dir / 'recovery-metadata' / tid
        scratch.mkdir(parents=True, exist_ok=True)
        params.save_path = str(scratch)
        params.flags |= self.lt.torrent_flags.upload_mode
        params.flags &= ~(self.lt.torrent_flags.paused | self.lt.torrent_flags.auto_managed)
        settings = self._session_settings(self.settings)
        settings.update(listen_interfaces='0.0.0.0:0', enable_lsd=False, enable_upnp=False, enable_natpmp=False)
        session = self.lt.session(settings)
        handle = session.add_torrent(params)
        row['metadata_error'] = ''
        self._save(tid)
        self._recovery_fetches[tid] = (session, handle, time.monotonic() + 90)

    def _stop_recovery_metadata(self, tid):
        fetch = self._recovery_fetches.pop(tid, None)
        if fetch:
            session, handle, _ = fetch
            try:
                session.remove_torrent(handle)
                session.pause()
            except Exception:
                pass

    def _recovery_metadata_alerts(self):
        for tid, (session, handle, deadline) in list(self._recovery_fetches.items()):
            try:
                session.pop_alerts()
                info = handle.torrent_file()
                if info is not None:
                    target = self._handles[tid]
                    # Zero priorities prevent even empty files from being created
                    # in the original location while metadata is attached.
                    target.prioritize_files([0] * info.files().num_files())
                    target.set_metadata(info.metadata())
                    self._metadata_dirty.add(tid)
                    self._request_resume(tid)
                    self._stop_recovery_metadata(tid)
                elif time.monotonic() >= deadline:
                    self._rows[tid]['metadata_error'] = 'Could not fetch torrent metadata. Check tracker or peer availability, then try again.'
                    self._save(tid)
                    self._stop_recovery_metadata(tid)
            except Exception:
                if tid in self._rows:
                    self._rows[tid]['metadata_error'] = 'Could not fetch torrent metadata. Check tracker or peer availability, then try again.'
                    self._save(tid)
                self._stop_recovery_metadata(tid)

    def _cmd_pause(self, tid):
        row, handle = self._get(tid)
        if row.get('deletion_pending'):
            raise TorrentError('Deletion is still pending.')
        if row.get('storage_error') or row.get('pause_reason') == 'storage_error':
            return {'message': 'Torrent remains paused until storage is recovered.'}
        row['pause_reason'] = 'manual'
        self._save(tid)
        if handle:
            self._stop(handle)
        self._request_resume(tid)
        return {'message': 'Torrent paused.'}

    def _cmd_resume(self, tid):
        row, handle = self._get(tid)
        if row.get('deletion_pending'):
            raise TorrentError('Deletion is still pending.')
        if row.get('storage_error') or row.get('pause_reason') == 'storage_error':
            raise TorrentError(row.get('storage_error') or row['error'])
        if not handle:
            self._restore(tid, row, None)
            handle = self._handles[tid]
        if row.get('pause_reason') in ('ratio', 'seeding_stopped'):
            row['ratio_override'] = True
        if row.get('error') and hasattr(handle, 'clear_error'):
            handle.clear_error()
        handle.set_flags(self.lt.torrent_flags.auto_managed)
        handle.resume()
        row['pause_reason'] = ''
        row['error'] = ''
        self._save(tid)
        self._request_resume(tid)
        return {'message': 'Torrent resumed.'}

    def _cmd_remove(self, tid, delete_files=False):
        row, handle = self._get(tid)
        self._stop_recovery_metadata(tid)
        if row.get('moving_to'):
            raise TorrentError('Wait for the file move to finish before removing this torrent.')
        if row.get('deletion_pending'):
            raise TorrentError('Deletion is still pending.')
        if delete_files and not handle and row.get('deletion_failed'):
            saved = self.db.execute('SELECT resume FROM torrents WHERE id=?', (tid,)).fetchone()
            self._restore(tid, row, saved[0] if saved else None)
            handle = self._handles[tid]
        if delete_files and not handle:
            raise TorrentError('Resume this torrent before removing its data.')
        if delete_files:
            # Persist intent first; after a crash the outcome is unknown, never retry automatically.
            row['deletion_pending'] = True
            row['deletion_failed'] = False
            row['error'] = ''
            self._save(tid)
            try:
                self.session.remove_torrent(handle, self.lt.options_t.delete_files)
            except Exception:
                row['deletion_pending'] = False
                self._save(tid)
                raise
            self._deleting[tid] = handle
            self._handles.pop(tid, None)
            self._pending.discard(tid)
            return {'message': 'Deletion requested. Waiting for confirmation.'}
        if handle:
            self.session.remove_torrent(handle)
        self._forget(tid, keep_files=True)
        return {'message': 'Torrent removed. Downloaded files were kept.'}

    def _forget(self, tid, keep_files=False):
        row = self._rows[tid]
        for value in row.get('hashes', {}).values():
            if keep_files:
                self.db.execute('INSERT OR REPLACE INTO kept_torrent_paths(hash,path) VALUES (?,?)', (value, row['path']))
            else:
                self.db.execute('DELETE FROM kept_torrent_paths WHERE hash=?', (value,))
        self.db.execute('DELETE FROM torrents WHERE id=?', (tid,))
        self.db.commit()
        del self._rows[tid]
        self._handles.pop(tid, None)
        self._deleting.pop(tid, None)
        self._pending.discard(tid)
        self._recheck_completed.discard(tid)
        self._recheck_checkpoint.discard(tid)
        self._metadata_dirty.discard(tid)
        self._metadata_checkpoint.discard(tid)
        self._observed.pop(tid, None)
        self._bases.pop(tid, None)

    def _cmd_settings(self, settings):
        native = self._session_settings(settings)
        self.session.apply_settings(native)
        self.settings = dict(settings)
        for tid, row in self._rows.items():
            if row.get('pause_reason') in ('ratio', 'seeding_stopped'):
                row['pause_reason'] = ''
                handle = self._handles.get(tid)
                if handle:
                    handle.set_flags(self.lt.torrent_flags.auto_managed)
                    handle.resume()
                self._save(tid, commit=False)
        self._policy()
        self._checkpoint()

    def _cmd_relocate(self, tid, destination):
        row, handle = self._get(tid)
        if not isinstance(destination, str) or not destination.strip() or not Path(destination).is_absolute():
            raise TorrentError('Choose an absolute destination folder.')
        destination = str(Path(destination).expanduser().resolve())
        if row.get('storage_error'):
            raise TorrentError(row['storage_error'])
        if row.get('moving_to'):
            raise TorrentError('A move is already in progress.')
        if not handle:
            raise TorrentError('Torrent recovery failed. Resume the torrent before moving it.')
        if handle.status().is_finished:
            self._move(tid, destination)
            message = 'Move requested. Couch Cue is moving the files.' if row.get('moving_to') else 'Already in this folder.'
        else:
            row['destination'] = destination
            self._save(tid)
            message = 'Folder saved. Couch Cue will move the files when the download finishes.'
        return {'message': message}

    def _move(self, tid, destination):
        row, handle = self._get(tid)
        if os.path.normcase(row['path']) == os.path.normcase(destination):
            row['destination'] = destination
            self._save(tid)
            return
        info = handle.torrent_file()
        if info is None:
            raise TorrentError('Torrent metadata is not available yet.')
        files = info.files()
        for index in range(files.num_files()):
            relative = Path(files.file_path(index))
            target = Path(destination) / relative
            # Refuse existing files; native fail_if_exist is an additional conflict check.
            if relative.is_absolute() or '..' in relative.parts or target.exists():
                raise TorrentError('Destination already contains torrent files. Choose another folder.')
        if not Path(destination).is_dir():
            raise TorrentError('Destination folder is unavailable. Reconnect its drive or choose another folder.')
        row['destination'] = destination
        row['moving_to'] = destination
        row['error'] = ''
        self._save(tid)
        try:
            handle.move_storage(destination, self.lt.move_flags_t.fail_if_exist)
        except Exception:
            row['moving_to'] = ''
            self._save(tid)
            raise

    def _counters(self, tid, status):
        base = self._bases.get(tid, (0, 0))
        # all_time counters update on native ticks; session payload counters capture fast transfers.
        current = (max(int(status.all_time_download), base[0] + int(getattr(status, 'total_payload_download', 0))),
                   max(int(status.all_time_upload), base[1] + int(getattr(status, 'total_payload_upload', 0))))
        previous = self._observed.get(tid, (0, 0))
        row = self._rows[tid]
        row['downloaded'] += max(0, current[0] - previous[0])
        row['uploaded'] += max(0, current[1] - previous[1])
        self._observed[tid] = (max(current[0], previous[0]), max(current[1], previous[1]))
        row['native_downloaded'], row['native_uploaded'] = self._observed[tid]

    def _policy(self):
        for tid, handle in list(self._handles.items()):
            row = self._rows[tid]
            status = handle.status()
            self._counters(tid, status)
            if status.is_finished and not row.get('moving_to') and not row.get('error') and os.path.normcase(row['path']) != os.path.normcase(row['destination']):
                try:
                    self._move(tid, row['destination'])
                except Exception as exc:
                    row['error'] = _safe_error(exc)
                    self._save(tid)
            if status.is_finished and not row.get('pause_reason') and not row.get('ratio_override'):
                mode = self.settings.get('seedingMode', 'ratio')
                denominator = max(row['downloaded'], int(status.total_wanted), 1)
                if mode == 'stop' or (mode == 'ratio' and row['uploaded'] / denominator >= float(self.settings.get('seedRatio', 1.0))):
                    row['pause_reason'] = 'seeding_stopped' if mode == 'stop' else 'ratio'
                    self._save(tid)
                    self._stop(handle)
                    self._request_resume(tid)

    def _request_resume(self, tid):
        if tid in self._handles and tid not in self._pending:
            self._pending.add(tid)
            if tid in self._recheck_completed:
                self._recheck_checkpoint.add(tid)
            if tid in self._metadata_dirty:
                self._metadata_checkpoint.add(tid)
            try:
                self._handles[tid].save_resume_data(self.lt.save_resume_flags_t.save_info_dict)
            except Exception:
                self._pending.discard(tid)
                self._recheck_checkpoint.discard(tid)
                self._metadata_checkpoint.discard(tid)

    def _checkpoint(self, request_resume=True):
        tids = list(self._rows)
        for tid in tids:
            if tid in self._handles:
                self._counters(tid, self._handles[tid].status())
            self._save(tid, commit=False)
            if request_resume:
                self._request_resume(tid)
        if tids:
            self.db.commit()

    def _alerts(self):
        for alert in self.session.pop_alerts():
            name = type(alert).__name__
            if name in _DELETE_ALERTS:
                handle = getattr(alert, 'handle', None)
                tid = next((key for key, value in self._deleting.items() if value == handle), None)
                if tid is None:
                    try:
                        hashes = self._hashes(alert.info_hashes)
                        tid = next((key for key in self._deleting if any(v in self._rows[key].get('hashes', {}).values() for v in hashes.values())), None)
                    except Exception:
                        pass
                if tid is not None:
                    if name == 'torrent_deleted_alert':
                        self._forget(tid)
                    else:
                        row = self._rows[tid]
                        self._deleting.pop(tid, None)
                        row['deletion_pending'] = False
                        row['deletion_failed'] = True
                        row['pause_reason'] = 'manual'
                        row['error'] = 'File deletion failed. Files may remain; resume to recover or retry removal.'
                        self._save(tid)
                continue
            if name not in _HANDLED_ALERTS:
                continue
            handle = getattr(alert, 'handle', None)
            tid = next((key for key, value in self._handles.items() if value == handle), None)
            if tid is None:
                continue
            row = self._rows[tid]
            if name == 'save_resume_data_alert':
                self._pending.discard(tid)
                if tid in self._recheck_checkpoint:
                    self._recheck_checkpoint.discard(tid)
                    self._recheck_completed.discard(tid)
                    row.pop('recovery_recheck', None)
                if tid in self._metadata_checkpoint:
                    self._metadata_checkpoint.discard(tid)
                    self._metadata_dirty.discard(tid)
                self._save(tid, bytes(self.lt.write_resume_data_buf(alert.params)))
                if tid in self._recheck_completed or tid in self._metadata_dirty:
                    self._request_resume(tid)
            elif name == 'save_resume_data_failed_alert':
                self._pending.discard(tid)
                self._recheck_checkpoint.discard(tid)
                self._metadata_checkpoint.discard(tid)
            elif name == 'torrent_checked_alert' and row.get('recovery_recheck'):
                # Clear the flag only alongside resume data captured after the check.
                self._recheck_completed.add(tid)
                self._request_resume(tid)
            elif name == 'storage_moved_alert':
                row['path'] = str(alert.storage_path())
                row['moving_to'] = ''
                row['error'] = ''
                self._save(tid)
                self._request_resume(tid)
            elif name == 'storage_moved_failed_alert':
                row['moving_to'] = ''
                row['error'] = 'File move failed: ' + _safe_error(alert.message())
                self._save(tid)
            elif name in ('torrent_finished_alert', 'metadata_received_alert', 'torrent_paused_alert'):
                if name == 'metadata_received_alert':
                    metadata = handle.torrent_file()
                    if metadata is not None:
                        row['hashes'] = self._hashes(metadata.info_hashes())
                self._checkpoint()
            elif name in ('torrent_error_alert', 'file_error_alert'):
                row['error'] = _safe_error(alert.message())
                self._save(tid)

    def _cmd_list(self, limit, offset):
        limit, offset = max(1, min(500, int(limit))), max(0, int(offset))
        result = []
        for tid, row in list(self._rows.items())[offset:offset + limit]:
            handle = self._handles.get(tid)
            status = handle.status() if handle else None
            if status:
                self._counters(tid, status)
            reason = row.get('pause_reason', '')
            error = row.get('error', '')
            complete = bool(status and status.is_finished)
            paused = bool(status and status.flags & self.lt.torrent_flags.paused)
            state = 'Deleting' if row.get('deletion_pending') else 'Error' if error else ('Paused' if reason else ('Queued' if paused else ('Seeding' if complete else 'Downloading')))
            if status and not error and not reason and not paused and not complete and not status.has_metadata:
                state = 'Paused' if reason else 'Downloading metadata'
            if status and not error and not reason and not paused and str(getattr(status, 'state', '')) in ('checking_files', 'checking_resume_data'):
                state = 'Checking files'
            done = int(status.total_wanted_done) if status else 0
            wanted = int(status.total_wanted) if status else 0
            rate = int(status.download_payload_rate) if status else 0
            result.append({'torrent_id': tid, 'name': status.name if status and status.name else row['name'],
                           'action': (None if row.get('deletion_pending') or row.get('storage_error') or reason == 'storage_error' else
                                      'retry' if error else 'resume' if reason else 'pause'),
                           'state': state, # Native progress measures the check operation while verifying files.
                           'progress': min(100, max(0, done / wanted * 100)) if wanted > 0 else 0,
                           'download_payload_rate': rate, 'upload_payload_rate': int(status.upload_payload_rate) if status else 0,
                           'eta': int((wanted - done) / rate) if rate else None,
                           'total_wanted': wanted, 'total_done': done,
                           'num_peers': int(status.num_peers) if status else 0, 'num_seeds': int(status.num_seeds) if status else 0,
                           'is_finished': complete, 'deletion_pending': bool(row.get('deletion_pending')), 'moving': bool(row.get('moving_to')), 'moving_to': row.get('moving_to', ''),
                           'download_location': row['path'], 'move_completed': True, 'move_completed_path': row['destination'],
                           'pause_reason': reason, 'error': error, 'recovery_paths': row.get('recovery_paths', []),
                           'recovery_metadata_fetching': tid in self._recovery_fetches, 'recovery_metadata_error': row.get('metadata_error', ''),
                           'ratio': row['uploaded'] / max(row['downloaded'], wanted, 1),
                           'total_payload_download': row['downloaded'], 'total_payload_upload': row['uploaded'], 'kind': row['kind']})
        return {'items': result, 'total': len(self._rows), 'limit': limit, 'offset': offset}
