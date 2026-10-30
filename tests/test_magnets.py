import unittest
from magnets import tv_magnet


class MagnetTests(unittest.TestCase):
    def test_preserves_parameters_and_trackers_without_injection(self):
        uri = 'magnet:?xt=urn:btih:' + 'ab' * 20 + '&dn=Original&tr=udp%3A%2F%2Ftracker.example%3A80&ws=https%3A%2F%2Fexample.com'
        result = tv_magnet(uri, 'Catalog title')
        self.assertEqual(result['hash'], 'AB' * 20)
        self.assertEqual(result['magnetUri'], uri)
        bare = 'magnet:?xt=urn:btih:' + 'ab' * 20
        self.assertEqual(tv_magnet(bare, 'Example')['magnetUri'], bare)

    def test_base32_and_v2(self):
        self.assertEqual(tv_magnet('magnet:?xt=urn:btih:' + 'A' * 32, 'Example')['hash'], '00' * 20)
        self.assertEqual(tv_magnet('magnet:?xt=urn:btmh:1220' + 'ab' * 32, 'Example')['hash'], 'AB' * 32)

    def test_invalid_links(self):
        for uri in (None, '', 'https://example.com/file.torrent', 'magnet:?xt=urn:btih:invalid',
                    'magnet://host?xt=urn:btih:' + 'ab' * 20,
                    'magnet:?xt=urn:btih:' + 'ab' * 20 + '&xt=urn:btih:' + 'cd' * 20,
                    'magnet:?xt=urn:btih:' + 'ab' * 20 + '\n', 'a' * 3501):
            with self.subTest(uri=uri), self.assertRaises(ValueError):
                tv_magnet(uri, 'Example')
