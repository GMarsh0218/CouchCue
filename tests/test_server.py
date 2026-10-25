import json
import io
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch
from urllib.request import Request, urlopen
from urllib.error import HTTPError
import server


class PairingCodeTests(unittest.TestCase):
    def setUp(self):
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



class ServerTests(unittest.TestCase):
    def setUp(self):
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

    def test_media_folders_are_durable_and_shared(self):
        self.assertEqual(self.call('/api/options'), {'tvFolder': '', 'moviesFolder': ''})
        folder = str(Path(self.temp.name).resolve())
        values = {'tvFolder': folder, 'moviesFolder': folder}
        self.assertEqual(self.call('/api/options', values), values)
        server.init_storage()
        self.assertEqual(self.call('/api/options'), values)
        with self.assertRaises(HTTPError) as error:
            self.call('/api/options', {**values, 'moviesFolder': 'relative/path'})
        self.assertEqual(error.exception.code, 400)
        self.assertEqual(self.call('/api/options'), values)
        self.assertEqual(self.call('/api/options', {'tvFolder': '', 'moviesFolder': ''}), {'tvFolder': '', 'moviesFolder': ''})

    def test_pc_folder_browser_and_pairing(self):
        child = Path(self.temp.name) / 'Shows'
        child.mkdir()
        (Path(self.temp.name) / 'not-a-folder.txt').touch()
        from urllib.parse import urlencode
        listing = self.call('/api/folders?' + urlencode({'path': self.temp.name}))
        self.assertEqual(listing['items'], [{'name': 'Shows', 'path': str(child.resolve())}])
        for endpoint, body in (('/api/options', None), ('/api/folders', None),
                               ('/api/options', {'tvFolder': ''}), ('/api/deluge/move', {'torrentId': 'ab' * 20})):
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
                result = self.call('/api/deluge/move', {'torrentId': 'ab' * 20, 'folder': key, 'destination': folder if key == 'custom' else 'untrusted phone value'})
                self.assertEqual(result['message'], 'Move requested.')
                move.assert_called_with('ab' * 20, folder)
            for payload in ({'torrentId': '../bad', 'folder': 'moviesFolder'},
                            {'torrentId': 'ab' * 20, 'folder': 'invalid'},
                            {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': 'relative'}):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/deluge/move', payload)
                self.assertEqual(error.exception.code, 400)
            self.assertEqual(move.call_count, 3)
        self.call('/api/options', {})
        with patch.object(server, 'relocate_torrent') as move, self.assertRaises(HTTPError) as error:
            self.call('/api/deluge/move', {'torrentId': 'ab' * 20, 'folder': 'moviesFolder'})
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

    def test_deluge_list_requires_pairing_and_proxies_pagination(self):
        with patch.object(server, 'list_torrents', return_value={'items': [], 'total': 0}) as listing:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge/torrents', code='wrong')
            self.assertEqual(error.exception.code, 401)
            listing.assert_not_called()
            self.assertEqual(self.call('/api/deluge/torrents?offset=100')['items'], [])
            listing.assert_called_once_with(offset=100)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge/torrents?offset=-1')
            self.assertEqual(error.exception.code, 400)

    def test_deluge_list_returns_actionable_connection_error(self):
        with patch.object(server, 'list_torrents', side_effect=server.DelugeError('Could not reach TorrentAPI')):
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge/torrents')
            self.assertEqual(error.exception.code, 502)
            self.assertIn('Could not reach TorrentAPI', json.load(error.exception)['error'])

    def test_handoff_is_durable_and_retry_does_not_repeat_hook(self):
        item = {'id': '42', 'kind': 'movie', 'title': 'Test title', 'imdbId': 'tt123'}
        payload = {'id': '42', 'kind': 'movie', 'requestId': 'a' * 32}
        with patch.object(server, 'details', return_value=item) as lookup, patch.object(server, 'on_selection') as hook:
            receipt = self.call('/api/selections', payload)
            self.assertEqual(receipt['receiptId'], 'a' * 32)
            self.assertTrue(self.call('/api/selections', payload)['duplicate'])
            self.assertEqual(hook.call_count, 1)
            lookup.assert_called_with('movie', '42')
        inbox = self.call('/api/inbox')['items']
        self.assertEqual(len(inbox), 1)
        self.assertEqual(inbox[0]['title'], 'Test title')

    def test_invalid_selection_never_reaches_handler(self):
        with patch.object(server, 'details') as lookup:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/selections', {'kind': 'movie', 'id': '../test', 'requestId': 'a' * 32})
            self.assertEqual(error.exception.code, 400)
            lookup.assert_not_called()

    def test_movie_handoff_contains_assembled_magnets(self):
        movie = {'id': 42, 'title': 'Example & Co', 'year': 2024,
                 'torrents': [{'hash': 'ab' * 20, 'quality': '1080p'}]}
        with patch.object(server, 'remote_json', return_value={'status': 'ok', 'data': {'movie': movie}}), patch.object(server, 'on_selection') as hook:
            self.call('/api/selections', {'kind': 'movie', 'id': '42', 'requestId': 'f' * 32})
            selection = hook.call_args.args[0]
            self.assertTrue(selection['magnetUri'].startswith('magnet:?xt=urn:btih:' + 'AB' * 20))
            self.assertEqual(selection['torrents'][0]['quality'], '1080p')
            self.assertEqual(selection['magnetUri'], selection['torrents'][0]['magnetUri'])
        self.assertEqual(self.call('/api/inbox')['items'][0]['magnetUri'], selection['magnetUri'])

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
        with patch.object(server, 'details', return_value={'title': 'Example'}), patch.object(server, 'send_magnet', return_value={'torrentId': 'ab' * 20}) as send:
            self.assertEqual(self.call('/api/deluge', {'kind': 'tv', 'id': '1', 'magnetUri': uri})['torrentId'], 'ab' * 20)
            send.assert_called_once()
        folder = '\U0001f3ac' * 2048
        with patch.object(server, 'checked_folder', side_effect=lambda value: value) as check:
            payload = {'tvFolder': folder, 'moviesFolder': folder}
            self.assertEqual(self.call('/api/options', payload), payload)
            self.assertEqual(check.call_count, 2)
            with patch.object(server, 'require_shared_filesystem'), patch.object(server, 'relocate_torrent', return_value={'message': 'Move requested.'}):
                self.assertEqual(self.call('/api/deluge/move', {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': folder})['message'], 'Move requested.')

    def test_oversized_bodies_have_explicit_413_response(self):
        for endpoint, limit in server.POST_BODY_LIMITS.items():
            with self.subTest(endpoint=endpoint), self.assertRaises(HTTPError) as error:
                self.call(endpoint, {'padding': 'x' * limit})
            self.assertEqual(error.exception.code, 413)
            self.assertIn('too large', json.load(error.exception)['error'])

    def test_move_hash_accepts_only_40_or_64_hex_characters(self):
        with patch.object(server, 'checked_folder', return_value='fixture'), patch.object(server, 'require_shared_filesystem'), patch.object(server, 'relocate_torrent', return_value={'message': 'ok'}) as move:
            for length in (40, 64):
                self.call('/api/deluge/move', {'torrentId': 'a' * length, 'folder': 'custom', 'destination': 'fixture'})
            for length in (39, 41, 48, 63, 65):
                with self.subTest(length=length), self.assertRaises(HTTPError) as error:
                    self.call('/api/deluge/move', {'torrentId': 'a' * length, 'folder': 'custom', 'destination': 'fixture'})
                self.assertEqual(error.exception.code, 400)
            self.assertEqual(move.call_count, 2)

    def test_remote_move_rejected_before_local_folder_probe(self):
        with patch.object(server, 'require_shared_filesystem', side_effect=server.DelugeError('Shared filesystem required')), patch.object(server, 'checked_folder') as check, patch.object(server, 'relocate_torrent') as move:
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge/move', {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': '/remote'})
            self.assertEqual(error.exception.code, 502)
            check.assert_not_called()
            move.assert_not_called()

    def test_deluge_uses_verified_variant_and_requires_pairing(self):
        torrent = {'hash': 'AB' * 20, 'magnetUri': 'magnet:?trusted'}
        payload = {'kind': 'movie', 'id': '42', 'hash': 'ab' * 20, 'magnetUri': 'magnet:?untrusted'}
        with patch.object(server, 'details', return_value={'torrents': [torrent]}), patch.object(server, 'send_magnet', return_value={'torrentId': 'ab' * 20}) as send:
            self.assertEqual(self.call('/api/torrents?movieId=42')['items'], [torrent])
            self.assertEqual(self.call('/api/deluge', payload)['torrentId'], 'ab' * 20)
            send.assert_called_once_with(torrent)
            for bad in [{**payload, 'hash': 'cd' * 20}, {**payload, 'kind': 'tv'}, {**payload, 'id': '../1'}]:
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/deluge', bad)
                self.assertEqual(error.exception.code, 400)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge', payload, code='wrong')
            self.assertEqual(error.exception.code, 401)
            self.assertEqual(send.call_count, 1)

    def test_deluge_failure_is_actionable(self):
        torrent = {'hash': 'AB' * 20, 'magnetUri': 'magnet:?trusted'}
        with patch.object(server, 'details', return_value={'torrents': [torrent]}), patch.object(server, 'send_magnet', side_effect=server.DelugeError('Deluge login failed.')):
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge', {'kind': 'movie', 'id': '42', 'hash': 'ab' * 20})
            self.assertEqual(error.exception.code, 502)
            self.assertEqual(json.load(error.exception)['error'], 'Deluge login failed.')

    def test_tv_series_and_season_are_actually_sent_to_deluge(self):
        payload = {'kind': 'tv', 'id': '42', 'magnetUri': 'magnet:?xt=urn:btih:' + 'ab' * 20}
        with patch.object(server, 'details', return_value={'title': 'Example'}), patch.object(server, 'show_seasons', return_value=[{'id': '12', 'number': 2}]), patch.object(server, 'send_magnet', return_value={'torrentId': 'ab' * 20, 'duplicate': False}) as send:
            self.assertEqual(self.call('/api/deluge', payload)['torrentId'], 'ab' * 20)
            self.assertEqual(send.call_args.args[0]['hash'], 'AB' * 20)
            self.assertEqual(self.call('/api/deluge', {**payload, 'seasonId': '12'})['duplicate'], False)
            self.assertIn('Season+2', send.call_args.args[0]['magnetUri'])
            self.assertEqual(send.call_count, 2)
            for bad in ({**payload, 'seasonId': '999'}, {**payload, 'magnetUri': 'https://example.com'}, {**payload, 'magnetUri': ''}):
                with self.assertRaises(HTTPError) as error:
                    self.call('/api/deluge', bad)
                self.assertEqual(error.exception.code, 400)
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge', payload, code='wrong')
            self.assertEqual(error.exception.code, 401)
            self.assertEqual(send.call_count, 2)

    def test_tv_deluge_failure_and_duplicate_are_reported(self):
        payload = {'kind': 'tv', 'id': '42', 'magnetUri': 'magnet:?xt=urn:btih:' + 'ab' * 20}
        with patch.object(server, 'details', return_value={'title': 'Example'}), patch.object(server, 'send_magnet', side_effect=server.DelugeError('Could not reach TorrentAPI')):
            with self.assertRaises(HTTPError) as error:
                self.call('/api/deluge', payload)
            self.assertEqual(error.exception.code, 502)
            self.assertEqual(json.load(error.exception)['error'], 'Could not reach TorrentAPI')
        with patch.object(server, 'details', return_value={'title': 'Example'}), patch.object(server, 'send_magnet', return_value={'torrentId': 'ab' * 20, 'duplicate': True}):
            self.assertTrue(self.call('/api/deluge', payload)['duplicate'])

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
        item = {'id': '42', 'kind': 'tv', 'title': 'Example'}
        seasons = [{'id': '12', 'number': 1}, {'id': '13', 'number': 2}]
        payload = {'id': '42', 'kind': 'tv', 'seasonId': '12', 'requestId': 'c' * 32}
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
        payload = {'id': '42', 'kind': 'tv', 'seasonId': '999', 'requestId': 'e' * 32}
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
