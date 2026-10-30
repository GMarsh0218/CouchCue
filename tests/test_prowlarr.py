import json
import socket
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import parse_qs, urlsplit
from unittest.mock import patch

from integration_errors import IntegrationError
from prowlarr import ProwlarrClient, _Transport, normalize_url, public_release


class FakeTransport:
    def __init__(self, responses):
        self.responses = list(responses)
        self.calls = []

    def request(self, url, headers, max_bytes, *, external=False, allowed_hosts=()):
        self.calls.append((url, headers, external))
        response = self.responses.pop(0)
        if isinstance(response, Exception):
            raise response
        status, headers, body = response
        if not isinstance(body, bytes):
            body = json.dumps(body).encode()
        return status, headers, body


def setup_responses():
    return [(200, {}, {'version': '2.0'}), (200, {}, [
        {'id': 1, 'name': 'Good', 'protocol': 'torrent', 'enable': True, 'supportsSearch': True,
         'fields': [{'value': 'secret'}], 'status': {'disabledTill': None}},
        {'id': 2, 'name': 'Disabled', 'protocol': 'torrent', 'enable': False},
        {'id': 3, 'name': 'Usenet', 'protocol': 'usenet', 'enable': True}]), (200, {}, [])]


def release(**changes):
    return {'indexerId': 1, 'protocol': 'torrent', 'title': 'Example.2024.1080p.x264',
            'downloadUrl': 'http://localhost:9696/prefix/1/download?link=secret&file=x',
            'guid': 'private-guid', 'infoHash': 'ab' * 20, 'size': 100, 'seeders': 3,
            'leechers': 2, **changes}


