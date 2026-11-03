from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import threading
import time
import types
import unittest
from unittest.mock import patch

from torrent_engine import TorrentEngine, TorrentError


HASH = 'a' * 40
MAGNET = 'magnet:?xt=urn:btih:' + HASH


class Hashes:
    v1 = HASH
    def has_v1(self):
        return True


class Handle:
    def __init__(self, session, params):
        self.session = session
        self.path = params.save_path
        self.flags = params.flags
        self.finished = False
        self.down = getattr(params, 'total_downloaded', 0)
        self.up = getattr(params, 'total_uploaded', 0)
        self.calls = []

    def status(self):
        self.calls.append(threading.get_ident())
        return types.SimpleNamespace(all_time_download=self.down, all_time_upload=self.up,
            total_wanted=100, total_wanted_done=100 if self.finished else self.down,
            is_finished=self.finished, progress=1 if self.finished else .25,
            flags=self.flags, has_metadata=True, name='example', download_payload_rate=10,
            upload_payload_rate=2, num_peers=1, num_seeds=1)

    def unset_flags(self, flag):
        self.flags &= ~flag

    def set_flags(self, flag):
        self.flags |= flag

    def pause(self):
        self.flags |= 2

    def resume(self):
        self.flags &= ~2

    def clear_error(self):
        self.error_cleared = True

    def save_resume_data(self, flags):
        params = types.SimpleNamespace(total_downloaded=self.down, total_uploaded=self.up)
        self.session.alerts.append(type('save_resume_data_alert', (), {'handle': self, 'params': params})())

    def torrent_file(self):
        return types.SimpleNamespace(info_hashes=lambda: Hashes(), files=lambda: types.SimpleNamespace(num_files=lambda: 1, file_path=lambda index: 'example.dat'))

    def force_recheck(self):
        self.calls.append("recheck")

    def move_storage(self, destination, flags):
        self.path = destination
        self.session.alerts.append(type('storage_moved_alert', (), {'handle': self, 'storage_path': lambda alert: destination})())


class Session:
    def __init__(self, settings):
        self.settings = settings
        self.handles = []
        self.alerts = []
        self.removed = []

    def add_torrent(self, params):
        handle = Handle(self, params)
        self.handles.append(handle)
        return handle

    def pop_alerts(self):
        alerts, self.alerts = self.alerts, []
        return alerts

    def remove_torrent(self, handle, flags=0):
        self.removed.append((handle, flags))

    def apply_settings(self, settings):
        self.settings.update(settings)

    def pause(self):
        pass


def fake_lt():
    def parse(magnet):
        if magnet != MAGNET:
            raise ValueError('invalid magnet')
        return types.SimpleNamespace(info_hashes=Hashes(), flags=0)
    def read(blob):
        data = json.loads(blob)
        return types.SimpleNamespace(flags=0, info_hashes=Hashes(), **data)
    return types.SimpleNamespace(session=Session, parse_magnet_uri=parse,
        options_t=types.SimpleNamespace(delete_files=1),
        torrent_flags=types.SimpleNamespace(auto_managed=1, paused=2),
        save_resume_flags_t=types.SimpleNamespace(save_info_dict=1),
        move_flags_t=types.SimpleNamespace(fail_if_exist=1), read_resume_data=read,
        write_resume_data_buf=lambda params: json.dumps(vars(params)).encode())


class EngineTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name).resolve()
        self.settings = {'downloadFolder': str(self.root / 'downloads'), 'moviesFolder': str(self.root / 'movies')}
        self.patch = patch('torrent_engine.importlib.import_module', return_value=fake_lt())
        self.patch.start()
        self.engines = []

    def tearDown(self):
        for engine in reversed(self.engines):
            engine.close()
        self.patch.stop()
        self.temp.cleanup()

    def engine(self):
        engine = TorrentEngine(self.root / 'data', self.settings)
        self.engines.append(engine)
        engine.start()
        return engine

    def add(self, engine):
        return engine.add({'hash': HASH, 'magnetUri': MAGNET}, 'movie')

    def wait_for(self, predicate):
        deadline = time.monotonic() + 3
        while not predicate():
            if time.monotonic() > deadline:
                self.fail('engine condition timed out')
            time.sleep(.02)

    def test_add_durable_duplicate_and_captured_destination(self):
        engine = self.engine()
        self.assertFalse(self.add(engine)['duplicate'])
        self.assertTrue(self.add(engine)['duplicate'])
        with closing(sqlite3.connect(self.root / 'data' / 'torrents.sqlite3')) as db:
            row = json.loads(db.execute('SELECT record FROM torrents').fetchone()[0])
        self.assertEqual(row['magnet'], MAGNET)
        self.assertEqual(row['destination'], self.settings['moviesFolder'])
        engine.update_settings({**self.settings, 'moviesFolder': str(self.root / 'other')})
        self.assertEqual(engine.list_torrents()['items'][0]['move_completed_path'], self.settings['moviesFolder'])
        self.assertEqual(engine.session.settings['active_downloads'], 3)
        self.assertEqual(engine.session.settings['active_seeds'], 5)

    def test_readded_torrent_progress_uses_verified_bytes_during_check(self):
        engine = self.engine()
        self.add(engine)
        engine.remove(HASH)
        self.add(engine)
        handle = engine._handles[HASH]
        status = handle.status()
        status.state = 'checking_files'
        status.progress = .417
        status.total_wanted = 1700
        status.total_wanted_done = 130
        with patch.object(handle, 'status', return_value=status):
            row = engine.list_torrents()['items'][0]
            self.assertEqual(row['state'], 'Checking files')
            self.assertAlmostEqual(row['progress'], 130 / 1700 * 100)
            status.total_wanted_done = 0
            self.assertEqual(engine.list_torrents()['items'][0]['progress'], 0)
            status.total_wanted = 0
            self.assertEqual(engine.list_torrents()['items'][0]['progress'], 0)

    def test_manual_pause_survives_restart_and_resume(self):
        engine = self.engine()
        self.add(engine)
        engine.pause(HASH)
        engine.close()
        restarted = self.engine()
        self.assertEqual(restarted.list_torrents()['items'][0]['pause_reason'], 'manual')
        self.assertFalse(restarted._handles[HASH].flags & 1)
        restarted.resume(HASH)
        self.assertEqual(restarted.list_torrents()['items'][0]['pause_reason'], '')
        self.assertTrue(restarted._handles[HASH].flags & 1)

    def test_recovery_actions(self):
        engine = self.engine()
        self.add(engine)
        self.assertEqual(engine.list_torrents()['items'][0]['action'], 'pause')
        engine.pause(HASH)
        self.assertEqual(engine.list_torrents()['items'][0]['action'], 'resume')
        engine._rows[HASH]['error'] = 'failed'
        self.assertEqual(engine.list_torrents()['items'][0]['action'], 'retry')
        engine.resume(HASH)
        self.assertTrue(engine._handles[HASH].error_cleared)
        self.assertEqual(engine.list_torrents()['items'][0]['action'], 'pause')
        engine._rows[HASH].update(error='unsafe', storage_error='unsafe', pause_reason='storage_error')
        self.assertIsNone(engine.list_torrents()['items'][0]['action'])
        engine.pause(HASH)
        with self.assertRaises(TorrentError):
            engine.resume(HASH)
        self.assertEqual(engine._rows[HASH]['error'], 'unsafe')

    def test_failed_add_offers_retry(self):
        engine = self.engine()
        with patch.object(engine.session, 'add_torrent', side_effect=RuntimeError('failed')):
            with self.assertRaises(TorrentError):
                self.add(engine)
        self.assertEqual(engine.list_torrents()['items'][0]['action'], 'retry')
        engine.resume(HASH)
        self.assertEqual(engine.list_torrents()['items'][0]['action'], 'pause')

    def test_ratio_stops_and_explicit_resume_persists_override(self):
        engine = self.engine()
        self.add(engine)
        (self.root / 'completed').mkdir()
        engine.relocate(HASH, str(self.root / 'completed'))
        handle = engine._handles[HASH]
        handle.down, handle.up, handle.finished = 100, 100, True
        self.wait_for(lambda: engine.list_torrents()['items'][0]['pause_reason'] == 'ratio')
        engine.resume(HASH)
        self.wait_for(lambda: engine.list_torrents()['items'][0]['moving'] is False)
        engine.close()
        restarted = self.engine()
        self.assertTrue(restarted._rows[HASH]['ratio_override'])
        self.assertEqual(restarted._rows[HASH]['uploaded'], 100)
        self.assertEqual(restarted._rows[HASH]['pause_reason'], '')

    def test_late_resume_alert_cannot_resurrect_removed_torrent(self):
        engine = self.engine()
        self.add(engine)
        handle = engine._handles[HASH]
        kept = Path(handle.path) / 'example.dat'
        kept.write_bytes(b'keep me')
        engine.remove(HASH)
        handle.save_resume_data(1)
        self.wait_for(lambda: not engine.session.alerts)
        self.assertEqual(engine.list_torrents()['total'], 0)
        with closing(sqlite3.connect(self.root / 'data' / 'torrents.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM torrents').fetchone()[0], 0)
        self.assertEqual(kept.read_bytes(), b'keep me')

    def test_remove_with_data_passes_native_delete_flag(self):
        engine = self.engine()
        self.add(engine)
        handle = engine._handles[HASH]
        engine.remove(HASH, delete_files=True)
        self.assertEqual(engine.session.removed, [(handle, 1)])
        self.assertEqual(engine.list_torrents()['items'][0]['state'], 'Deleting')
        self.assertIsNone(engine.list_torrents()['items'][0]['action'])
        with self.assertRaises(TorrentError):
            self.add(engine)
        engine.session.alerts.append(type('torrent_deleted_alert', (), {'handle': handle})())
        self.wait_for(lambda: engine.list_torrents()['total'] == 0)

    def test_readd_uses_kept_location_after_restart(self):
        engine = self.engine()
        self.add(engine)
        destination = Path(self.settings['moviesFolder'])
        destination.mkdir()
        engine._handles[HASH].finished = True
        self.wait_for(lambda: engine.list_torrents()['items'][0]['download_location'] == str(destination))
        kept = destination / 'example.dat'
        kept.write_bytes(b'keep me')
        engine.remove(HASH)
        engine.close()
        restarted = self.engine()
        self.assertEqual(restarted.list_torrents()['total'], 0)
        self.assertFalse(self.add(restarted)['duplicate'])
        self.assertEqual(restarted._handles[HASH].path, str(destination))
        self.assertEqual(kept.read_bytes(), b'keep me')
        handle = restarted._handles[HASH]
        restarted.remove(HASH, delete_files=True)
        restarted.session.alerts.append(type('torrent_deleted_alert', (), {'handle': handle})())
        self.wait_for(lambda: restarted.list_torrents()['total'] == 0)
        self.add(restarted)
        self.assertIn('.couchcue-staging', restarted._handles[HASH].path)

    def test_native_remove_failure_retains_tracking(self):
        engine = self.engine()
        self.add(engine)
        with patch.object(engine.session, 'remove_torrent', side_effect=RuntimeError('failed')):
            with self.assertRaises(TorrentError):
                engine.remove(HASH, delete_files=True)
        self.assertIn(HASH, engine._handles)
        self.assertFalse(engine._rows[HASH]['deletion_pending'])
        self.assertTrue(self.add(engine)['duplicate'])

    def test_delete_failure_and_interrupted_delete_survive_restart(self):
        engine = self.engine()
        self.add(engine)
        handle = engine._handles[HASH]
        engine.remove(HASH, delete_files=True)
        engine.session.alerts.append(type('torrent_delete_failed_alert', (), {'handle': handle})())
        self.wait_for(lambda: 'failed' in engine.list_torrents()['items'][0]['error'])
        engine.close()
        restarted = self.engine()
        self.assertIn('failed', restarted.list_torrents()['items'][0]['error'])
        restarted.remove(HASH, delete_files=True)
        restarted.close()
        recovered = self.engine()
        item = recovered.list_torrents()['items'][0]
        self.assertIn('interrupted', item['error'])
        self.assertEqual(item['pause_reason'], 'manual')

    def test_delete_failure_can_be_retried_without_resuming_transfers(self):
        engine = self.engine()
        self.add(engine)
        handle = engine._handles[HASH]
        engine.remove(HASH, delete_files=True)
        engine.session.alerts.append(type('torrent_delete_failed_alert', (), {'handle': handle})())
        self.wait_for(lambda: bool(engine._rows[HASH].get('deletion_failed')))
        self.assertNotIn(HASH, engine._handles)
        engine.remove(HASH, delete_files=True)
        self.assertTrue(engine._rows[HASH]['deletion_pending'])
        replacement = engine._deleting[HASH]
        self.assertTrue(replacement.flags & 2)
        engine.session.alerts.append(type('torrent_deleted_alert', (), {'handle': replacement})())
        self.wait_for(lambda: engine.list_torrents()['total'] == 0)

    def test_conflicting_move_is_rejected_without_overwriting(self):
        engine = self.engine()
        self.add(engine)
        engine._handles[HASH].finished = True
        destination = self.root / 'conflict'
        destination.mkdir()
        (destination / 'example.dat').write_bytes(b'original')
        with self.assertRaises(TorrentError):
            engine.relocate(HASH, str(destination))
        self.assertEqual((destination / 'example.dat').read_bytes(), b'original')

    def test_corrupt_resume_falls_back_to_original_magnet(self):
        engine = self.engine()
        self.add(engine)
        engine.close()
        with closing(sqlite3.connect(self.root / 'data' / 'torrents.sqlite3')) as db:
            db.execute('UPDATE torrents SET resume=?', (b'corrupt',))
            db.commit()
        restarted = self.engine()
        self.assertEqual(restarted.list_torrents()['total'], 1)
        self.assertEqual(restarted.list_torrents()['items'][0]['error'], '')

    def test_second_owner_is_rejected_and_lock_released(self):
        engine = self.engine()
        second = TorrentEngine(self.root / 'data', self.settings)
        self.engines.append(second)
        with self.assertRaisesRegex(TorrentError, 'Another Couch Cue'):
            second.start()
        engine.close()
        self.engine()

    def test_old_resume_watermark_does_not_double_count(self):
        engine = self.engine()
        self.add(engine)
        engine._handles[HASH].down = 80
        engine.list_torrents()
        engine.close()
        with closing(sqlite3.connect(self.root / 'data' / 'torrents.sqlite3')) as db:
            db.execute('UPDATE torrents SET resume=?', (json.dumps({'total_downloaded': 50, 'total_uploaded': 0}).encode(),))
            db.commit()
        restarted = self.engine()
        self.assertEqual(restarted.list_torrents()['items'][0]['total_payload_download'], 80)
        restarted._handles[HASH].down = 60
        self.assertEqual(restarted.list_torrents()['items'][0]['total_payload_download'], 80)
        restarted._handles[HASH].down = 90
        self.assertEqual(restarted.list_torrents()['items'][0]['total_payload_download'], 90)

    def test_removed_handle_alert_does_not_apply_to_readded_hash(self):
        engine = self.engine()
        self.add(engine)
        old_handle = engine._handles[HASH]
        engine.remove(HASH)
        self.add(engine)
        old_handle.down = 999
        old_handle.save_resume_data(1)
        self.wait_for(lambda: not engine.session.alerts)
        self.assertEqual(engine.list_torrents()['items'][0]['total_payload_download'], 0)

    def test_missing_completion_folder_reports_error_preserving_staging(self):
        engine = self.engine()
        self.add(engine)
        engine._handles[HASH].finished = True
        self.wait_for(lambda: bool(engine.list_torrents()['items'][0]['error']))
        row = engine.list_torrents()['items'][0]
        self.assertEqual(row['state'], 'Error')
        self.assertIn('.couchcue-staging', row['download_location'])
        self.assertFalse(Path(self.settings['moviesFolder']).exists())

    def test_interrupted_move_without_metadata_is_paused_with_both_paths(self):
        engine = self.engine()
        self.add(engine)
        engine.close()
        with closing(sqlite3.connect(self.root / 'data' / 'torrents.sqlite3')) as db:
            row = json.loads(db.execute('SELECT record FROM torrents').fetchone()[0])
            row['moving_to'] = str(self.root / 'movies')
            db.execute('UPDATE torrents SET record=?', (json.dumps(row),))
            db.commit()
        restarted = self.engine()
        row = restarted.list_torrents()['items'][0]
        self.assertEqual(row['pause_reason'], 'storage_error')
        self.assertIn(str(self.root / 'movies'), row['error'])
        with self.assertRaises(TorrentError):
            restarted.resume(HASH)
        restarted.pause(HASH)
        with self.assertRaises(TorrentError):
            restarted.resume(HASH)
        source, target = row['recovery_paths']
        with self.assertRaises(TorrentError):
            restarted.recover_storage(HASH, 'invalid')
        with self.assertRaises(TorrentError):
            restarted.recover_storage(HASH, 'source')
        Path(source).mkdir(parents=True, exist_ok=True)
        (Path(source) / 'example.dat').write_bytes(b'partial')
        restarted.recover_storage(HASH, 'source')
        self.assertEqual(restarted.list_torrents()['items'][0]['download_location'], source)
        self.assertTrue(restarted._rows[HASH]['recovery_recheck'])
        restarted.close()
        again = self.engine()
        self.assertEqual(again.list_torrents()['items'][0]['pause_reason'], 'manual')
        self.assertTrue((Path(source) / 'example.dat').exists())

    def test_no_completion_destination_keeps_staging(self):
        self.settings.pop('moviesFolder')
        engine = self.engine()
        self.add(engine)
        engine._handles[HASH].finished = True
        self.wait_for(lambda: engine.list_torrents()['items'][0]['is_finished'])
        row = engine.list_torrents()['items'][0]
        self.assertEqual(row['download_location'], row['move_completed_path'])
        self.assertFalse(row['moving'])

    def test_storage_recovery_native_remove_failure_keeps_original_record(self):
        engine = self.engine()
        self.add(engine)
        handle = engine._handles[HASH]
        source = engine._rows[HASH]['path']
        destination = self.root / 'recovery'
        destination.mkdir()
        (destination / 'example.dat').write_bytes(b'kept')
        engine._rows[HASH].update(error='interrupted', storage_error='interrupted',
                                  pause_reason='storage_error', recovery_paths=[source, str(destination)])
        with patch.object(engine.session, 'remove_torrent', side_effect=RuntimeError('native failure')):
            with self.assertRaises(TorrentError):
                engine.recover_storage(HASH, 'destination')
        row = engine._rows[HASH]
        self.assertEqual(row['path'], source)
        self.assertEqual(handle.path, source)
        self.assertEqual(row['recovery_paths'], [source, str(destination)])
        self.assertEqual(row['storage_error'], 'interrupted')

    def test_storage_recovery_clears_recheck_only_after_new_resume_data(self):
        engine = self.engine()
        self.add(engine)
        source = engine._rows[HASH]['path']
        destination = self.root / 'recovery'
        destination.mkdir()
        (destination / 'example.dat').write_bytes(b'kept')
        engine._rows[HASH].update(error='interrupted', storage_error='interrupted',
                                  pause_reason='storage_error', recovery_paths=[source, str(destination)])
        engine.recover_storage(HASH, 'destination')
        self.assertTrue(engine._rows[HASH]['recovery_recheck'])
        handle = engine._handles[HASH]
        engine.session.alerts.append(type('torrent_checked_alert', (), {'handle': handle})())
        self.wait_for(lambda: not engine._rows[HASH].get('recovery_recheck'))
        with closing(sqlite3.connect(self.root / 'data' / 'torrents.sqlite3')) as db:
            record, resume = db.execute('SELECT record,resume FROM torrents WHERE id=?', (HASH,)).fetchone()
        self.assertFalse(json.loads(record).get('recovery_recheck'))
        self.assertTrue(resume)

    def test_storage_recovery_retries_after_replacement_add_fails(self):
        engine = self.engine()
        self.add(engine)
        source = engine._rows[HASH]['path']
        destination = self.root / 'recovery'
        destination.mkdir()
        (destination / 'example.dat').write_bytes(b'kept')
        engine._rows[HASH].update(error='interrupted', storage_error='interrupted',
                                  pause_reason='storage_error', recovery_paths=[source, str(destination)])
        with patch.object(engine.session, 'add_torrent', side_effect=RuntimeError('native failure')):
            with self.assertRaises(TorrentError):
                engine.recover_storage(HASH, 'destination')
        self.assertEqual(engine._rows[HASH]['path'], source)
        self.assertEqual(engine._rows[HASH]['storage_error'], 'interrupted')
        self.assertNotIn(HASH, engine._handles)
        engine.recover_storage(HASH, 'destination')
        self.assertEqual(engine._rows[HASH]['path'], str(destination))

    def test_failed_native_add_is_not_acknowledged_as_duplicate(self):
        engine = self.engine()
        with patch.object(engine.session, 'add_torrent', side_effect=RuntimeError('disk unavailable')):
            with self.assertRaisesRegex(TorrentError, 'folder access'):
                self.add(engine)
        with self.assertRaisesRegex(TorrentError, 'folder access'):
            self.add(engine)
        engine.resume(HASH)
        self.assertTrue(self.add(engine)['duplicate'])

    def test_native_errors_do_not_expose_tracker_urls(self):
        engine = self.engine()
        with patch.object(engine.session, 'add_torrent', side_effect=RuntimeError('failed secret-passkey without a URL')):
            with self.assertRaises(TorrentError) as error:
                self.add(engine)
        self.assertNotIn('secret-passkey', str(error.exception))
        self.assertNotIn('secret-passkey', repr(engine.list_torrents()))

    def test_worker_failure_rejects_all_queued_requests(self):
        engine = self.engine()
        entered, release = threading.Event(), threading.Event()
        def fail_policy():
            entered.set()
            release.wait(3)
            raise RuntimeError('synthetic worker failure')
        failures = []
        def request():
            try:
                engine.list_torrents()
            except TorrentError as error:
                failures.append(str(error))
        with patch.object(engine, '_policy', side_effect=fail_policy):
            self.assertTrue(entered.wait(2))
            threads = [threading.Thread(target=request, daemon=True) for _ in range(12)]
            for thread in threads:
                thread.start()
            release.set()
            for thread in threads:
                thread.join(2)
                self.assertFalse(thread.is_alive(), 'HTTP request was orphaned during worker shutdown')
        self.assertEqual(len(failures), 12)
        self.assertFalse(engine.ready)

    def test_parallel_http_calls_execute_on_owner_thread(self):
        engine = self.engine()
        self.add(engine)
        threads = [threading.Thread(target=engine.list_torrents) for _ in range(12)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(set(engine._handles[HASH].calls), {engine._thread.ident})


if __name__ == '__main__':
    unittest.main()
