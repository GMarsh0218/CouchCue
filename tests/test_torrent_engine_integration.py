"""Local-only native libtorrent test: synthetic payload, no public tracker or swarm."""
from pathlib import Path
from contextlib import closing
import tempfile
import subprocess
import sys
import json
import hashlib
import os
import sqlite3
import time
import unittest

from torrent_engine import TorrentEngine
try:
    import libtorrent as lt
except ImportError:
    lt = None


ISOLATED = {'enable_dht': False, 'enable_lsd': False, 'enable_upnp': False,
            'enable_natpmp': False, 'listen_interfaces': '127.0.0.1:0',
            'outgoing_interfaces': '127.0.0.1', 'allow_multiple_connections_per_ip': True,
            'enable_incoming_utp': False, 'enable_outgoing_utp': False}


class LocalEngine(TorrentEngine):
    def _session_settings(self, settings):
        return {**super()._session_settings(settings), **ISOLATED}

    def _cmd_port(self):
        return self.session.listen_port()

    def _cmd_checkpoint(self):
        self._checkpoint()

    def _cmd_metadata(self, tid):
        info = self._handles[tid].torrent_file()
        return info.priv(), [tracker.url for tracker in info.trackers()]

    def _cmd_effective(self, tid):
        handle = self._handles[tid]
        return [(t['url'], t['tier']) for t in handle.trackers()], list(handle.url_seeds())

    def _cmd_connect(self, tid, endpoint):
        self._handles[tid].connect_peer(endpoint)

    def _cmd_interrupted_move(self, tid, destination):
        row = self._rows[tid]
        self._stop(self._handles[tid])
        row.update(storage_error='interrupted', error='interrupted', pause_reason='storage_error',
                   recovery_paths=[row['path'], destination])
        self._save(tid)

    def _cmd_connect_recovery(self, tid, endpoint):
        self._recovery_fetches[tid][1].connect_peer(endpoint)

    def _cmd_expire_recovery(self, tid):
        session, handle, _ = self._recovery_fetches[tid]
        self._recovery_fetches[tid] = (session, handle, 0)


