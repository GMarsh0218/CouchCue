import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

from integration_errors import IntegrationError
from yts import YTSClient


MOVIE = {'id': 42, 'title': 'Example & Co', 'imdb_code': 'tt1234567',
         'summary': '<p>A movie &amp; more.</p>', 'torrents': [
             {'hash': 'ab' * 20, 'quality': '1080p', 'seeds': 8, 'size_bytes': 1234},
             {'hash': 'invalid', 'quality': '720p'}]}


class YTSTests(unittest.TestCase):
    def client(self):
        def transport(url, headers):
            self.url = url
            return {'status': 'ok', 'data': {'movie': MOVIE, 'movies': [MOVIE], 'movie_count': 21}}
        return YTSClient(transport)

    def test_catalog_pagination_sort_and_metadata_only(self):
        client = self.client()
        items, more = client.movies('a & b', 1, 'rating')
        self.assertTrue(more)
        self.assertEqual(parse_qs(urlsplit(self.url).query)['query_term'], ['a & b'])
        self.assertEqual(items[0]['source'], 'yts')
        self.assertEqual(items[0]['summary'], 'A movie & more.')
        self.assertNotIn('torrents', items[0])
        self.assertFalse(client.movies('', 2, 'popular')[1])
        self.assertNotIn('torrents', client.details('42'))

    def test_releases_validate_hash_and_resolve_magnet(self):
        client = self.client()
        releases = client.search({'kind': 'movie', 'source': 'yts', 'id': '42'})['items']
        self.assertEqual(len(releases), 1)
        torrent = client.resolve(releases[0])
        self.assertEqual(torrent['hash'], 'AB' * 20)
        self.assertEqual(parse_qs(urlsplit(torrent['magnetUri']).query)['dn'], ['Example & Co'])
        self.assertTrue(parse_qs(urlsplit(torrent['magnetUri']).query)['tr'])

    def test_tmdb_requires_exact_imdb_match_and_tv_has_explanation(self):
        client = self.client()
        self.assertEqual(len(client.search({'kind': 'movie', 'imdbId': 'tt1234567'})['items']), 1)
        self.assertFalse(client.search({'kind': 'movie', 'imdbId': 'tt7654321'})['items'])
        self.assertTrue(client.search({'kind': 'tv'})['warnings'])

    def test_unavailable_and_invalid_responses(self):
        for data in ({}, {'status': 'error'}, {'status': 'ok', 'data': {'movie': {'id': 9}}}):
            with self.subTest(data=data), self.assertRaises(IntegrationError):
                YTSClient(lambda *_: data).details('42')

    def test_broker_keeps_yts_magnets_server_side_and_expires_on_switch(self):
        import tempfile
        from integration_settings import IntegrationSettings
        from releases import ReleaseBroker
        with tempfile.TemporaryDirectory() as directory:
            settings = IntegrationSettings(directory)
            settings.save({'releaseProvider': 'yts'})
            broker = ReleaseBroker(settings)
            binding = ('yts', 'movie', '42', '', '')
            with patch('releases.YTSClient', return_value=self.client()):
                result = broker.search({'source': 'yts', 'kind': 'movie', 'id': '42'}, None, binding)
                self.assertNotIn('magnet:', repr(result))
                release_id = result['items'][0]['releaseId']
                torrent = broker.submit(release_id, binding, lambda torrent: torrent)
                self.assertEqual(torrent['hash'], 'AB' * 20)
                settings.save({'releaseProvider': 'prowlarr'})
                with self.assertRaises(IntegrationError):
                    broker.submit(release_id, binding, lambda _: self.fail('stale release'))
