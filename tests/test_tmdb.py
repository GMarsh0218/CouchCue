import json
import unittest
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit

from integration_errors import IntegrationError
from tmdb import TMDBClient


class Fixtures:
    def __init__(self):
        self.calls = []
        self.find = [{'id': 12}]
        self.imdb = 'tt12345'

    def __call__(self, url, headers):
        self.calls.append((url, headers))
        path = urlsplit(url).path.removeprefix('/3')
        if path == '/configuration':
            return {'images': {'secure_base_url': 'https://image.tmdb.org/t/p/', 'poster_sizes': ['w500', 'original'], 'backdrop_sizes': ['w500', 'original']}}
        if path == '/genre/movie/list':
            return {'genres': [{'id': 18, 'name': 'Drama'}]}
        if path.startswith('/find/'):
            return {'movie_results': self.find}
        if path == '/movie/12':
            return {'id': 12, 'title': 'Film', 'release_date': '2020-01-02', 'imdb_id': self.imdb, 'runtime': 100, 'genres': [{'id': 18, 'name': 'Drama'}], 'poster_path': '/poster.jpg'}
        return {'results': [{'id': 12, 'title': 'Film', 'release_date': '2020-01-02', 'genre_ids': [18], 'poster_path': '/poster.jpg', 'vote_average': 6}, {'id': 13, 'title': 'New', 'release_date': '2021-01-02', 'vote_average': 8}], 'total_pages': 2}


class TMDBTests(unittest.TestCase):
    def setUp(self):
        self.fixtures = Fixtures()
        self.client = TMDBClient('secret-token', self.fixtures)

    def test_search_normalization_paging_sort_and_cache(self):
        items, more = self.client.movies('Film & Co', 1, 'rating')
        self.assertTrue(more)
        self.assertEqual([item['id'] for item in items], ['13', '12'])
        movie = items[1]
        self.assertEqual((movie['source'], movie['kind'], movie['genres'], movie['year']), ('tmdb', 'movie', ['Drama'], '2020'))
        self.assertEqual(movie['poster'], 'https://image.tmdb.org/t/p/w500/poster.jpg')
        self.assertIsNone(movie['imdbId'])
        self.assertEqual(parse_qs(urlsplit(self.fixtures.calls[0][0]).query)['query'], ['Film & Co'])
        self.assertEqual(self.fixtures.calls[0][1]['Authorization'], 'Bearer secret-token')
        self.client.movies('Film & Co', 1, 'rating')
        self.assertEqual(len(self.fixtures.calls), 3)

    def test_discovery_filter_parameters(self):
        self.client.movies('', 1, 'popular', {'genre': 'Drama', 'yearFrom': 2000, 'yearTo': 2020, 'minRating': 7.0})
        url = next(url for url, _ in self.fixtures.calls if '/discover/movie' in url)
        params = parse_qs(urlsplit(url).query)
        self.assertEqual(params['with_genres'], ['18'])
        self.assertEqual(params['primary_release_date.gte'], ['2000-01-01'])
        self.assertEqual(params['primary_release_date.lte'], ['2020-12-31'])
        self.assertEqual(params['vote_average.gte'], ['7.0'])

    def test_discovery_constraints_and_details(self):
        self.client.movies('', 2, 'rating')
        query = parse_qs(urlsplit(self.fixtures.calls[0][0]).query)
        self.assertEqual(query['sort_by'], ['vote_average.desc'])
        self.assertEqual(query['vote_count.gte'], ['100'])
        self.assertIn('primary_release_date.lte', query)
        movie = self.client.details('12')
        self.assertEqual((movie['runtime'], movie['imdbId']), (100, 'tt12345'))

    def test_v3_api_key_uses_query_auth_for_all_requests(self):
        api_key = 'ab' * 16
        client = TMDBClient(api_key, self.fixtures)
        client.movies('Film', 1, 'popular')
        client.details('12')
        for url, headers in self.fixtures.calls:
            self.assertEqual(parse_qs(urlsplit(url).query)['api_key'], [api_key])
            self.assertNotIn('Authorization', headers)

    def test_api_key_errors_do_not_expose_credential(self):
        api_key = 'cd' * 16
        def fail(url, headers):
            raise HTTPError(url, 401, 'invalid key ' + api_key, {}, None)
        with self.assertRaises(IntegrationError) as caught:
            TMDBClient(api_key, fail).details('12')
        self.assertEqual(caught.exception.code, 'invalid_credentials')
        self.assertNotIn(api_key, str(caught.exception))

    def test_find_requires_unique_verified_external_id(self):
        self.assertEqual(self.client.find_imdb('tt12345')['id'], '12')
        self.assertIsNone(self.client.find_imdb('invalid'))
        other = Fixtures(); other.find = [{'id': 12}, {'id': 13}]
        self.assertIsNone(TMDBClient('token', other).find_imdb('tt12345'))
        mismatch = Fixtures(); mismatch.imdb = 'tt999'
        self.assertIsNone(TMDBClient('token', mismatch).find_imdb('tt12345'))

    def test_errors_are_sanitized_and_setup_required(self):
        with self.assertRaises(IntegrationError) as error:
            TMDBClient('').details('12')
        self.assertEqual((error.exception.code, error.exception.status), ('setup_required', 503))
        for status, code, expected in [(401, 'invalid_credentials', 502), (403, 'invalid_credentials', 502), (429, 'rate_limited', 429), (500, 'upstream_unavailable', 502)]:
            def fail(url, headers, status=status):
                raise HTTPError(url + '?secret-token', status, 'secret-token', {}, None)
            with self.subTest(status=status), self.assertRaises(IntegrationError) as caught:
                TMDBClient('secret-token', fail).details('12')
            self.assertEqual((caught.exception.code, caught.exception.status), (code, expected))
            self.assertNotIn('secret-token', str(caught.exception))

    def test_bad_artwork_configuration_and_malformed_response(self):
        def bad(url, headers):
            if url.endswith('/configuration'):
                return {'images': {'secure_base_url': 'https://evil.test/', 'poster_sizes': ['w500'], 'backdrop_sizes': ['w500']}}
            return self.fixtures(url, headers)
        with self.assertRaises(IntegrationError):
            TMDBClient('token', bad).details('12')
        with self.assertRaises(IntegrationError):
            TMDBClient('token', lambda u, h: []).movies('a', 1, 'popular')

    def test_malformed_movie_fields_are_sanitized(self):
        for field, value in [('genre_ids', {}), ('overview', {'secret': 'do-not-log'}), ('vote_average', 'do-not-log'), ('runtime', [])]:
            def malformed(url, headers, field=field, value=value):
                result = self.fixtures(url, headers)
                if urlsplit(url).path.endswith('/movie/12'):
                    result[field] = value
                    if field == 'genre_ids':
                        result.pop('genres', None)
                return result
            with self.subTest(field=field), self.assertRaises(IntegrationError) as caught:
                TMDBClient('secret-token', malformed).details('12')
            self.assertNotIn('do-not-log', str(caught.exception))
            self.assertNotIn('secret-token', str(caught.exception))


if __name__ == '__main__':
    unittest.main()
