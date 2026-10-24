import unittest
from urllib.parse import parse_qs, urlparse
from magnets import build_magnet, movie_torrents, tv_magnet, YTS_TRACKERS


class MagnetTests(unittest.TestCase):
    def test_tv_magnet_normalizes_hash_and_keeps_trackers(self):
        result = tv_magnet('magnet:?xt=urn:btih:' + 'ab' * 20 + '&dn=Wrong&tr=udp%3A%2F%2Ftracker.example%3A80', 'Example - Season 2')
        self.assertEqual(result['hash'], 'AB' * 20)
        params = parse_qs(urlparse(result['magnetUri']).query)
        self.assertEqual(params['dn'], ['Example - Season 2'])
        self.assertEqual(params['tr'], ['udp://tracker.example:80'])

    def test_tv_base32_hash_matches_hex_duplicate_lookup(self):
        result = tv_magnet('magnet:?xt=urn:btih:' + 'A' * 32, 'Example')
        self.assertEqual(result['hash'], '00' * 20)

    def test_invalid_tv_links_are_rejected(self):
        for uri in (None, '', 'https://example.com/file.torrent', 'magnet:?xt=urn:btih:invalid',
                    'magnet://host?xt=urn:btih:' + 'ab' * 20,
                    'magnet:?xt=urn:btih:' + 'ab' * 20 + '&xt=urn:btih:' + 'cd' * 20,
                    'magnet:?xt=urn:btih:' + 'ab' * 20 + '\n', 'a' * 3501):
            with self.subTest(uri=uri), self.assertRaises(ValueError):
                tv_magnet(uri, 'Example')

    def test_yts_format_preserves_hash_title_and_all_trackers(self):
        title = 'A & B + C / Café (2024)'
        magnet = build_magnet('ab' * 20, title)
        self.assertTrue(magnet.startswith('magnet:?xt=urn:btih:' + 'AB' * 20 + '&dn='))
        params = parse_qs(urlparse(magnet).query)
        self.assertEqual(params['xt'], ['urn:btih:' + 'AB' * 20])
        self.assertEqual(params['dn'], [title])
        self.assertEqual(params['tr'], list(YTS_TRACKERS))
        self.assertIn('A+%26+B+%2B+C', magnet)

    def test_rejects_malformed_hashes(self):
        for value in (None, '', 'g' * 40, 'a' * 39, 'a' * 40 + '&dn=other'):
            with self.subTest(value=value), self.assertRaises(ValueError):
                build_magnet(value, 'Example')

    def test_keeps_available_variants_and_skips_missing_hashes(self):
        movie = {'title': 'Example', 'year': 2024, 'torrents': [
            {'hash': 'a' * 40, 'quality': '720p'}, {'quality': '1080p'},
            {'hash': 'b' * 40, 'quality': '2160p', 'size_bytes': 1000}]}
        variants = movie_torrents(movie)
        self.assertEqual([v['quality'] for v in variants], ['720p', '2160p'])
        self.assertEqual(parse_qs(urlparse(variants[0]['magnetUri']).query)['dn'], ['Example (2024)'])
        self.assertEqual(variants[1]['sizeBytes'], 1000)
        self.assertEqual(movie_torrents({'title': 'Example'}), [])