@unittest.skipUnless(lt, 'native libtorrent runtime is not installed')
class NativeTransferTests(unittest.TestCase):
    def test_magnet_move_recovery_fetches_metadata_without_touching_user_folders(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            seed_dir, destination = root / 'seed', root / 'recovered'
            seed_dir.mkdir()
            destination.mkdir()
            payload = b'recovered magnet data' * 100
            (seed_dir / 'fixture.bin').write_bytes(payload)
            (destination / 'fixture.bin').write_bytes(payload)
            files = lt.file_storage()
            files.add_file('fixture.bin', len(payload))
            creator = lt.create_torrent(files, 16384, flags=lt.create_torrent.v1_only)
            lt.set_piece_hashes(creator, str(seed_dir))
            info = lt.torrent_info(creator.generate())
            seed = lt.session(ISOLATED)
            params = lt.add_torrent_params()
            params.ti, params.save_path = info, str(seed_dir)
            params.flags &= ~(lt.torrent_flags.paused | lt.torrent_flags.auto_managed)
            seed_handle = seed.add_torrent(params)
            engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads')}).start()
            try:
                deadline = time.monotonic() + 15
                while not seed_handle.status().is_seeding or not seed.listen_port():
                    if time.monotonic() > deadline:
                        self.fail('local seed did not start')
                    time.sleep(.05)
                tid = engine.add({'magnetUri': lt.make_magnet_uri(info)}, 'movie')['torrentId']
                engine._call('interrupted_move', tid, str(destination))
                source = Path(engine._rows[tid]['path'])
                (source / 'sentinel.txt').write_bytes(b'unchanged')
                result = engine.recover_storage(tid, 'destination')
                self.assertIn('Fetching', result['message'])
                engine._call('expire_recovery', tid)
                deadline = time.monotonic() + 5
                while engine.list_torrents()['items'][0]['recovery_metadata_fetching']:
                    if time.monotonic() > deadline:
                        self.fail('metadata timeout did not finish')
                    time.sleep(.05)
                self.assertIn('Could not fetch', engine.list_torrents()['items'][0]['recovery_metadata_error'])
                engine.recover_storage(tid, 'destination')
                engine._call('connect_recovery', tid, ('127.0.0.1', seed.listen_port()))
                deadline = time.monotonic() + 15
                while True:
                    row = engine.list_torrents()['items'][0]
                    if not row['recovery_metadata_fetching']:
                        break
                    if time.monotonic() > deadline:
                        self.fail('metadata fetch timed out')
                    time.sleep(.05)
                self.assertEqual(row['recovery_metadata_error'], '')
                self.assertEqual(row['pause_reason'], 'storage_error')
                self.assertEqual((source / 'sentinel.txt').read_bytes(), b'unchanged')
                self.assertEqual({p.name for p in source.iterdir()}, {'sentinel.txt'})
                self.assertEqual((destination / 'fixture.bin').read_bytes(), payload)
                deadline = time.monotonic() + 5
                while tid in engine._metadata_dirty:
                    if time.monotonic() > deadline:
                        self.fail('fetched metadata was not checkpointed')
                    time.sleep(.05)
                engine.close()
                engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads')}).start()
                self.assertIsNotNone(engine._handles[tid].torrent_file())
                engine.recover_storage(tid, 'destination')
                engine.resume(tid)
                deadline = time.monotonic() + 15
                while not engine.list_torrents()['items'][0]['is_finished']:
                    if time.monotonic() > deadline:
                        self.fail('recovered magnet did not verify its files')
                    time.sleep(.05)
                self.assertEqual((destination / 'fixture.bin').read_bytes(), payload)
            finally:
                engine.close()
                seed.remove_torrent(seed_handle)

    def test_storage_recovery_checks_selected_path_and_checkpoints(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            destination = root / 'recovered'
            destination.mkdir()
            payload = b'recovered contents' * 100
            (destination / 'fixture.bin').write_bytes(payload)
            files = lt.file_storage()
            files.add_file('fixture.bin', len(payload))
            creator = lt.create_torrent(files, 16384, flags=lt.create_torrent.v1_only)
            creator.set_hash(0, hashlib.sha1(payload).digest())
            settings = {'downloadFolder': str(root / 'downloads')}
            engine = LocalEngine(root / 'data', settings).start()
            try:
                tid = engine.add({'torrentBytes': lt.bencode(creator.generate())}, 'movie')['torrentId']
                engine._call('interrupted_move', tid, str(destination))
                engine.recover_storage(tid, 'destination')
                engine.resume(tid)
                deadline = time.monotonic() + 15
                while True:
                    row = engine.list_torrents()['items'][0]
                    if row['is_finished'] and not engine._rows[tid].get('recovery_recheck'):
                        break
                    if time.monotonic() > deadline:
                        self.fail('recovered files did not verify and checkpoint: ' + repr(row))
                    time.sleep(.05)
                self.assertEqual(row['download_location'], str(destination))
                engine.close()
                engine = LocalEngine(root / 'data', settings).start()
                self.assertFalse(engine._rows[tid].get('recovery_recheck'))
                self.assertEqual((destination / 'fixture.bin').read_bytes(), payload)
            finally:
                engine.close()

    def test_local_transfer_move_restart_and_keep_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            source = root / 'source'
            source.mkdir()
            destination = root / 'movies'
            destination.mkdir()
            payload = bytes(range(256)) * 2048
            (source / 'fixture.bin').write_bytes(payload)
            files = lt.file_storage()
            files.add_file('fixture.bin', len(payload))
            creator = lt.create_torrent(files, 16384, flags=lt.create_torrent.v1_only)
            lt.set_piece_hashes(creator, str(source))
            info = lt.torrent_info(creator.generate())
            tid = str(info.info_hashes().v1)
            seed = lt.session(ISOLATED)
            params = lt.add_torrent_params()
            params.ti = info
            params.save_path = str(source)
            params.flags &= ~lt.torrent_flags.paused
            params.flags &= ~lt.torrent_flags.auto_managed
            handle = seed.add_torrent(params)
            engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads'),
                                  'moviesFolder': str(destination), 'seedingMode': 'unlimited'})
            try:
                deadline = time.monotonic() + 20
                while not handle.status().is_seeding or not seed.listen_port():
                    if time.monotonic() > deadline:
                        self.fail('local seed did not become ready: ' + repr((handle.status().state, str(handle.status().errc), seed.listen_port())) + ' alerts=' + '; '.join(a.message() for a in seed.pop_alerts()))
                    time.sleep(.05)
                engine.start()
                result = engine.add({'hash': tid, 'torrentBytes': lt.bencode(creator.generate())}, 'movie')
                self.assertFalse(result['duplicate'])
                engine._call('connect', tid, ('127.0.0.1', seed.listen_port()))
                deadline = time.monotonic() + 40
                while True:
                    row = engine.list_torrents()['items'][0]
                    if row['error']:
                        self.fail(row['error'])
                    if row['is_finished'] and not row['moving'] and row['download_location'] == str(destination):
                        break
                    if time.monotonic() > deadline:
                        self.fail('local transfer or completion move timed out: ' + repr(row))
                    time.sleep(.1)
                self.assertEqual((destination / 'fixture.bin').read_bytes(), payload)
                engine.update_settings({**engine.settings, 'seedingMode': 'ratio', 'seedRatio': .001})
                leecher = lt.session(ISOLATED)
                leech_params = lt.add_torrent_params()
                leech_params.ti, leech_params.save_path = info, str(root / 'leecher')
                leech_params.flags &= ~(lt.torrent_flags.paused | lt.torrent_flags.auto_managed)
                leech_handle = leecher.add_torrent(leech_params)
                leech_handle.connect_peer(('127.0.0.1', engine._call('port')))
                deadline = time.monotonic() + 15
                while engine.list_torrents()['items'][0]['pause_reason'] != 'ratio':
                    if time.monotonic() > deadline:
                        self.fail('ratio cutoff did not pause the completed torrent')
                    time.sleep(.05)
                leecher.remove_torrent(leech_handle)
                del leech_handle
                del leecher
                engine.resume(tid)
                self.assertEqual(engine.list_torrents()['items'][0]['pause_reason'], '')
                engine.pause(tid)
                engine.close()
                engine = LocalEngine(root / 'data', engine.settings).start()
                row = engine.list_torrents()['items'][0]
                self.assertEqual(row['pause_reason'], 'manual')
                self.assertEqual(row['download_location'], str(destination))
                self.assertGreaterEqual(row['total_payload_download'], len(payload))
                engine.remove(tid)
                self.assertEqual((destination / 'fixture.bin').read_bytes(), payload)
                engine.close()
                engine = LocalEngine(root / 'data', engine.settings).start()
                self.assertEqual(engine.list_torrents()['total'], 0)
                result = engine.add({'torrentBytes': lt.bencode(creator.generate())}, 'movie')
                self.assertFalse(result['duplicate'])
                deadline = time.monotonic() + 15
                while True:
                    row = engine.list_torrents()['items'][0]
                    self.assertEqual(row['error'], '')
                    self.assertEqual(row['download_location'], str(destination))
                    if row['is_finished']:
                        break
                    if time.monotonic() > deadline:
                        self.fail('readded torrent did not verify kept files: ' + repr(row))
                    time.sleep(.05)
                self.assertEqual(row['total_payload_download'], 0)
                self.assertEqual((destination / 'fixture.bin').read_bytes(), payload)
                engine.remove(tid)
                engine.close()
                # A same-named library file does not establish torrent ownership.
                with closing(sqlite3.connect(root / 'data' / 'torrents.sqlite3')) as db:
                    db.execute('DELETE FROM kept_torrent_paths')
                    db.commit()
                unrelated = b'unrelated library content'
                (destination / 'fixture.bin').write_bytes(unrelated)
                engine = LocalEngine(root / 'data', engine.settings).start()
                engine.add({'torrentBytes': lt.bencode(creator.generate())}, 'movie')
                row = engine.list_torrents()['items'][0]
                self.assertEqual(row['download_location'], str(root / 'downloads' / '.couchcue-staging' / tid))
                self.assertEqual(row['error'], '')
                engine.remove(tid, delete_files=True)
                engine.close()
                self.assertEqual((destination / 'fixture.bin').read_bytes(), unrelated)
            finally:
                engine.close()
                seed.remove_torrent(handle)
                del handle
                del seed

    def test_hybrid_torrent_duplicate_by_v2_magnet(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / 'fixture.bin').write_bytes(b'hybrid fixture')
            files = lt.file_storage()
            files.add_file('fixture.bin', 14)
            creator = lt.create_torrent(files, 16384)
            lt.set_piece_hashes(creator, str(root))
            source = lt.bencode(creator.generate())
            info = lt.torrent_info(source)
            hashes = info.info_hashes()
            self.assertTrue(hashes.has_v1() and hashes.has_v2())
            v1, v2 = str(hashes.v1), str(hashes.v2)
            engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads')}).start()
            try:
                added = engine.add({'torrentBytes': source, 'expectedHashes': {'v1': v1, 'v2': v2}}, 'movie')
                duplicate = engine.add({'magnetUri': 'magnet:?xt=urn:btmh:1220' + v2}, 'movie')
                self.assertEqual(duplicate, {'torrentId': added['torrentId'], 'duplicate': True})
                engine.close()
                engine = LocalEngine(root / 'data', engine.settings).start()
                duplicate = engine.add({'magnetUri': 'magnet:?xt=urn:btmh:1220' + v2}, 'movie')
                self.assertEqual(duplicate, {'torrentId': added['torrentId'], 'duplicate': True})
            finally:
                engine.close()

    def test_resume_cannot_override_private_trackers_or_web_seeds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / 'fixture.bin').write_bytes(b'private fixture')
            files = lt.file_storage()
            files.add_file('fixture.bin', 15)
            creator = lt.create_torrent(files, 16384, flags=lt.create_torrent.v1_only)
            creator.set_priv(True)
            trackers = ['http://127.0.0.1:1/original-one/announce',
                        'http://127.0.0.1:1/original-two/announce']
            creator.add_tracker(trackers[0], 0)
            creator.add_tracker(trackers[1], 1)
            seed = 'http://127.0.0.1:1/original-web-seed/'
            creator.add_url_seed(seed)
            lt.set_piece_hashes(creator, str(root))
            source = lt.bencode(creator.generate())
            tid = str(lt.torrent_info(source).info_hashes().v1)
            engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads')}).start()
            try:
                engine.add({'torrentBytes': source}, 'movie')
                engine.pause(tid)
                original = engine._call('effective', tid)
                self.assertEqual([t[0] for t in original[0]], trackers)
                self.assertEqual(original[1], [seed])
                engine.close()
                with closing(sqlite3.connect(root / 'data' / 'torrents.sqlite3')) as db:
                    blob = db.execute('SELECT resume FROM torrents').fetchone()[0]
                    self.assertIsNotNone(blob)
                    params = lt.read_resume_data(bytes(blob))
                    params.trackers = ['http://127.0.0.1:1/changed-passkey/announce']
                    params.tracker_tiers = [0]
                    params.url_seeds = ['http://127.0.0.1:1/changed-web-seed/']
                    db.execute('UPDATE torrents SET resume=?', (bytes(lt.write_resume_data_buf(params)),))
                    db.commit()
                engine = LocalEngine(root / 'data', engine.settings).start()
                self.assertEqual(engine._call('effective', tid), original)
                self.assertTrue(engine._call('metadata', tid)[0])
                self.assertEqual(engine.list_torrents()['items'][0]['pause_reason'], 'manual')
            finally:
                engine.close()

    def test_private_torrent_source_survives_corrupt_resume(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            payload = root / 'fixture.bin'
            payload.write_bytes(b'private fixture')
            files = lt.file_storage()
            files.add_file('fixture.bin', payload.stat().st_size)
            creator = lt.create_torrent(files, 16384, flags=lt.create_torrent.v1_only)
            creator.set_priv(True)
            tracker = 'http://127.0.0.1:1/sentinel-passkey/announce'
            creator.add_tracker(tracker, 0)
            lt.set_piece_hashes(creator, str(root))
            source = lt.bencode(creator.generate())
            info = lt.torrent_info(source)
            tid = str(info.info_hashes().v1)
            engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads')}).start()
            try:
                with self.assertRaises(Exception):
                    engine.add({'torrentBytes': source, 'expectedHashes': {'v1': '0' * 40}}, 'movie')
                self.assertEqual(engine.list_torrents()['total'], 0)
                engine.add({'torrentBytes': source}, 'movie')
                self.assertEqual(engine._call('metadata', tid), (True, [tracker]))
                self.assertTrue(engine.add({'magnetUri': lt.make_magnet_uri(info)}, 'movie')['duplicate'])
                self.assertNotIn('sentinel-passkey', repr(engine.list_torrents()))
                engine.pause(tid)
                engine.close()
                with closing(sqlite3.connect(root / 'data' / 'torrents.sqlite3')) as db:
                    self.assertEqual(db.execute('SELECT source FROM torrents').fetchone()[0], source)
                    db.execute('UPDATE torrents SET resume=?', (b'corrupt',))
                    db.commit()
                engine = LocalEngine(root / 'data', engine.settings).start()
                self.assertEqual(engine._call('metadata', tid), (True, [tracker]))
                self.assertEqual(engine.list_torrents()['items'][0]['pause_reason'], 'manual')
                engine.remove(tid)
                with closing(sqlite3.connect(root / 'data' / 'torrents.sqlite3')) as db:
                    self.assertEqual(db.execute('SELECT count(*) FROM torrents').fetchone()[0], 0)
            finally:
                engine.close()

    def test_abrupt_process_exit_recovers_partial_transfer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            source = root / 'source'
            source.mkdir()
            payload = os.urandom(1024 * 1024)
            (source / 'partial.bin').write_bytes(payload)
            files = lt.file_storage()
            files.add_file('partial.bin', len(payload))
            creator = lt.create_torrent(files, 16384, flags=lt.create_torrent.v1_only)
            lt.set_piece_hashes(creator, str(source))
            info = lt.torrent_info(creator.generate())
            tid = str(info.info_hashes().v1)
            seed = lt.session(ISOLATED)
            params = lt.add_torrent_params()
            params.ti, params.save_path = info, str(source)
            params.flags &= ~(lt.torrent_flags.paused | lt.torrent_flags.auto_managed)
            seed_handle = seed.add_torrent(params)
            process = None
            engine = None
            try:
                deadline = time.monotonic() + 10
                while not seed_handle.status().is_seeding or not seed.listen_port():
                    if time.monotonic() > deadline:
                        self.fail('partial fixture seed did not start')
                    time.sleep(.05)
                config = {'data': str(root / 'data'), 'folder': str(root / 'downloads'),
                          'magnet': lt.make_magnet_uri(info), 'tid': tid, 'port': seed.listen_port()}
                script = """
import json, os, sys, time
sys.path.insert(0, 'tests')
from test_torrent_engine_integration import LocalEngine
config=json.loads(sys.argv[1])
engine=LocalEngine(config['data'], {'downloadFolder':config['folder'], 'downloadLimitKiB':64, 'seedingMode':'unlimited'}).start()
engine.add({'hash':config['tid'], 'magnetUri':config['magnet']}, 'movie')
engine._call('connect', config['tid'], ('127.0.0.1',config['port']))
deadline=time.monotonic()+25
while time.monotonic()<deadline:
    row=engine.list_torrents()['items'][0]
    if 32768 < row['total_done'] < row['total_wanted']:
        engine.pause(config['tid'])
        assert engine.list_torrents()['items'][0]['pause_reason']=='manual'
        time.sleep(.2)
        engine.resume(config['tid'])
        engine._call('checkpoint')
        time.sleep(.3)
        os._exit(23)
    time.sleep(.1)
print('partial timeout', row, file=sys.stderr, flush=True)
os._exit(24)
"""
                process = subprocess.Popen([sys.executable, '-c', script, json.dumps(config)], cwd=Path(__file__).resolve().parents[1])
                self.assertEqual(process.wait(timeout=35), 23, 'child must crash during a partial transfer')
                engine = LocalEngine(root / 'data', {'downloadFolder': str(root / 'downloads'), 'seedingMode': 'unlimited'}).start()
                self.assertEqual(engine.list_torrents()['total'], 1)
                engine._call('connect', tid, ('127.0.0.1', seed.listen_port()))
                deadline = time.monotonic() + 25
                while True:
                    row = engine.list_torrents()['items'][0]
                    self.assertFalse(row['error'], row['error'])
                    if row['is_finished']:
                        break
                    if time.monotonic() > deadline:
                        self.fail('partial transfer did not recover after abrupt process exit: ' + repr(row))
                    time.sleep(.1)
                path = Path(engine.list_torrents()['items'][0]['download_location']) / 'partial.bin'
                # Completion describes the native transfer state, not a disk-I/O
                # barrier for external readers. Closing drains outstanding writes
                # before we verify the recovered file, without retrying bad bytes.
                engine.close()
                self.assertEqual(path.read_bytes(), payload)
            finally:
                if process and process.poll() is None:
                    process.kill()
                    process.wait()
                if engine:
                    engine.close()
                seed.remove_torrent(seed_handle)
                del seed_handle
                del seed


if __name__ == '__main__':
    unittest.main()
