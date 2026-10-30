import json
import io
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch, MagicMock
from urllib.request import Request, urlopen
from urllib.error import HTTPError
import server


class PairingCodeTests(unittest.TestCase):
    def setUp(self):
        engine = patch.object(server, 'TorrentEngine')
        engine.start()
        self.addCleanup(engine.stop)
        options = patch.object(server, 'download_options', side_effect=server.default_options)
        options.start()
        self.addCleanup(options.stop)
        for target, value in (('STOPPING', False), ('ENGINE', None)):
            state = patch.object(server, target, value)
            state.start()
            self.addCleanup(state.stop)
        env_patch = patch.dict(os.environ, {'PAIRING_CODE': ''})
        env_patch.start()
        self.addCleanup(env_patch.stop)
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        data_patch = patch.object(server, 'DATA', Path(self.temp.name))
        data_patch.start()
        self.addCleanup(data_patch.stop)
        code_patch = patch.object(server, 'PAIRING_CODE', '')
        code_patch.start()
        self.addCleanup(code_patch.stop)
        self.code_file = server.DATA / 'pairing-code.txt'

    def test_default_is_six_digits_with_leading_zeros_and_is_reused(self):
        with patch.object(server.secrets, 'randbelow', return_value=42) as random:
            server.init_storage()
            self.assertEqual(server.PAIRING_CODE, '000042')
            server.init_storage()
            random.assert_called_once_with(1_000_000)
        self.assertEqual(self.code_file.read_text(), '000042')

    def test_override_accepts_one_or_more_alphanumeric_characters_and_persists(self):
        for code in ('0', 'a', 'Z', '012345', 'AbC123', 'aZ09' * 100):
            with self.subTest(code=code):
                server.init_storage(code)
                self.assertEqual(server.PAIRING_CODE, code)
                self.assertEqual(self.code_file.read_text(), code)
                server.init_storage()
                self.assertEqual(server.PAIRING_CODE, code)

    def test_invalid_override_preserves_saved_code(self):
        server.init_storage('Original123')
        for code in ('', ' ', ' abc', 'abc ', 'a-b', 'a_b', 'a\nb', 'é', '１２３', 123):
            with self.subTest(code=code), self.assertRaisesRegex(ValueError, 'one or more'):
                server.init_storage(code)
            self.assertEqual(server.PAIRING_CODE, 'Original123')
            self.assertEqual(self.code_file.read_text(), 'Original123')

    def test_existing_legacy_code_is_preserved(self):
        self.code_file.write_text('0123456789abcdef\n')
        server.init_storage()
        self.assertEqual(server.PAIRING_CODE, '0123456789abcdef')

    def test_cli_override_reaches_initialization(self):
        with patch.object(server, 'init_storage') as init, patch.object(server, 'ThreadingHTTPServer') as http, patch.object(server.socket, 'getaddrinfo', return_value=[]):
            http.return_value.serve_forever.side_effect = KeyboardInterrupt
            server.main(['--pairing-code', 'Ab1'])
            init.assert_called_once_with('Ab1')
            http.return_value.server_close.assert_called_once()

    def test_cli_invalid_override_exits_before_starting_server(self):
        with patch.object(server, 'ThreadingHTTPServer') as http, patch('sys.stderr'):
            with self.assertRaises(SystemExit) as error:
                server.main(['--pairing-code', 'bad-code'])
            self.assertEqual(error.exception.code, 2)
            http.assert_not_called()
        self.assertFalse(self.code_file.exists())

    def test_invalid_port_exits_cleanly_before_binding_or_storage(self):
        for port in ('abc', '', '0', '-1', '65536', '8000.0'):
            with self.subTest(port=port), patch.dict(os.environ, {'PORT': port}), patch.object(server, 'ThreadingHTTPServer') as http, patch.object(server, 'init_storage') as init, patch('sys.stderr', new_callable=io.StringIO) as stderr:
                with self.assertRaises(SystemExit) as error:
                    server.main([])
                self.assertEqual(error.exception.code, 2)
                self.assertIn('PORT must be an integer between 1 and 65535', stderr.getvalue())
                http.assert_not_called()
                init.assert_not_called()

    def test_legacy_database_migration_preserves_receipt_and_marks_outcome_unknown(self):
        item = {'id': '1', 'kind': 'tv', 'title': 'Legacy'}
        with server.database() as db:
            db.execute('CREATE TABLE selections (id TEXT PRIMARY KEY, created TEXT, payload TEXT)')
            db.execute('INSERT INTO selections VALUES (?,?,?)', ('legacy', '2020', json.dumps(item)))
        server.init_storage('abc')
        server.init_storage('abc')
        with patch.object(server, 'on_selection') as hook:
            result = server.receive_selection(item, 'legacy')
        self.assertTrue(result['duplicate'])
        self.assertEqual(result['handlerStatus'], 'unknown')
        hook.assert_not_called()

    def test_environment_pairing_code_and_cli_precedence(self):
        with patch.dict(os.environ, {'PAIRING_CODE': 'Env123'}), patch.object(server, 'init_storage') as init, patch.object(server, 'ThreadingHTTPServer') as http, patch.object(server.socket, 'getaddrinfo', return_value=[]):
            http.return_value.serve_forever.side_effect = KeyboardInterrupt
            server.main([])
            init.assert_called_with('Env123')
            server.main(['--pairing-code', 'Cli456'])
            init.assert_called_with('Cli456')

    def test_busy_port_does_not_replace_saved_pairing_code(self):
        server.init_storage('Original123')
        with patch.object(server, 'ThreadingHTTPServer', side_effect=OSError('Address in use')), patch('sys.stderr', new_callable=io.StringIO) as stderr:
            with self.assertRaises(SystemExit) as error:
                server.main(['--pairing-code', 'Replacement456'])
            self.assertEqual(error.exception.code, 2)
            self.assertIn('Stop the existing Couch Cue server', stderr.getvalue())
        self.assertEqual(self.code_file.read_text(), 'Original123')
        self.assertEqual(server.PAIRING_CODE, 'Original123')

    def test_listener_cannot_be_shared_by_a_second_server(self):
        with server.ThreadingHTTPServer(('127.0.0.1', 0), server.Handler) as first:
            with self.assertRaises(OSError):
                server.ThreadingHTTPServer(first.server_address, server.Handler)

    def test_tray_stop_event_closes_listener_and_engine(self):
        stop = threading.Event()
        listener = server.ThreadingHTTPServer(('127.0.0.1', 0), server.Handler)
        engine = MagicMock(ready=True)
        with patch.object(server, 'TorrentEngine', return_value=engine), \
                patch.object(server, 'ThreadingHTTPServer', return_value=listener), \
                patch.object(server.socket, 'getaddrinfo', return_value=[]):
            worker = threading.Thread(target=server.main,
                                      kwargs={'argv': [], 'on_ready': lambda _: stop.set(), 'stop_event': stop},
                                      daemon=True)
            worker.start()
            worker.join(5)
            self.assertFalse(worker.is_alive(), 'stop event should shut down HTTP and torrent engine')
            engine.start.assert_called_once()
            engine.close.assert_called_once()
            self.assertEqual(listener.fileno(), -1)
            self.assertIsNone(server.ENGINE)

    def test_failed_engine_start_keeps_server_available_and_closes_it(self):
        engine = MagicMock(ready=False, error='Missing native dependency')
        engine.start.side_effect = server.TorrentError(engine.error)
        with patch.object(server, 'TorrentEngine', return_value=engine), \
                patch.object(server, 'ThreadingHTTPServer') as http, \
                patch.object(server.socket, 'getaddrinfo', return_value=[]):
            http.return_value.serve_forever.side_effect = KeyboardInterrupt
            server.main([])
            http.return_value.serve_forever.assert_called_once()
            engine.close.assert_called_once()

    def test_missing_hostname_address_does_not_prevent_startup_or_cleanup(self):
        engine = MagicMock(ready=True)
        with patch.object(server, 'TorrentEngine', return_value=engine), \
                patch.object(server, 'ThreadingHTTPServer') as http, \
                patch.object(server.socket, 'getaddrinfo', side_effect=OSError('offline')):
            http.return_value.serve_forever.side_effect = KeyboardInterrupt
            server.main([])
            http.return_value.serve_forever.assert_called_once()
            engine.close.assert_called_once()



