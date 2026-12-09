"""YTS movie catalog and server-owned magnet release choices."""
from concurrent.futures import Future
import html
import os
import re
import threading
import time
from urllib.parse import urlencode, urlsplit

from integration_errors import IntegrationError
from magnets import tv_magnet
from tmdb import _http_json


# Public trackers used by Couch Cue's original YTS integration.
YTS_TRACKERS = ('udp://tracker.opentrackr.org:1337/announce',
                'udp://tracker.torrent.eu.org:451/announce',
                'udp://tracker.dler.org:6969/announce',
                'udp://open.stealth.si:80/announce',
                'udp://open.demonii.com:1337/announce')

_CACHE = {}
_INFLIGHT = {}
_LOCK = threading.RLock()
_MAX_CACHE = 256


class YTSClient:
    def __init__(self, transport=None):
        self.base = os.environ.get('YTS_API_BASE', 'https://movies-api.accel.li/api/v2/').rstrip('/')
        self.transport = transport or _http_json
        self._namespace = None if transport is None else object()

    def _get(self, endpoint, params):
        try:
            url = urlsplit(self.base)
            if url.scheme not in ('http', 'https') or not url.hostname or url.username or url.password or url.query or url.fragment:
                raise ValueError('Invalid API base')
            query = urlencode(sorted(params.items()))
            key = (self.base, self._namespace, endpoint, query)
            now = time.monotonic()
            with _LOCK:
                cached = _CACHE.get(key)
                if cached and cached[0] > now:
                    _CACHE.pop(key)
                    _CACHE[key] = cached
                    return cached[1]
                pending = _INFLIGHT.get(key)
                owner = pending is None
                if owner:
                    pending = _INFLIGHT[key] = Future()
            if not owner:
                return pending.result()
            try:
                result = self.transport(self.base + '/' + endpoint + '?' + query,
                                        {'Accept': 'application/json', 'User-Agent': 'CouchCue/1.0'})
                if not isinstance(result, dict) or result.get('status') != 'ok' or not isinstance(result.get('data'), dict):
                    raise ValueError('Invalid response')
                data = result['data']
                ttl = 300 if endpoint == 'movie_details.json' else 180
                with _LOCK:
                    _CACHE.pop(key, None)
                    if len(_CACHE) >= _MAX_CACHE:
                        _CACHE.pop(next(iter(_CACHE)))
                    _CACHE[key] = (time.monotonic() + ttl, data)
                pending.set_result(data)
                return data
            except BaseException as exc:
                pending.set_exception(exc)
                raise
            finally:
                with _LOCK:
                    if _INFLIGHT.get(key) is pending:
                        _INFLIGHT.pop(key, None)
        except Exception:
            raise IntegrationError('YTS is unavailable. Try again later.', 'upstream_unavailable', 502) from None

    @staticmethod
    def normalize(movie):
        if not isinstance(movie, dict) or not re.fullmatch(r'[0-9]{1,12}', str(movie.get('id', ''))) or not isinstance(movie.get('title'), str):
            raise IntegrationError('YTS returned an invalid movie.', 'invalid_response', 502)
        def image(value):
            return value if isinstance(value, str) and value.startswith(('https://', 'http://')) else None
        summary = movie.get('description_full') or movie.get('summary') or ''
        poster = image(movie.get('large_cover_image') or movie.get('medium_cover_image'))
        thumb = image(movie.get('medium_cover_image') or movie.get('large_cover_image'))
        return {'id': str(movie['id']), 'source': 'yts', 'kind': 'movie', 'title': movie['title'],
                'year': movie.get('year'), 'rating': movie.get('rating'), 'runtime': movie.get('runtime'),
                'genres': movie.get('genres', []), 'poster': poster, 'posterThumb': thumb,
                'backdrop': image(movie.get('background_image_original')),
                'summary': html.unescape(re.sub('<[^>]+>', '', summary)).strip(),
                'imdbId': movie.get('imdb_code'), 'language': movie.get('language')}

    def movies(self, query, page, sort):
        params = {'limit': 20, 'page': page, 'sort_by': {'popular': 'download_count', 'rating': 'rating', 'newest': 'year'}.get(sort, 'download_count')}
        if query:
            params['query_term'] = query
        data = self._get('list_movies.json', params)
        return [self.normalize(m) for m in data.get('movies', [])], page * 20 < data.get('movie_count', 0)

    def _movie(self, movie_id):
        if not re.fullmatch(r'[0-9]{1,12}', str(movie_id)):
            raise ValueError('Invalid YTS movie ID.')
        movie = self._get('movie_details.json', {'movie_id': movie_id}).get('movie')
        if not isinstance(movie, dict) or str(movie.get('id')) != str(movie_id):
            raise IntegrationError('YTS movie was not found.', 'invalid_response', 502)
        return movie

    def details(self, movie_id):
        return self.normalize(self._movie(movie_id))

    def search(self, item, season=None):
        if item.get('kind') != 'movie':
            return {'items': [], 'warnings': ['YTS provides movies only. Choose Prowlarr in Settings or use a manual magnet for TV.']}
        if item.get('source') == 'yts':
            movie = self._movie(item['id'])
        else:
            imdb = item.get('imdbId')
            if not isinstance(imdb, str) or not re.fullmatch(r'tt[0-9]{1,12}', imdb):
                return {'items': [], 'warnings': ['No IMDb match is available for this movie on YTS.']}
            matches = self._get('list_movies.json', {'query_term': imdb, 'limit': 20}).get('movies', [])
            movie = next((m for m in matches if m.get('imdb_code') == imdb), None)
            if movie is None:
                return {'items': [], 'warnings': []}
        releases = []
        for torrent in movie.get('torrents', [])[:200]:
            info_hash = torrent.get('hash')
            if not isinstance(info_hash, str) or not re.fullmatch(r'[0-9a-fA-F]{40}', info_hash):
                continue
            title = ' '.join(str(value) for value in (movie['title'], torrent.get('quality'), torrent.get('type')) if value)
            releases.append({'title': title, 'indexer': 'YTS', 'quality': torrent.get('quality'),
                             'codec': torrent.get('video_codec'), 'language': movie.get('language'),
                             'sizeBytes': torrent.get('size_bytes'), 'seeds': torrent.get('seeds'),
                             'peers': torrent.get('peers'), 'publishedAt': torrent.get('date_uploaded'),
                             'magnetUri': 'magnet:?' + urlencode([('xt', 'urn:btih:' + info_hash), ('dn', movie['title']),
                                                                 *(('tr', tracker) for tracker in YTS_TRACKERS)])})
        return {'items': releases, 'warnings': []}

    def resolve(self, release):
        return tv_magnet(release['magnetUri'], release['title'])