class ProwlarrTests(unittest.TestCase):
    def client(self, responses, **kw):
        transport = FakeTransport(responses)
        return ProwlarrClient('http://localhost:9696/prefix/', 'topsecret', transport=transport, **kw), transport

    def test_urls(self):
        self.assertEqual(normalize_url('http://localhost:9696/prefix/'), 'http://localhost:9696/prefix')
        for url in ('http://user:pass@host', 'http://host/path?q=x', 'http://host/#fragment',
                    'file:///etc/passwd', 'http://host/%2e%2e', 'http://host/a/../b'):
            with self.subTest(url=url), self.assertRaises(ValueError):
                normalize_url(url)

    def test_connection_and_search_sanitize_results(self):
        c, t = self.client(setup_responses() + [(200, {}, [release(), release(), release(indexerId=3),
                                  release(protocol='usenet'), release(imdbId=999)])])
        result = c.search({'source': 'tmdb', 'kind': 'movie', 'id': '8', 'title': 'Example', 'year': 2024, 'imdbId': 'tt123'})
        self.assertEqual(len(result['items']), 1)
        self.assertEqual(result['items'][0]['peers'], 5)
        self.assertNotIn('secret', json.dumps(public_release(result['items'][0])))
        self.assertEqual(parse_qs(urlsplit(t.calls[-1][0]).query)['query'], ['Example 2024'])
        self.assertTrue(all(calls[1] == {'X-Api-Key': 'topsecret'} for calls in t.calls))

    def test_search_structured_then_title_fallback(self):
        c, t = self.client(setup_responses() + [(200, {}, []), (200, {}, [release()])])
        got = c.search({'source': 'tvmaze', 'kind': 'tv', 'id': '8', 'title': 'Example', 'imdbId': 'tt1234567'}, {'number': 2})
        self.assertEqual(len(got['items']), 1)
        self.assertEqual(parse_qs(urlsplit(t.calls[-2][0]).query)['query'], ['{imdbId:tt1234567}{season:2}'])
        self.assertEqual(parse_qs(urlsplit(t.calls[-1][0]).query)['query'], ['Example S02'])

    def test_resolution_redirect_strips_auth_and_accepts_torrent(self):
        c, t = self.client([(302, {'location': 'https://tracker.example/file'}, b''), (200, {}, b'd4:infodee')])
        result = c.resolve({'_indexerId': 1, '_sourceUrl': release()['downloadUrl']})
        self.assertEqual(result['torrentBytes'], b'd4:infodee')
        self.assertEqual(t.calls[0][1], {'X-Api-Key': 'topsecret'})
        self.assertEqual(t.calls[1][1], {})
        self.assertTrue(t.calls[1][2])

    def test_magnet_redirect_and_reject_malicious_urls(self):
        magnet = 'magnet:?xt=urn:btih:' + 'ab' * 20
        c, _ = self.client([(301, {'location': magnet}, b'')])
        self.assertEqual(c.resolve({'_indexerId': 1, '_sourceUrl': release()['downloadUrl']})['magnetUri'], magnet)
        for url in ('http://evil.example/1/download?link=x', 'http://localhost:9696/prefix/2/download?link=x', 'http://localhost:9696/admin'):
            with self.subTest(url=url), self.assertRaises(IntegrationError):
                c.resolve({'_indexerId': 1, '_sourceUrl': url})

    def test_malformed_body_status_and_loops(self):
        for response in ((200, {}, b'<html>login</html>'), (429, {}, b''), (200, {}, b'<?xml ?>')):
            c, _ = self.client([response])
            with self.assertRaises(IntegrationError):
                c.resolve({'_indexerId': 1, '_sourceUrl': release()['downloadUrl']})
        c, _ = self.client([(302, {'location': release()['downloadUrl']}, b'')] * 6)
        with self.assertRaises(IntegrationError):
            c.resolve({'_indexerId': 1, '_sourceUrl': release()['downloadUrl']})

    def test_redirect_back_to_prowlarr_never_receives_key(self):
        c, t = self.client([(302, {'location': 'https://tracker.example/a'}, b''),
                            (302, {'location': release()['downloadUrl']}, b'')])
        with self.assertRaises(IntegrationError):
            c.resolve({'_indexerId': 1, '_sourceUrl': release()['downloadUrl']})
        self.assertEqual(len(t.calls), 2)

    def test_external_private_dns_denied(self):
        addresses = [(socket.AF_INET, socket.SOCK_STREAM, 6, '', ('127.0.0.1', 80))]
        with patch('socket.getaddrinfo', return_value=addresses), self.assertRaises(IntegrationError) as error:
            _Transport().request('http://example.test/a', {}, 1024, external=True)
        self.assertEqual(error.exception.code, 'blocked_redirect')

    def test_allowed_indexers_and_invalid_credentials(self):
        c, _ = self.client(setup_responses(), indexer_ids=[99])
        result = c.test_connection()
        self.assertEqual(result['indexers'], [])
        self.assertTrue(result['warnings'])
        c, _ = self.client([(401, {}, b'secret body')])
        with self.assertRaises(IntegrationError) as error:
            c.test_connection()
        self.assertEqual(error.exception.code, 'invalid_credentials')
        self.assertNotIn('secret', str(error.exception))

    def test_response_limits_and_timeout_are_sanitized(self):
        for response in ((200, {}, b'x' * (4 * 1024 * 1024 + 1)), TimeoutError('private url')):
            c, _ = self.client([response])
            with self.assertRaises(IntegrationError) as error:
                c.test_connection()
            self.assertNotIn('private url', str(error.exception))

    def test_duplicate_magnet_identities_rejected(self):
        c, _ = self.client([])
        bad = 'magnet:?xt=urn:btih:' + 'ab' * 20 + '&xt=urn:btih:' + 'cd' * 20
        with self.assertRaises(IntegrationError):
            c.resolve({'_indexerId': 1, '_sourceUrl': bad})

    def test_setup_required(self):
        for url, key in (('', ''), ('http://localhost:9696', ''), ('', 'key')):
            with self.assertRaises(IntegrationError) as error:
                ProwlarrClient(url, key)
            self.assertEqual(error.exception.code, 'setup_required')
            self.assertEqual(error.exception.status, 503)

    def test_health_status_endpoint_and_safe_warning(self):
        responses = setup_responses()
        responses[2] = (200, {}, [{'indexerId': 1, 'disabledTill': '2030-01-01T00:00:00Z', 'private': 'secret'}])
        c, t = self.client(responses)
        result = c.test_connection()
        self.assertTrue(result['indexers'][0]['disabled'])
        self.assertTrue(result['warnings'])
        self.assertNotIn('secret', json.dumps(result))
        self.assertTrue(t.calls[-1][0].endswith('/api/v1/indexerstatus'))

    def test_fallback_after_structured_results_filtered(self):
        c, t = self.client(setup_responses() + [(200, {}, [release(imdbId=999)]), (200, {}, [release(imdbId=1234567)])])
        result = c.search({'source': 'tmdb', 'kind': 'movie', 'id': '8', 'title': 'Example', 'year': 2024, 'imdbId': 'tt1234567'})
        self.assertEqual(len(result['items']), 1)
        self.assertEqual(parse_qs(urlsplit(t.calls[-2][0]).query)['query'], ['{imdbId:tt1234567}'])
        self.assertEqual(parse_qs(urlsplit(t.calls[-1][0]).query)['query'], ['Example 2024'])

    def test_real_local_fake_prowlarr(self):
        requests = []
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                requests.append((self.path, self.headers.get('X-Api-Key')))
                data = {'version': '2.0'} if self.path.endswith('/system/status') else [] if self.path.endswith('/indexerstatus') else [{'id': 1, 'name': 'Local', 'protocol': 'torrent', 'enable': True}]
                body = json.dumps(data).encode()
                self.send_response(200)
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            def log_message(self, *args):
                pass
        server = HTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            try:
                probe = socket.create_connection(('127.0.0.1', server.server_port), timeout=1)
                probe.close()
            except PermissionError:
                self.skipTest('Loopback socket connections are blocked by the sandbox')
            client = ProwlarrClient(f'http://127.0.0.1:{server.server_port}/prefix', 'key')
            self.assertEqual(client.test_connection()['indexers'][0]['name'], 'Local')
            self.assertTrue(all(key == 'key' and path.startswith('/prefix/') for path, key in requests))
        finally:
            server.shutdown()
            server.server_close()
            thread.join()


if __name__ == '__main__':
    unittest.main()