class ServerTests(unittest.TestCase):
    def setUp(self):
        env = patch.dict(os.environ, {k: v for k, v in os.environ.items() if k not in ('PROWLARR_URL', 'PROWLARR_API_KEY', 'TMDB_READ_ACCESS_TOKEN')}, clear=True)
        env.start()
        self.addCleanup(env.stop)
        for target, value in (('STOPPING', False), ('ENGINE', None)):
            state = patch.object(server, target, value)
            state.start()
            self.addCleanup(state.stop)
        self.temp = tempfile.TemporaryDirectory()
        self.data_patch = patch.object(server, 'DATA', Path(self.temp.name))
        self.data_patch.start()
        server.init_storage()
        server.FAILURES.clear()
        self.http = server.ThreadingHTTPServer(('127.0.0.1', 0), server.Handler)
        self.thread = threading.Thread(target=self.http.serve_forever, daemon=True)
        self.thread.start()
        self.url = f'http://127.0.0.1:{self.http.server_port}'

    def tearDown(self):
        self.http.shutdown()
        self.http.server_close()
        self.thread.join()
        self.data_patch.stop()
        self.temp.cleanup()

    def call(self, path, body=None, code=None, origin=None):
        headers = {'Content-Type': 'application/json', 'X-Pairing-Code': code if code is not None else server.PAIRING_CODE}
        if origin:
            headers['Origin'] = origin
        req = Request(self.url + path, data=json.dumps(body).encode() if body is not None else None, headers=headers)
        with urlopen(req) as response:
            return json.load(response)

    def test_remote_devices_cannot_change_or_browse_folders(self):
        original = server.download_options()
        with patch.object(server.Handler, 'can_manage_folders', return_value=False):
            status = self.call('/api/status')
            self.assertFalse(status['canManageFolders'])
            self.assertFalse(status['torrentMoveEnabled'])
            self.assertEqual(self.call('/api/options'), original)
            with patch.object(server, 'browse_folders') as browse, patch.object(server, 'relocate_torrent') as move:
                for path, body in [('/api/folders', None),
                                   ('/api/options', {'moviesFolder': self.temp.name}),
                                   ('/api/options', {'tvFolder': ''}),
                                   ('/api/options', {'downloadFolder': self.temp.name, 'maxDownloads': 8}),
                                   ('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': 'moviesFolder'}),
                                   ('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': self.temp.name})]:
                    with self.subTest(path=path, body=body), self.assertRaises(HTTPError) as error:
                        self.call(path, body)
                    self.assertEqual(error.exception.code, 403)
                browse.assert_not_called()
                move.assert_not_called()
            self.assertEqual(self.call('/api/options'), original)
            self.assertEqual(self.call('/api/options', {'maxDownloads': 5})['maxDownloads'], 5)

    def test_library_discovery_requires_pairing_and_local_peer(self):
        result = {'items': [], 'servers': [], 'warnings': []}
        with patch.object(server, 'discover_libraries', return_value=result) as discover:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/media-libraries', code='wrong')
            self.assertEqual(error.exception.code, 401)
            with patch.object(server.Handler, 'can_manage_folders', return_value=False):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/media-libraries')
                self.assertEqual(error.exception.code, 403)
            discover.assert_not_called()
            self.assertEqual(self.call('/api/media-libraries'), result)
            discover.assert_called_once_with()

    def test_folder_permission_uses_socket_peer(self):
        handler = object.__new__(server.Handler)
        for peer, allowed in [('127.0.0.1', True), ('::1', True), ('::ffff:127.0.0.1', True), ('192.168.1.10', False), ('::ffff:192.168.1.10', False)]:
            handler.client_address = (peer, 12345)
            with self.subTest(peer=peer):
                self.assertEqual(handler.can_manage_folders(), allowed)

    def test_remove_requires_pairing_and_valid_id_and_rejects_delete_options(self):
        with patch.object(server, 'remove_torrent', return_value={'message': 'Files kept.'}) as remove:
            for payload, code, status in [({'torrentId': 'ab' * 20}, 'wrong', 401),
                    ({'torrentId': '../invalid'}, None, 400),
                    ({'torrentId': 'a' * 41}, None, 400),
                    ({'torrentId': 'ab' * 20, 'remove_data': True}, None, 400)]:
                with self.subTest(payload=payload, code=code), self.assertRaises(HTTPError) as error:
                    self.call('/api/downloads/remove', payload, code=code)
                self.assertEqual(error.exception.code, status)
            remove.assert_not_called()
            for length in (40, 64):
                self.assertEqual(self.call('/api/downloads/remove', {'torrentId': 'a' * length}), {'message': 'Files kept.'})
                remove.assert_called_with('a' * length, delete_files=False)

    def test_remove_with_data_requires_boolean(self):
        with patch.object(server, 'remove_torrent', return_value={'message': 'Deletion requested.'}) as remove:
            self.call('/api/downloads/remove', {'torrentId': 'a' * 40, 'deleteFiles': True})
            remove.assert_called_once_with('a' * 40, delete_files=True)
            for value in ('true', 1, None):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/downloads/remove', {'torrentId': 'a' * 40, 'deleteFiles': value})
                self.assertEqual(error.exception.code, 400)

    def test_media_folders_are_durable_and_shared(self):
        self.assertEqual(self.call('/api/options'), server.default_options())
        folder = str(Path(self.temp.name).resolve())
        values = {**server.default_options(), 'tvFolder': folder, 'moviesFolder': folder}
        self.assertEqual(self.call('/api/options', {'tvFolder': folder, 'moviesFolder': folder}), values)
        server.init_storage()
        self.assertEqual(self.call('/api/options'), values)
        with self.assertRaises(HTTPError) as error:
            self.call('/api/options', {**values, 'moviesFolder': 'relative/path'})
        self.assertEqual(error.exception.code, 400)
        self.assertEqual(self.call('/api/options'), values)
        self.assertEqual(self.call('/api/options', {'tvFolder': '', 'moviesFolder': ''}), server.default_options())

    def test_pc_folder_browser_and_pairing(self):
        child = Path(self.temp.name) / 'Shows'
        child.mkdir()
        (Path(self.temp.name) / 'not-a-folder.txt').touch()
        from urllib.parse import urlencode
        listing = self.call('/api/folders?' + urlencode({'path': self.temp.name}))
        self.assertEqual(listing['items'], [{'name': 'Shows', 'path': str(child.resolve())}])
        for endpoint, body in (('/api/options', None), ('/api/folders', None),
                               ('/api/options', {'tvFolder': ''}), ('/api/downloads/move', {'torrentId': 'ab' * 20})):
            with self.subTest(endpoint=endpoint), self.assertRaises(HTTPError) as error:
                self.call(endpoint, body, code='wrong')
            self.assertEqual(error.exception.code, 401)
        for value in ('relative/path', str(child / 'missing'), str(Path(self.temp.name) / 'not-a-folder.txt')):
            with self.subTest(value=value), self.assertRaises(HTTPError) as error:
                self.call('/api/folders?' + urlencode({'path': value}))
            self.assertEqual(error.exception.code, 400)

    def test_move_uses_server_saved_or_custom_folder(self):
        folder = str(Path(self.temp.name).resolve())
        self.call('/api/options', {'moviesFolder': folder, 'tvFolder': folder})
        with patch.object(server, 'relocate_torrent', return_value={'message': 'Move requested.'}) as move:
            for key in ('moviesFolder', 'tvFolder', 'custom'):
                result = self.call('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': key, 'destination': folder if key == 'custom' else 'untrusted phone value'})
                self.assertEqual(result['message'], 'Move requested.')
                move.assert_called_with('ab' * 20, folder)
            for payload in ({'torrentId': '../bad', 'folder': 'moviesFolder'},
                            {'torrentId': 'ab' * 20, 'folder': 'invalid'},
                            {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': 'relative'}):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/downloads/move', payload)
                self.assertEqual(error.exception.code, 400)
            self.assertEqual(move.call_count, 3)
        self.call('/api/options', {'moviesFolder': '', 'tvFolder': ''})
        with patch.object(server, 'relocate_torrent') as move, self.assertRaises(HTTPError) as error:
            self.call('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': 'moviesFolder'})
        self.assertEqual(error.exception.code, 400)
        move.assert_not_called()

    def test_pairing_and_cross_origin_protection(self):
        with self.assertRaises(HTTPError) as error:
            self.call('/api/status', code='wrong')
        self.assertEqual(error.exception.code, 401)
        with self.assertRaises(HTTPError) as error:
            self.call('/api/status', origin='http://other.example')
        self.assertEqual(error.exception.code, 403)
        self.assertTrue(self.call('/api/status')['online'])

    def test_options_validate_atomically_and_apply_to_engine(self):
        folder = str(Path(self.temp.name).resolve())
        values = {**server.default_options(), 'downloadFolder': folder,
                  'maxDownloads': 2, 'uploadLimitKiB': 128, 'seedRatio': 1.5}
        engine = MagicMock(ready=True)
        with patch.object(server, 'ENGINE', engine):
            self.assertEqual(self.call('/api/options', values), values)
            engine.update_settings.assert_called_once_with(values)
            for change in ({'maxDownloads': 0}, {'maxDownloads': True}, {'seedRatio': float('nan')},
                           {'downloadLimitKiB': -1}, {'downloadFolder': ''}, {'seedingMode': 'wrong'},
                           {'unexpected': 1}, {'tvFolder': None}):
                with self.subTest(change=change), self.assertRaises(HTTPError) as error:
                    self.call('/api/options', change)
                self.assertEqual(error.exception.code, 400)
                self.assertEqual(self.call('/api/options'), values)
            engine.update_settings.side_effect = server.TorrentError('Unable to apply settings')
            with self.assertRaises(HTTPError):
                self.call('/api/options', {'maxDownloads': 4})
            self.assertEqual(self.call('/api/options'), values)

    def test_pause_resume_validate_auth_and_payload(self):
        engine = MagicMock(ready=True)
        engine.pause.return_value = {'message': 'Paused.'}
        engine.resume.return_value = {'message': 'Resumed.'}
        with patch.object(server, 'ENGINE', engine):
            for action in ('pause', 'resume'):
                endpoint = '/api/downloads/' + action
                for payload, code, expected in [({'torrentId': 'ab' * 20}, 'wrong', 401),
                        ({'torrentId': '../bad'}, None, 400),
                        ({'torrentId': 'ab' * 20, 'delete': True}, None, 400)]:
                    with self.subTest(action=action, payload=payload), self.assertRaises(HTTPError) as error:
                        self.call(endpoint, payload, code=code)
                    self.assertEqual(error.exception.code, expected)
                self.assertIn('message', self.call(endpoint, {'torrentId': 'ab' * 20}))
                getattr(engine, action).assert_called_once_with('ab' * 20)

    def test_engine_unavailable_preserves_status_options_and_inbox(self):
        engine = MagicMock(ready=False, error='Native library is missing. Run setup.')
        with patch.object(server, 'ENGINE', engine):
            status = self.call('/api/status')
            self.assertFalse(status['torrentEngineReady'])
            self.assertFalse(status['torrentMoveEnabled'])
            self.assertIn('Run setup', status['torrentEngineError'])
            self.assertEqual(self.call('/api/inbox')['items'], [])
            self.assertEqual(self.call('/api/options'), server.default_options())
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads')
            self.assertIn('Run setup', json.load(error.exception)['error'])

    def test_shutdown_rejects_mutations(self):
        with patch.object(server, 'STOPPING', True), patch.object(server, 'remove_torrent') as remove:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads/remove', {'torrentId': 'ab' * 20})
            self.assertEqual(error.exception.code, 503)
            remove.assert_not_called()

    def test_legacy_deluge_endpoints_are_removed(self):
        for endpoint, body in (('/api/deluge/torrents', None), ('/api/deluge', {})):
            with self.subTest(endpoint=endpoint), self.assertRaises(HTTPError) as error:
                self.call(endpoint, body)
            self.assertEqual(error.exception.code, 404)

    def test_download_list_requires_pairing_and_proxies_pagination(self):
        with patch.object(server, 'list_torrents', return_value={'items': [], 'total': 0}) as listing:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads', code='wrong')
            self.assertEqual(error.exception.code, 401)
            listing.assert_not_called()
            self.assertEqual(self.call('/api/downloads?offset=100')['items'], [])
            listing.assert_called_once_with(offset=100)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads?offset=-1')
            self.assertEqual(error.exception.code, 400)

    def test_download_list_returns_actionable_connection_error(self):
        with patch.object(server, 'list_torrents', side_effect=server.TorrentError('Download engine unavailable')):
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads')
            self.assertEqual(error.exception.code, 502)
            self.assertIn('Download engine unavailable', json.load(error.exception)['error'])

    def test_integration_settings_require_pairing_and_local_peer_and_redact(self):
        settings = {'prowlarrUrl': 'http://localhost:9696/prefix',
                    'prowlarrApiKey': {'action': 'replace', 'value': 'private-key'},
                    'tmdbReadAccessToken': {'action': 'replace', 'value': 'private-token'}}
        with self.assertRaises(HTTPError) as error:
            self.call('/api/integrations', settings, code='wrong')
        self.assertEqual(error.exception.code, 401)
        local = self.call('/api/integrations', settings)
        self.assertEqual(local['prowlarrUrl'], settings['prowlarrUrl'])
        self.assertNotIn('private-key', repr(local))
        self.assertNotIn('private-token', repr(local))
        with patch.object(server.Handler, 'can_manage_folders', return_value=False):
            remote = self.call('/api/integrations')
            self.assertNotIn('prowlarrUrl', remote)
            self.assertTrue(remote['prowlarrConfigured'])
            self.assertNotIn('private-key', repr(remote))
            self.assertNotIn('private-token', repr(remote))
            for path, body in (('/api/integrations', settings), ('/api/integrations/test', {'provider': 'tmdb'})):
                with self.assertRaises(HTTPError) as error:
                    self.call(path, body)
                self.assertEqual(error.exception.code, 403)

    def test_handoff_is_durable_and_retry_does_not_repeat_hook(self):
        item = {'id': '42', 'source': 'tmdb', 'kind': 'movie', 'title': 'Test title', 'imdbId': 'tt123'}
        payload = {'source': 'tmdb', 'id': '42', 'kind': 'movie', 'requestId': 'a' * 32}
        with patch.object(server, 'details', return_value=item) as lookup, patch.object(server, 'on_selection') as hook:
            receipt = self.call('/api/selections', payload)
            self.assertEqual(receipt['receiptId'], 'a' * 32)
            self.assertTrue(self.call('/api/selections', payload)['duplicate'])
            self.assertEqual(hook.call_count, 1)
            lookup.assert_called_with('movie', '42')
        inbox = self.call('/api/inbox')['items']
        self.assertEqual(len(inbox), 1)
        self.assertEqual(inbox[0]['title'], 'Test title')

    def test_legacy_removed_receipt_retry_is_offline_and_source_aware(self):
        old = {'id': '42', 'kind': 'movie', 'title': 'Legacy', 'imdbId': 'tt1234567'}
        request_id = 'legacy-request-0001'
        with patch.object(server, 'on_selection') as hook:
            server.receive_selection(old, request_id)
            self.call('/api/inbox/remove', {'receiptId': request_id})
            with patch.object(server, 'details', side_effect=AssertionError('provider called')):
                retry = self.call('/api/selections', {'kind': 'movie', 'id': '42', 'requestId': request_id})
                self.assertTrue(retry['duplicate'])
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/selections', {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'requestId': request_id})
                self.assertEqual(error.exception.code, 400)
            hook.assert_called_once()
        self.assertEqual(self.call('/api/inbox')['items'], [])

    def test_missing_source_retry_cannot_reinterpret_legacy_id_as_tmdb(self):
        item = {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'title': 'Current'}
        request_id = 'tmdb-request-00001'
        with patch.object(server, 'on_selection') as hook:
            server.receive_selection(item, request_id)
            with patch.object(server, 'details', side_effect=AssertionError('provider called')):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/selections', {'kind': 'movie', 'id': '42', 'requestId': request_id})
                self.assertEqual(error.exception.code, 400)
            hook.assert_called_once()

    def test_numeric_identity_is_canonical_for_retries_and_inbox(self):
        item = {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'title': 'Current'}
        request_id = 'numeric-request-0001'
        with patch.object(server, 'on_selection') as hook:
            server.receive_selection(item, request_id)
            with patch.object(server, 'details', side_effect=AssertionError('provider called')):
                result = self.call('/api/selections', {'source': 'tmdb', 'kind': 'movie', 'id': '0042', 'requestId': request_id})
                self.assertTrue(result['duplicate'])
            server.receive_selection({**item, 'id': '0042'}, 'numeric-request-0002')
            self.assertEqual(len(self.call('/api/inbox')['items']), 1)
            self.assertEqual(hook.call_count, 2)

    def test_inbox_distinguishes_legacy_and_tmdb_numeric_ids(self):
        with patch.object(server, 'on_selection'):
            server.receive_selection({'kind': 'movie', 'id': '42', 'title': 'Legacy'}, 'legacy')
            server.receive_selection({'source': 'tmdb', 'kind': 'movie', 'id': '42', 'title': 'Current'}, 'current')
        self.assertEqual({item['source'] for item in self.call('/api/inbox')['items']}, {'yts', 'tmdb'})
        self.call('/api/inbox/remove', {'receiptId': 'current'})
        self.assertEqual(self.call('/api/inbox')['items'][0]['source'], 'yts')

    def test_legacy_release_lookup_requires_verified_imdb_mapping(self):
        server.INTEGRATIONS.save({'releaseProvider': 'prowlarr'})
        legacy = {'kind': 'movie', 'id': '42', 'title': 'Legacy', 'imdbId': 'tt1234567'}
        with patch.object(server, 'on_selection'):
            server.receive_selection(legacy, 'legacy')
        client = MagicMock()
        client.find_imdb.return_value = {'source': 'tmdb', 'kind': 'movie', 'id': '88', 'title': 'Mapped', 'imdbId': 'tt9999999'}
        with patch.object(server, 'movie_client', return_value=client), patch.object(server.RELEASES, 'search', return_value={'items': []}) as search:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/releases?receiptId=legacy')
            self.assertEqual(error.exception.code, 409)
            search.assert_not_called()
            client.find_imdb.return_value['imdbId'] = 'tt1234567'
            self.assertEqual(self.call('/api/releases?receiptId=legacy')['items'], [])
            self.assertEqual(search.call_args.args[0]['id'], '88')
            client.details.return_value = client.find_imdb.return_value
            self.call('/api/releases?receiptId=legacy')
            client.details.assert_called_once_with('88')
        self.assertEqual(self.call('/api/inbox')['items'][0]['id'], '42')

    def test_invalid_selection_never_reaches_handler(self):
        with patch.object(server, 'details') as lookup:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/selections', {'kind': 'movie', 'id': '../test', 'requestId': 'a' * 32})
            self.assertEqual(error.exception.code, 400)
            lookup.assert_not_called()

    def test_inbox_shows_latest_receipt_per_title_and_season(self):
        movie = {'id': '42', 'kind': 'movie', 'title': 'Original movie'}
        show = {'id': '42', 'kind': 'tv', 'title': 'TV show'}
        with patch.object(server, 'on_selection'):
            server.receive_selection(movie, 'old')
            server.receive_selection(show, 'all-seasons')
            server.receive_selection({**show, 'season': {'id': '12', 'number': 1}}, 'season-one-old')
            server.receive_selection({**show, 'season': {'id': '13', 'number': 2}}, 'season-two')
            server.receive_selection({**show, 'season': {'id': '12', 'number': 1}}, 'season-one-new')
        with patch.object(server, 'on_selection', side_effect=RuntimeError('test failure')):
            server.receive_selection({**movie, 'title': 'Updated movie'}, 'new')
        items = self.call('/api/inbox')['items']
        self.assertEqual([item['receiptId'] for item in items],
                         ['new', 'season-one-new', 'season-two', 'all-seasons'])
        self.assertEqual(items[0]['title'], 'Updated movie')
        self.assertEqual(items[0]['handlerStatus'], 'failed')
        self.assertIn('handlerWarning', items[0])
        with server.database() as db:
            self.assertEqual(db.execute('SELECT COUNT(*) FROM selections').fetchone()[0], 6)

    def test_inbox_applies_limit_after_removing_existing_duplicates(self):
        with server.database() as db:
            for index in range(55):
                item = {'id': str(index), 'kind': 'movie', 'title': f'Movie {index}'}
                db.execute('INSERT INTO selections (id,created,payload) VALUES (?,?,?)',
                           (f'unique-{index}', f'2026-01-01T00:00:{index:02d}', json.dumps(item)))
            for index in range(60):
                db.execute('INSERT INTO selections (id,created,payload) VALUES (?,?,?)',
                           (f'duplicate-{index}', '2026-02-01', json.dumps(item)))
        items = self.call('/api/inbox')['items']
        self.assertEqual(len(items), 50)
        self.assertEqual(items[0]['receiptId'], 'duplicate-59')
        self.assertEqual(len({item['id'] for item in items}), 50)
        self.assertEqual(items[-1]['id'], '5')

    def test_remove_saved_entry_hides_duplicates_and_preserves_retry_receipts(self):
        show = {'id': '42', 'kind': 'tv', 'title': 'TV show'}
        season_one = {**show, 'season': {'id': '12', 'number': 1}}
        with patch.object(server, 'on_selection') as hook:
            for item, receipt in ((season_one, 'old'), (season_one, 'new'),
                                  ({**show, 'season': {'id': '13', 'number': 2}}, 'other-season'),
                                  ({'id': '42', 'kind': 'movie', 'title': 'Movie'}, 'movie')):
                server.receive_selection(item, receipt)
            with patch.object(server, 'require_engine') as engine:
                self.assertTrue(self.call('/api/inbox/remove', {'receiptId': 'new'})['removed'])
                self.assertTrue(self.call('/api/inbox/remove', {'receiptId': 'new'})['removed'])
                engine.assert_not_called()
            self.assertEqual({item['receiptId'] for item in self.call('/api/inbox')['items']}, {'other-season', 'movie'})
            self.assertTrue(server.receive_selection(season_one, 'old')['duplicate'])
            self.assertEqual(hook.call_count, 4)
            self.assertEqual(len(self.call('/api/inbox')['items']), 2)
            server.receive_selection(season_one, 'fresh')
            self.assertEqual(self.call('/api/inbox')['items'][0]['receiptId'], 'fresh')
            self.assertEqual(self.call('/api/inbox/remove', {'receiptId': 'new'}), {'removed': False, 'stale': True})
            self.assertEqual(self.call('/api/inbox')['items'][0]['receiptId'], 'fresh')
            server.receive_selection(season_one, 'fresher')
            self.assertEqual(self.call('/api/inbox/remove', {'receiptId': 'fresh'}), {'removed': False, 'stale': True})
            self.assertEqual(self.call('/api/inbox')['items'][0]['receiptId'], 'fresher')
            self.assertEqual(hook.call_count, 6)

    def test_remove_saved_entry_requires_pairing_and_valid_payload(self):
        with self.assertRaises(HTTPError) as error:
            self.call('/api/inbox/remove', {'receiptId': 'saved'}, code='incorrect')
        self.assertEqual(error.exception.code, 401)
        for payload in ({}, {'receiptId': 1}, {'receiptId': '../entry'},
                        {'receiptId': 'saved', 'deleteFiles': True}):
            with self.assertRaises(HTTPError) as error:
                self.call('/api/inbox/remove', payload)
            self.assertEqual(error.exception.code, 400)
        self.assertTrue(self.call('/api/inbox/remove', {'receiptId': 'missing'})['removed'])

    def test_movie_handoff_is_metadata_only(self):
        movie = {'id': '42', 'source': 'tmdb', 'kind': 'movie', 'title': 'Example & Co', 'year': 2024}
        with patch.object(server, 'details', return_value=movie), patch.object(server, 'on_selection') as hook, \
                patch.object(server.RELEASES, 'search') as search:
            self.call('/api/selections', {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'requestId': 'f' * 32})
            selection = hook.call_args.args[0]
            self.assertEqual(selection['title'], movie['title'])
            self.assertNotIn('magnetUri', selection)
            self.assertNotIn('torrents', selection)
            search.assert_not_called()
        self.assertEqual(self.call('/api/inbox')['items'][0]['source'], 'tmdb')

    def test_yts_catalog_save_search_and_download_without_api_keys(self):
        from yts import YTSClient
        movie = {'id': 42, 'title': 'YTS movie', 'imdb_code': 'tt1234567',
                 'torrents': [{'hash': 'ab' * 20, 'quality': '1080p'}]}
        client = YTSClient(lambda *_: {'status': 'ok', 'data': {'movie': movie, 'movies': [movie], 'movie_count': 1}})
        server.INTEGRATIONS.save({'releaseProvider': 'auto', 'prowlarrUrl': '',
                                  'tmdbReadAccessToken': {'action': 'clear'}})
        engine = MagicMock(ready=True)
        engine.add.return_value = {'torrentId': 'ab' * 20, 'duplicate': False}
        with patch.object(server, 'YTSClient', return_value=client), patch('releases.YTSClient', return_value=client), \
                patch.object(server, 'ENGINE', engine), patch.object(server, 'on_selection') as hook:
            catalog = self.call('/api/search?kind=movie')['items'][0]
            self.assertEqual(catalog['source'], 'yts')
            reference = {'source': 'yts', 'kind': 'movie', 'id': '42'}
            self.call('/api/selections', {**reference, 'requestId': 'new-yts-selection-0001'})
            self.assertNotIn('torrents', hook.call_args.args[0])
            releases = self.call('/api/releases?source=yts&kind=movie&id=42')
            self.assertNotIn('magnet:', repr(releases))
            self.call('/api/downloads', {**reference, 'releaseId': releases['items'][0]['releaseId']})
            self.assertEqual(engine.add.call_args.args[0]['hash'], 'AB' * 20)
            # A saved YTS receipt also works directly without TMDB mapping.
            self.assertTrue(self.call('/api/releases?receiptId=new-yts-selection-0001')['items'])

    def test_tmdb_catalog_can_use_yts_releases(self):
        server.INTEGRATIONS.save({'releaseProvider': 'yts',
                                  'tmdbReadAccessToken': {'action': 'replace', 'value': 'ab' * 16}})
        client = MagicMock()
        movie = {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'title': 'TMDB movie'}
        client.movies.return_value = ([movie], False)
        with patch.object(server, 'movie_client', return_value=client), patch.object(server, 'YTSClient') as yts:
            self.assertEqual(self.call('/api/search?kind=movie')['items'], [movie])
            client.movies.assert_called_once_with('', 1, 'popular')
            yts.assert_not_called()
        self.assertEqual(server.INTEGRATIONS.config()['effectiveReleaseProvider'], 'yts')

    def test_hook_failure_still_saves_selection(self):
        item = {'id': '1', 'kind': 'tv', 'title': 'Example'}
        with patch.object(server, 'on_selection', side_effect=RuntimeError('test failure')) as hook:
            result = server.receive_selection(item, 'b' * 32)
            server.init_storage()
            duplicate = server.receive_selection(item, 'b' * 32)
        self.assertEqual(hook.call_count, 1)
        self.assertIn('handlerWarning', result)
        self.assertEqual(duplicate['handlerWarning'], result['handlerWarning'])
        self.assertEqual(duplicate['handlerStatus'], 'failed')
        inbox = self.call('/api/inbox')['items']
        self.assertEqual(len(inbox), 1)
        self.assertEqual(inbox[0]['handlerWarning'], result['handlerWarning'])

    def test_pending_hook_is_reported_and_success_clears_pending_warning(self):
        item = {'id': '1', 'kind': 'tv', 'title': 'Example'}
        def hook(_):
            duplicate = server.receive_selection(item, 'p' * 32)
            self.assertEqual(duplicate['handlerStatus'], 'pending')
            self.assertIn('handlerWarning', duplicate)
            self.assertEqual(self.call('/api/inbox')['items'][0]['handlerStatus'], 'pending')
        with patch.object(server, 'on_selection', side_effect=hook):
            result = server.receive_selection(item, 'p' * 32)
        self.assertEqual(result['handlerStatus'], 'succeeded')
        self.assertNotIn('handlerWarning', result)
        self.assertNotIn('handlerWarning', self.call('/api/inbox')['items'][0])

    def test_unicode_field_limits_fit_escaped_json_requests(self):
        prefix = 'magnet:?xt=urn:btih:' + 'ab' * 20 + '&tr=https://tracker/'
        uri = prefix + '\U0001f3ac' * (3500 - len(prefix))
        self.assertEqual(len(uri), 3500)
        engine = MagicMock(ready=True)
        engine.add.return_value = {'torrentId': 'ab' * 20}
        with patch.object(server, 'ENGINE', engine), patch.object(server, 'details', return_value={'title': 'Example'}):
            self.assertEqual(self.call('/api/downloads', {'source': 'tvmaze', 'kind': 'tv', 'id': '1', 'magnetUri': uri})['torrentId'], 'ab' * 20)
            engine.add.assert_called_once()
        folder = '\U0001f3ac' * 2048
        with patch.object(server, 'checked_folder', side_effect=lambda value: value) as check:
            payload = {'tvFolder': folder, 'moviesFolder': folder}
            self.assertEqual(self.call('/api/options', payload), {**server.default_options(), **payload})
            self.assertEqual(check.call_count, 2)
            with patch.object(server, 'relocate_torrent', return_value={'message': 'Move requested.'}):
                self.assertEqual(self.call('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': folder})['message'], 'Move requested.')

    def test_oversized_bodies_have_explicit_413_response(self):
        for endpoint, limit in server.POST_BODY_LIMITS.items():
            with self.subTest(endpoint=endpoint), self.assertRaises(HTTPError) as error:
                self.call(endpoint, {'padding': 'x' * limit})
            self.assertEqual(error.exception.code, 413)
            self.assertIn('too large', json.load(error.exception)['error'])

    def test_move_hash_accepts_only_40_or_64_hex_characters(self):
        with patch.object(server, 'checked_folder', return_value='fixture'), patch.object(server, 'relocate_torrent', return_value={'message': 'ok'}) as move:
            for length in (40, 64):
                self.call('/api/downloads/move', {'torrentId': 'a' * length, 'folder': 'custom', 'destination': 'fixture'})
            for length in (39, 41, 48, 63, 65):
                with self.subTest(length=length), self.assertRaises(HTTPError) as error:
                    self.call('/api/downloads/move', {'torrentId': 'a' * length, 'folder': 'custom', 'destination': 'fixture'})
                self.assertEqual(error.exception.code, 400)
            self.assertEqual(move.call_count, 2)

    def test_release_search_and_download_bind_choice_to_title(self):
        server.INTEGRATIONS.save({'releaseProvider': 'prowlarr'})
        class FakeClient:
            def __init__(self, *args, **kwargs): pass
            def search(self, item, season):
                return {'items': [{'title': 'Release', 'indexer': 'Test',
                                   'downloadUrl': 'https://tracker.invalid/private-passkey'}]}
            def resolve(self, release):
                return {'torrentBytes': b'fixture'}
        broker = server.ReleaseBroker(server.INTEGRATIONS, client_factory=FakeClient)
        engine = MagicMock(ready=True)
        engine.add.return_value = {'torrentId': 'ab' * 20, 'duplicate': False}
        movie = {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'title': 'Example'}
        with patch.object(server, 'RELEASES', broker), patch.object(server, 'ENGINE', engine), patch.object(server, 'details', return_value=movie):
            response = self.call('/api/releases?source=tmdb&kind=movie&id=42')
            self.assertNotIn('private-passkey', repr(response))
            rid = response['items'][0]['releaseId']
            bad = {'source': 'tmdb', 'kind': 'movie', 'id': '43', 'releaseId': rid}
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads', bad)
            self.assertEqual(error.exception.code, 409)
            engine.add.assert_not_called()
            result = self.call('/api/downloads', {**bad, 'id': '42'})
            self.assertEqual(result['torrentId'], 'ab' * 20)
            engine.add.assert_called_once_with({'torrentBytes': b'fixture'}, 'movie')

    def test_download_uses_server_owned_release_and_requires_pairing(self):
        engine = MagicMock(ready=True)
        torrent = {'torrentBytes': b'fixture'}
        engine.add.return_value = {'torrentId': 'ab' * 20, 'duplicate': False}
        payload = {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'releaseId': 'opaque'}
        broker = MagicMock()
        broker.submit.side_effect = lambda release, binding, add: add(torrent)
        with patch.object(server, 'ENGINE', engine), patch.object(server, 'RELEASES', broker):
            self.assertEqual(self.call('/api/downloads', payload)['torrentId'], 'ab' * 20)
            engine.add.assert_called_once_with(torrent, 'movie')
            self.assertEqual(broker.submit.call_args.args[:2], ('opaque', ('tmdb', 'movie', '42', '', '')))
            for bad in ({**payload, 'url': 'http://evil'}, {**payload, 'magnetUri': 'magnet:?evil'},
                        {**payload, 'id': '../1'}, {**payload, 'source': 'unknown'}):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/downloads', bad)
                self.assertEqual(error.exception.code, 400)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads', payload, code='wrong')
            self.assertEqual(error.exception.code, 401)
            self.assertEqual(engine.add.call_count, 1)

    def test_download_failure_is_actionable(self):
        engine = MagicMock(ready=True)
        broker = MagicMock()
        broker.submit.side_effect = server.TorrentError('Download engine failed.')
        with patch.object(server, 'ENGINE', engine), patch.object(server, 'RELEASES', broker):
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads', {'source': 'tmdb', 'kind': 'movie', 'id': '42', 'releaseId': 'opaque'})
            self.assertEqual(error.exception.code, 502)
            self.assertEqual(json.load(error.exception)['error'], 'Download engine failed.')

    def test_tv_series_and_season_are_actually_sent_to_engine(self):
        payload = {'source': 'tvmaze', 'kind': 'tv', 'id': '42', 'magnetUri': 'magnet:?xt=urn:btih:' + 'ab' * 20}
        engine = MagicMock(ready=True)
        engine.add.return_value = {'torrentId': 'ab' * 20, 'duplicate': False}
        with patch.object(server, 'ENGINE', engine), patch.object(server, 'details', return_value={'title': 'Example'}), patch.object(server, 'show_seasons', return_value=[{'id': '12', 'number': 2}]):
            self.assertEqual(self.call('/api/downloads', payload)['torrentId'], 'ab' * 20)
            self.assertEqual(engine.add.call_args.args[0]['hash'], 'AB' * 20)
            self.assertEqual(self.call('/api/downloads', {**payload, 'seasonId': '12'})['duplicate'], False)
            self.assertEqual(engine.add.call_args.args[0]['magnetUri'], payload['magnetUri'])
            for bad in ({**payload, 'seasonId': '999'}, {**payload, 'magnetUri': 'https://example.com'}, {**payload, 'magnetUri': ''}):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/downloads', bad)
                self.assertEqual(error.exception.code, 400)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads', payload, code='wrong')
            self.assertEqual(error.exception.code, 401)
            self.assertEqual(engine.add.call_count, 2)

    def test_tv_download_failure_and_duplicate_are_reported(self):
        payload = {'source': 'tvmaze', 'kind': 'tv', 'id': '42', 'magnetUri': 'magnet:?xt=urn:btih:' + 'ab' * 20}
        engine = MagicMock(ready=True)
        with patch.object(server, 'ENGINE', engine), patch.object(server, 'details', return_value={'title': 'Example'}):
            engine.add.side_effect = server.TorrentError('Download engine unavailable')
            with self.assertRaises(HTTPError) as error:
                self.call('/api/downloads', payload)
            self.assertEqual(error.exception.code, 502)
            self.assertEqual(json.load(error.exception)['error'], 'Download engine unavailable')
            engine.add.side_effect = None
            engine.add.return_value = {'torrentId': 'ab' * 20, 'duplicate': True}
            self.assertTrue(self.call('/api/downloads', payload)['duplicate'])

    def test_partial_provider_failure_preserves_results(self):
        with patch.object(server, 'movies', side_effect=OSError('offline')), patch.object(server, 'shows', return_value=([{'id': '1', 'kind': 'tv', 'title': 'Example'}], False)):
            result = self.call('/api/search?q=example')
        self.assertEqual(result['items'][0]['title'], 'Example')
        self.assertEqual(len(result['warnings']), 1)
        self.assertFalse(result['pageComplete'])

    def test_provider_page_retry_and_completion_flag(self):
        for movie_failure, tv_failure in ((True, False), (False, True), (True, True), (False, False)):
            with self.subTest(movie_failure=movie_failure, tv_failure=tv_failure), patch.object(server, 'movies', side_effect=OSError('offline') if movie_failure else None, return_value=([], False)), patch.object(server, 'shows', side_effect=OSError('offline') if tv_failure else None, return_value=([], False)):
                self.assertEqual(server.search('', 'all', 2, 'popular')['pageComplete'], not (movie_failure or tv_failure))

    def test_tv_index_end_is_complete_but_other_http_failures_warn(self):
        for code in (404, 500):
            with self.subTest(code=code), patch.object(server, 'remote_json', side_effect=HTTPError('https://api.tvmaze.com/shows', code, 'fixture', {}, None)):
                result = server.search('', 'tv', 1000, 'popular')
                self.assertEqual(result['items'], [])
                self.assertFalse(result['hasMore'])
                self.assertEqual(result['pageComplete'], code == 404)
        with patch.object(server, 'remote_json', side_effect=HTTPError('https://api.tvmaze.com/search/shows', 404, 'fixture', {}, None)):
            self.assertFalse(server.search('missing', 'tv', 1, 'popular')['pageComplete'])

    def test_normalizes_provider_metadata(self):
        item = server.tv_item({'id': 1, 'name': 'Example', 'summary': '<p>Some <b>text</b> &amp; more.</p>'})
        self.assertEqual(item['summary'], 'Some text & more.')
        self.assertIsNone(item['poster'])

    def test_seasons_endpoint_normalizes_catalog(self):
        with patch.object(server, 'remote_json', return_value=[{'id': 12, 'number': 2, 'name': '', 'episodeOrder': 8}]):
            result = self.call('/api/seasons?showId=42')
        self.assertEqual(result['items'][0]['id'], '12')
        self.assertEqual(result['items'][0]['number'], 2)
        self.assertEqual(result['items'][0]['episodeCount'], 8)

    def test_season_handoff_and_retry_identity(self):
        item = {'source': 'tvmaze', 'id': '42', 'kind': 'tv', 'title': 'Example'}
        seasons = [{'id': '12', 'number': 1}, {'id': '13', 'number': 2}]
        payload = {'source': 'tvmaze', 'id': '42', 'kind': 'tv', 'seasonId': '12', 'requestId': 'c' * 32}
        with patch.object(server, 'details', return_value=item), patch.object(server, 'show_seasons', return_value=seasons), patch.object(server, 'on_selection') as hook:
            self.call('/api/selections', payload)
            self.assertEqual(hook.call_args.args[0]['season']['number'], 1)
            self.assertTrue(self.call('/api/selections', payload)['duplicate'])
            with self.assertRaises(HTTPError) as error:
                self.call('/api/selections', {**payload, 'seasonId': '13'})
            self.assertEqual(error.exception.code, 400)
            self.call('/api/selections', {**payload, 'seasonId': '13', 'requestId': 'd' * 32})
            self.assertEqual(hook.call_count, 2)
        self.assertEqual({s['season']['number'] for s in self.call('/api/inbox')['items']}, {1, 2})

    def test_rejects_season_from_another_show_and_movie_season(self):
        payload = {'source': 'tvmaze', 'id': '42', 'kind': 'tv', 'seasonId': '999', 'requestId': 'e' * 32}
        with patch.object(server, 'details', return_value={'id': '42', 'kind': 'tv'}), patch.object(server, 'show_seasons', return_value=[{'id': '12', 'number': 1}]), patch.object(server, 'on_selection') as hook:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/selections', payload)
            self.assertEqual(error.exception.code, 400)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/selections', {**payload, 'kind': 'movie'})
            self.assertEqual(error.exception.code, 400)
            hook.assert_not_called()
        self.assertEqual(self.call('/api/inbox')['items'], [])


if __name__ == '__main__':
    unittest.main()
