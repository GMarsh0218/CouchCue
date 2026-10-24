import json
import os
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

import deluge_client


class TorrentAPITests(unittest.TestCase):
    """Exercise the plugin contract over HTTP without adding real torrents."""

    def setUp(self):
        self.torrent_id = 'ab' * 20
        self.torrent = {'hash': self.torrent_id.upper(),
                        'magnetUri': 'magnet:?xt=urn:btih:' + self.torrent_id}
        self.calls = []
        self.existing = False
        self.failure = None
        self.conflict_exists = False
        self.add_body = {'torrent_id': self.torrent_id}
        self.list_body = {'torrents': [], 'total': 0, 'limit': 100, 'offset': 0}
        state = self

        class FakeAPI(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def handle_request(self):
                body = json.loads(self.rfile.read(int(self.headers['Content-Length']))) if self.command == 'POST' else None
                state.calls.append((self.command, self.path, self.headers.get('Authorization'), body))
                if state.failure and (state.failure[0] != 409 or self.command == 'POST'):
                    status, result = state.failure
                    if status == 409 and self.command == 'POST':
                        state.existing = state.conflict_exists
                elif self.command == 'GET' and '/torrents?' in self.path:
                    status, result = 200, state.list_body
                elif self.command == 'GET':
                    status, result = (200, {'torrent_id': state.torrent_id}) if state.existing else (404, {})
                else:
                    status, result = 201, state.add_body
                    state.existing = True
                data = (result if isinstance(result, str) else json.dumps(result)).encode()
                self.send_response(status)
                if status == 302:
                    self.send_header('Location', '/redirect-target')
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = handle_request
            do_POST = handle_request

        self.http = ThreadingHTTPServer(('127.0.0.1', 0), FakeAPI)
        self.thread = threading.Thread(target=self.http.serve_forever, daemon=True)
        self.thread.start()
        self.env = patch.dict(os.environ, {
            'TORRENT_API_URL': f'http://127.0.0.1:{self.http.server_port}/proxy',
            'TORRENT_API_TOKEN': 'test-token'})
        self.env.start()

    def tearDown(self):
        self.env.stop()
        self.http.shutdown()
        self.http.server_close()
        self.thread.join()

    def test_authenticated_add_defaults_and_duplicate_retry(self):
        self.assertTrue(deluge_client.configured())
        self.assertEqual(deluge_client.send_magnet(self.torrent),
                         {'torrentId': self.torrent_id, 'duplicate': False})
        self.assertTrue(deluge_client.send_magnet(self.torrent)['duplicate'])
        self.assertEqual([call[0] for call in self.calls], ['GET', 'POST', 'GET'])
        self.assertTrue(all(call[2] == 'Bearer test-token' for call in self.calls))
        self.assertEqual(self.calls[0][1], '/proxy/v1/torrents/' + self.torrent_id)
        self.assertEqual(self.calls[1][1:], ('/proxy/v1/torrents', 'Bearer test-token',
                                            {'magnet': self.torrent['magnetUri']}))

    def test_list_uses_pagination_and_only_exposes_display_fields(self):
        self.list_body = {'torrents': [{'torrent_id': self.torrent_id, 'name': 'Test',
                                      'progress': 32.5, 'state': 'Downloading',
                                      'download_location': 'private path'}], 'total': 101}
        result = deluge_client.list_torrents(offset=100)
        self.assertEqual(result['total'], 101)
        self.assertEqual(result['items'][0]['progress'], 32.5)
        self.assertNotIn('download_location', result['items'][0])
        self.assertEqual(self.calls[0][:3], ('GET', '/proxy/v1/torrents?limit=100&offset=100', 'Bearer test-token'))

    def test_empty_and_malformed_lists(self):
        self.assertEqual(deluge_client.list_torrents()['items'], [])
        for body in ({}, {'torrents': {}, 'total': 1}, {'torrents': [None], 'total': 1},
                     {'torrents': [], 'total': -1}):
            self.list_body = body
            with self.subTest(body=body), self.assertRaisesRegex(deluge_client.DelugeError, 'unexpected torrent list'):
                deluge_client.list_torrents()

    def test_conflict_is_only_duplicate_if_status_confirms_it(self):
        self.failure = (409, {'error': {'code': 'add_rejected'}})
        with self.assertRaisesRegex(deluge_client.DelugeError, 'did not confirm'):
            deluge_client.send_magnet(self.torrent)
        self.conflict_exists = True
        self.assertTrue(deluge_client.send_magnet(self.torrent)['duplicate'])

    def test_auth_path_and_server_errors_are_actionable(self):
        for status, message in ((401, 'TORRENT_API_TOKEN'), (403, 'allowed_paths'), (500, 'HTTP 500')):
            with self.subTest(status=status):
                self.failure = (status, {'error': {'message': 'private daemon details'}})
                with self.assertRaisesRegex(deluge_client.DelugeError, message) as error:
                    deluge_client.send_magnet(self.torrent)
                self.assertNotIn('private daemon details', str(error.exception))
        self.assertTrue(all(call[0] == 'GET' for call in self.calls))

    def test_redirect_is_not_followed(self):
        self.failure = (302, {})
        with self.assertRaisesRegex(deluge_client.DelugeError, 'HTTP 302'):
            deluge_client.send_magnet(self.torrent)
        self.assertEqual(len(self.calls), 1)

    def test_invalid_responses_are_not_success(self):
        for body in ({}, [], {'torrent_id': 'cd' * 20}):
            self.existing = False
            self.add_body = body
            with self.subTest(body=body), self.assertRaisesRegex(deluge_client.DelugeError, 'did not confirm'):
                deluge_client.send_magnet(self.torrent)
        self.failure = (200, 'not-json')
        with self.assertRaisesRegex(deluge_client.DelugeError, 'read its response'):
            deluge_client.send_magnet(self.torrent)
        self.failure = (200, {})
        with self.assertRaisesRegex(deluge_client.DelugeError, 'unexpected torrent status'):
            deluge_client.send_magnet(self.torrent)

    def test_bad_url_and_header_are_rejected_before_request(self):
        for url in ('ftp://localhost', 'http://user:pass@localhost', 'http://localhost?token=secret',
                    'http://localhost/#fragment', 'http://localhost:wrong', 'http://[', 'http://local\nhost'):
            with self.subTest(url=url), patch.dict(os.environ, {'TORRENT_API_URL': url}):
                with self.assertRaisesRegex(deluge_client.DelugeError, 'TORRENT_API_URL'):
                    deluge_client.send_magnet(self.torrent)
        with patch.dict(os.environ, {'TORRENT_API_TOKEN': 'bad\ntoken'}):
            with self.assertRaisesRegex(deluge_client.DelugeError, 'TORRENT_API_TOKEN'):
                deluge_client.send_magnet(self.torrent)
        self.assertEqual(self.calls, [])

    def test_connection_failure_is_actionable(self):
        with patch.object(deluge_client, 'build_opener') as opener:
            opener.return_value.open.side_effect = TimeoutError()
            with self.assertRaisesRegex(deluge_client.DelugeError, 'Could not reach TorrentAPI'):
                deluge_client.send_magnet(self.torrent)
        self.assertEqual(self.calls, [])

    def test_missing_token_disables_sending_without_http_requests(self):
        with patch.dict(os.environ, {'TORRENT_API_TOKEN': ''}):
            self.assertFalse(deluge_client.configured())
            with self.assertRaisesRegex(deluge_client.DelugeError, 'TORRENT_API_TOKEN'):
                deluge_client.send_magnet(self.torrent)
        self.assertEqual(self.calls, [])
