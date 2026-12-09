"""Tests for HTTP pooling, compression, caching, singleflight, and engine tuning."""
import gzip
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

import http_pool
import server
from tmdb import TMDBClient
from yts import YTSClient


class HttpPoolTests(unittest.TestCase):
    def test_keep_alive_gzip_and_zip_bomb_protection(self):
        connections = set()

        class TestHandler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def log_message(self, *args):
                pass

            def do_GET(self):
                connections.add(self.connection.fileno())
                if self.path == '/gz':
                    raw = json.dumps({'ok': True, 'pad': 'x' * 2048}).encode()
                    body = gzip.compress(raw)
                    self.send_response(200)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Encoding', 'gzip')
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                elif self.path == '/bomb':
                    body = gzip.compress(b'A' * 50000)
                    self.send_response(200)
                    self.send_header('Content-Encoding', 'gzip')
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                elif self.path == '/redirect':
                    self.send_response(302)
                    self.send_header('Location', '/gz')
                    self.send_header('Content-Length', '0')
                    self.end_headers()

        httpd = ThreadingHTTPServer(('127.0.0.1', 0), TestHandler)
        httpd.daemon_threads = True
        thread = threading.Thread(target=httpd.serve_forever, daemon=True)
        thread.start()
        base = f'http://127.0.0.1:{httpd.server_port}'
        try:
            first = http_pool.get_json(base + '/gz')
            second = http_pool.get_json(base + '/gz')
            self.assertTrue(first['ok'] and second['ok'])
            # Both sequential requests reused the same TCP connection.
            self.assertEqual(len(connections), 1)
            # Zip-bomb protection enforces max_bytes on decompressed output.
            with self.assertRaises(ValueError):
                http_pool.request_bytes(base + '/bomb', max_bytes=4096)
            # Redirects are never followed automatically.
            status, _, _, _ = http_pool.request_bytes(base + '/redirect')
            self.assertEqual(status, 302)
        finally:
            httpd.shutdown()
            httpd.server_close()
            thread.join()


class ServerCachingAndCompressionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.data_patch = patch.object(server, 'DATA', Path(self.temp.name))
        self.data_patch.start()
        self.orig_log = server.Handler.log_message
        server.Handler.log_message = lambda *a: None
        server.init_storage('perf123')
        self.http = server.ThreadingHTTPServer(('127.0.0.1', 0), server.Handler)
        self.thread = threading.Thread(target=self.http.serve_forever, daemon=True)
        self.thread.start()
        self.port = self.http.server_port

    def tearDown(self):
        server.Handler.log_message = self.orig_log
        self.http.shutdown()
        self.http.server_close()
        self.thread.join()
        self.data_patch.stop()
        self.temp.cleanup()

    def test_api_gzip_and_static_etag_cache_control(self):
        # Populate enough inbox entries to trigger gzip (>512 bytes)
        with server.database() as db:
            for i in range(10):
                item = {'id': str(i), 'source': 'tmdb', 'kind': 'movie', 'title': f'Movie {i}', 'summary': 'A' * 120}
                db.execute('INSERT INTO selections (id,created,payload,handler_status) VALUES (?,?,?,?)',
                           (f'id-{i}', f'2026-01-01T00:00:{i:02d}Z', json.dumps(item), 'succeeded'))
        conn = http.client.HTTPConnection('127.0.0.1', self.port)
        try:
            conn.request('GET', '/api/inbox', headers={'X-Pairing-Code': 'perf123', 'Accept-Encoding': 'gzip'})
            resp = conn.getresponse()
            raw = resp.read()
            self.assertEqual(resp.status, 200)
            self.assertEqual(resp.getheader('Content-Encoding'), 'gzip')
            self.assertEqual(resp.getheader('Cache-Control'), 'no-store')
            data = json.loads(gzip.decompress(raw))
            self.assertEqual(len(data['items']), 10)

            # Reuse same HTTP/1.1 keep-alive connection for static index.html + ETag 304
            if (server.ROOT / 'dist' / 'index.html').is_file():
                conn.request('GET', '/', headers={'Accept-Encoding': 'gzip'})
                r1 = conn.getresponse()
                r1.read()
                self.assertEqual(r1.status, 200)
                etag = r1.getheader('ETag')
                self.assertTrue(etag)
                self.assertEqual(r1.getheader('Cache-Control'), 'no-cache')

                conn.request('GET', '/', headers={'Accept-Encoding': 'gzip', 'If-None-Match': etag})
                r2 = conn.getresponse()
                body2 = r2.read()
                self.assertEqual(r2.status, 304)
                self.assertEqual(body2, b'')

            assets = list((server.ROOT / 'dist' / 'assets').glob('*.js')) if (server.ROOT / 'dist' / 'assets').is_dir() else []
            if assets:
                conn.request('GET', '/assets/' + assets[0].name, headers={'Accept-Encoding': 'gzip'})
                ra = conn.getresponse()
                ra.read()
                self.assertEqual(ra.status, 200)
                self.assertIn('immutable', ra.getheader('Cache-Control') or '')
                self.assertEqual(ra.getheader('Content-Encoding'), 'gzip')
        finally:
            conn.close()

    def test_tv_item_emits_poster_thumb(self):
        item = server.tv_item({'id': 5, 'name': 'Show', 'image': {'medium': 'https://img/m.jpg', 'original': 'https://img/o.jpg'}})
        self.assertEqual(item['poster'], 'https://img/o.jpg')
        self.assertEqual(item['posterThumb'], 'https://img/m.jpg')


