"""TMDB movie catalog client; responses contain metadata only, never releases."""
import hashlib
import json
import math
import re
import threading
import time
from datetime import date
from urllib.error import HTTPError
from urllib.parse import urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

from integration_errors import IntegrationError

_BASE = 'https://api.themoviedb.org/3'
_CACHE = {}
_LOCK = threading.RLock()
_TTL = 300
_MAX_CACHE = 256
_MAX_BODY = 2 * 1024 * 1024


class _NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def _http_json(url, headers):
    request = Request(url, headers=headers)
    with build_opener(_NoRedirect()).open(request, timeout=10) as response:
        body = response.read(_MAX_BODY + 1)
    if len(body) > _MAX_BODY:
        raise ValueError('Response too large')
    return json.loads(body)


class TMDBClient:
    """Thread-safe cached client. transport(url, headers) returns decoded JSON."""
    def __init__(self, token, transport=None):
        self._token = (token or '').strip()
        self._fingerprint = hashlib.sha256(self._token.encode()).hexdigest()
        self._transport = transport or _http_json
        # Distinct injected transports must not share fixture data.
        self._namespace = None if transport is None else object()

    def _get(self, path, params=None):
        if not self._token:
            raise IntegrationError('Set up TMDB on the computer to browse movies.', 'setup_required', 503)
        params = dict(params or {})
        headers = {'Accept': 'application/json'}
        if re.fullmatch(r'[0-9a-fA-F]{32}', self._token):
            params['api_key'] = self._token
        else:
            headers['Authorization'] = 'Bearer ' + self._token
        query = urlencode(sorted(params.items()))
        key = (self._fingerprint, self._namespace, path, query)
        now = time.monotonic()
        with _LOCK:
            cached = _CACHE.get(key)
            if cached and cached[0] > now:
                return cached[1]
        try:
            data = self._transport(_BASE + path + ('?' + query if query else ''), headers)
            if not isinstance(data, dict):
                raise ValueError('Invalid response')
        except HTTPError as error:
            status = error.code
            error.close()
            if status in (401, 403):
                raise IntegrationError('TMDB credentials were rejected.', 'invalid_credentials', 502) from None
            if status == 429:
                raise IntegrationError('TMDB rate limit reached. Try again later.', 'rate_limited', 429) from None
            raise IntegrationError('TMDB is unavailable. Try again later.') from None
        except IntegrationError:
            raise
        except Exception:
            raise IntegrationError('TMDB is unavailable. Try again later.') from None
        with _LOCK:
            if len(_CACHE) >= _MAX_CACHE:
                _CACHE.pop(next(iter(_CACHE)))
            _CACHE[key] = (time.monotonic() + _TTL, data)
        return data

    def _artwork(self):
        data = self._get('/configuration').get('images')
        if not isinstance(data, dict):
            raise IntegrationError('TMDB returned an invalid response.')
        base = data.get('secure_base_url', '')
        if not isinstance(base, str):
            raise IntegrationError('TMDB returned an invalid response.')
        try:
            parsed = urlsplit(base)
        except ValueError:
            raise IntegrationError('TMDB returned an invalid response.') from None
        if parsed.scheme != 'https' or parsed.hostname != 'image.tmdb.org' or parsed.username or parsed.password or parsed.query or parsed.fragment:
            raise IntegrationError('TMDB returned an invalid response.')
        def size(name):
            values = data.get(name)
            if not isinstance(values, list) or not values:
                raise IntegrationError('TMDB returned an invalid response.')
            return 'w500' if 'w500' in values else ('original' if 'original' in values else values[-1])
        poster, backdrop = size('poster_sizes'), size('backdrop_sizes')
        if not all(isinstance(s, str) and re.fullmatch(r'(?:w[0-9]+|original)', s) for s in (poster, backdrop)):
            raise IntegrationError('TMDB returned an invalid response.')
        return base.rstrip('/'), poster, backdrop

    def _genres(self):
        genres = self._get('/genre/movie/list').get('genres')
        if not isinstance(genres, list):
            raise IntegrationError('TMDB returned an invalid response.')
        return {g['id']: g['name'] for g in genres if isinstance(g, dict) and type(g.get('id')) is int and isinstance(g.get('name'), str)}

    def _normalize(self, movie, artwork, genre_map):
        if not isinstance(movie, dict) or not re.fullmatch(r'[0-9]{1,12}', str(movie.get('id', ''))) or not isinstance(movie.get('title'), str):
            raise IntegrationError('TMDB returned an invalid response.')
        base, poster_size, backdrop_size = artwork
        def image(path, size):
            return base + '/' + size + path if isinstance(path, str) and re.fullmatch(r'/[A-Za-z0-9_.-]+', path) else None
        genres = movie.get('genres')
        if isinstance(genres, list):
            names = [g['name'] for g in genres if isinstance(g, dict) and isinstance(g.get('name'), str)]
        else:
            ids = movie.get('genre_ids')
            if ids is None:
                ids = []
            if not isinstance(ids, list):
                raise IntegrationError('TMDB returned an invalid response.')
            names = [genre_map[i] for i in ids if type(i) is int and i in genre_map]
        rating = movie.get('vote_average')
        if rating is not None and (type(rating) not in (int, float) or not math.isfinite(rating)):
            raise IntegrationError('TMDB returned an invalid response.')
        for field in ('overview', 'imdb_id', 'original_language'):
            if movie.get(field) is not None and not isinstance(movie[field], str):
                raise IntegrationError('TMDB returned an invalid response.')
        runtime = movie.get('runtime')
        if runtime is not None and (type(runtime) not in (int, float) or not math.isfinite(runtime)):
            raise IntegrationError('TMDB returned an invalid response.')
        release = movie.get('release_date') or ''
        return {'id': str(movie['id']), 'kind': 'movie', 'source': 'tmdb', 'title': movie['title'],
                'year': release[:4] if isinstance(release, str) and re.match(r'^\d{4}', release) else None,
                'rating': rating, 'runtime': runtime, 'genres': names,
                'poster': image(movie.get('poster_path'), poster_size), 'backdrop': image(movie.get('backdrop_path'), backdrop_size),
                'summary': movie.get('overview') or '', 'imdbId': movie.get('imdb_id'), 'language': movie.get('original_language')}

    def movies(self, query, page, sort, filters=None):
        if not isinstance(page, int) or isinstance(page, bool) or not 1 <= page <= 500:
            raise ValueError('Invalid movie catalog page')
        if sort not in ('popular', 'rating', 'newest'):
            sort = 'popular'
        filters = filters or {}
        params = {'page': page, 'include_adult': 'false'}
        if query:
            params['query'] = query
            data = self._get('/search/movie', params)
        else:
            if filters.get('genre'):
                genre_id = next((key for key, name in self._genres().items() if name.casefold() == filters['genre'].casefold()), None)
                if genre_id is None:
                    return [], False
                params['with_genres'] = genre_id
            if filters.get('yearFrom'):
                params['primary_release_date.gte'] = f"{filters['yearFrom']}-01-01"
            if filters.get('yearTo'):
                params['primary_release_date.lte'] = min(f"{filters['yearTo']}-12-31", date.today().isoformat())
            if filters.get('minRating') is not None:
                params['vote_average.gte'] = filters['minRating']
            params.update({'sort_by': {'popular': 'popularity.desc', 'rating': 'vote_average.desc', 'newest': 'primary_release_date.desc'}[sort],
                           'vote_count.gte': 100 if sort == 'rating' else 10})
            params.setdefault('primary_release_date.lte', date.today().isoformat())
            data = self._get('/discover/movie', params)
        results = data.get('results')
        total_pages = data.get('total_pages')
        if not isinstance(results, list) or not isinstance(total_pages, int):
            raise IntegrationError('TMDB returned an invalid response.')
        artwork, genres = self._artwork(), self._genres()
        items = [self._normalize(item, artwork, genres) for item in results]
        if query and sort in ('rating', 'newest'):
            field = 'rating' if sort == 'rating' else 'year'
            items.sort(key=lambda item: float(item.get(field) or 0), reverse=True)
        return items, page < min(total_pages, 500)

    def details(self, movie_id):
        if not re.fullmatch(r'[0-9]{1,12}', str(movie_id)):
            raise ValueError('Invalid movie ID')
        movie = self._get('/movie/' + str(movie_id))
        if str(movie.get('id', '')) != str(movie_id):
            raise IntegrationError('TMDB returned an invalid response.')
        return self._normalize(movie, self._artwork(), self._genres())

    def find_imdb(self, imdb_id):
        if not isinstance(imdb_id, str) or not re.fullmatch(r'tt[0-9]{1,12}', imdb_id):
            return None
        matches = self._get('/find/' + imdb_id, {'external_source': 'imdb_id'}).get('movie_results')
        if not isinstance(matches, list):
            raise IntegrationError('TMDB returned an invalid response.')
        if len(matches) != 1 or not isinstance(matches[0], dict):
            return None
        movie_id = matches[0].get('id')
        if not re.fullmatch(r'[0-9]{1,12}', str(movie_id)):
            return None
        movie = self.details(str(movie_id))
        return movie if movie.get('imdbId') == imdb_id else None