class ClientCoalescingAndCacheTests(unittest.TestCase):
    def test_tmdb_coalesces_concurrent_details_and_emits_thumb(self):
        calls = []
        entered = threading.Event()
        release = threading.Event()

        def transport(url, headers):
            calls.append(url)
            if '/configuration' in url:
                return {'images': {'secure_base_url': 'https://image.tmdb.org/t/p/', 'poster_sizes': ['w342', 'w500', 'original'], 'backdrop_sizes': ['w500']}}
            if '/movie/42' in url:
                entered.set()
                release.wait(3)
                return {'id': 42, 'title': 'Film', 'release_date': '2024-01-01', 'genres': [{'id': 18, 'name': 'Drama'}], 'poster_path': '/p.jpg'}
            raise AssertionError(f'Unexpected URL: {url}')

        client = TMDBClient('token', transport)
        out = []
        t1 = threading.Thread(target=lambda: out.append(client.details('42')))
        t1.start()
        self.assertTrue(entered.wait(3))
        t2 = threading.Thread(target=lambda: out.append(client.details('42')))
        t2.start()
        time.sleep(0.05)
        release.set()
        t1.join(3)
        t2.join(3)
        self.assertEqual(len(out), 2)
        self.assertEqual(out[0]['poster'], 'https://image.tmdb.org/t/p/w500/p.jpg')
        self.assertEqual(out[0]['posterThumb'], 'https://image.tmdb.org/t/p/w342/p.jpg')
        # Singleflight ensured /movie/42 was requested only once and /genre/movie/list was skipped.
        self.assertEqual(sum('/movie/42' in u for u in calls), 1)
        self.assertEqual(sum('/genre/movie/list' in u for u in calls), 0)

    def test_yts_caches_and_emits_poster_thumb(self):
        calls = []

        def transport(url, headers):
            calls.append(url)
            return {'status': 'ok', 'data': {'movie': {
                'id': 7, 'title': 'YTS Film', 'medium_cover_image': 'https://img/med.jpg',
                'large_cover_image': 'https://img/large.jpg'}}}

        client = YTSClient(transport)
        first = client.details('7')
        second = client.details('7')
        self.assertEqual(len(calls), 1)
        self.assertEqual(first['poster'], 'https://img/large.jpg')
        self.assertEqual(first['posterThumb'], 'https://img/med.jpg')
        self.assertEqual(second['id'], '7')


if __name__ == '__main__':
    unittest.main()
