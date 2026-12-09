"""Prowlarr search and download proxy client. Private results must not reach clients.

Inject transport.request(url, headers, max_bytes, *, external, allowed_hosts) ->
(status, headers, bytes) for tests. Production transport pins external DNS answers.
"""
from concurrent.futures import Future, ThreadPoolExecutor
import hashlib
import http.client
import ipaddress
import json
import re
import socket
import ssl
import threading
import time
from urllib.parse import urlencode, urljoin, urlsplit, urlunsplit, parse_qs

import http_pool
from integration_errors import IntegrationError

TIMEOUT = 15
MAX_JSON = 4 * 1024 * 1024
MAX_TORRENT = 8 * 1024 * 1024
MAX_RESULTS = 200
MAX_REDIRECTS = 5
_CONN_CACHE_TTL = 60.0
_CONN_CACHE = {}
_CONN_INFLIGHT = {}
_CONN_LOCK = threading.RLock()
_EXECUTOR = ThreadPoolExecutor(max_workers=6, thread_name_prefix='prowlarr')


def normalize_url(url):
    if not isinstance(url, str) or not url or len(url) > 2048 or any(ord(c) < 33 or ord(c) == 127 for c in url):
        raise ValueError('Enter a valid Prowlarr HTTP(S) URL.')
    try:
        p = urlsplit(url)
        port = p.port
        if p.scheme.lower() not in ('http', 'https') or not p.hostname or p.username is not None or p.password is not None or p.query or p.fragment or '\\' in url or '%' in p.path:
            raise ValueError()
        if '%' in p.netloc or any(part in ('.', '..') for part in p.path.split('/')):
            raise ValueError()
        host = p.hostname.lower().encode('idna').decode('ascii')
        host = f'[{host}]' if ':' in host else host
        netloc = host + (f':{port}' if port is not None else '')
        return urlunsplit((p.scheme.lower(), netloc, p.path.rstrip('/'), '', ''))
    except (ValueError, UnicodeError):
        raise ValueError('Enter a valid Prowlarr HTTP(S) URL.') from None


def _origin(url):
    p = urlsplit(url)
    return (p.scheme.lower(), p.hostname.lower(), p.port or (443 if p.scheme.lower() == 'https' else 80))


def _error(status):
    if status in (401, 403):
        return IntegrationError('Prowlarr rejected its API key.', 'invalid_credentials', 502)
    if status == 429:
        return IntegrationError('Prowlarr or an indexer is rate limited. Try again later.', 'rate_limited', 429)
    if status in (404, 410):
        return IntegrationError('This release is no longer available. Refresh releases.', 'release_unavailable', 410)
    return IntegrationError('Prowlarr could not complete the request.', 'upstream_unavailable', 502)


def _magnet(uri):
    if not isinstance(uri, str) or len(uri) > 16384 or any(ord(c) < 32 or ord(c) == 127 for c in uri):
        return False
    p = urlsplit(uri)
    if p.scheme.lower() != 'magnet' or p.netloc or p.path or p.fragment:
        return False
    xt = parse_qs(p.query).get('xt', [])
    identities = set()
    for value in xt:
        lower = value.lower()
        if lower.startswith('urn:btih:'):
            if 'v1' in identities or not re.fullmatch(r'urn:btih:(?:[a-fA-F0-9]{40}|[a-zA-Z2-7]{32})', value, re.I):
                return False
            identities.add('v1')
        elif lower.startswith('urn:btmh:'):
            if 'v2' in identities or not re.fullmatch(r'urn:btmh:1220[a-fA-F0-9]{64}', value, re.I):
                return False
            identities.add('v2')
    return bool(identities)


class _Transport:
    def request(self, url, headers, max_bytes, *, external=False, allowed_hosts=()):
        p = urlsplit(url)
        if p.scheme not in ('http', 'https') or not p.hostname or p.username is not None or p.password is not None or p.fragment:
            raise IntegrationError('Invalid download destination.', 'invalid_release', 502)
        if not external:
            try:
                status, _, resp_headers, body = http_pool.request_bytes(
                    url, headers, timeout=TIMEOUT, max_bytes=max_bytes, accept_gzip=True)
                return status, resp_headers, body
            except ValueError:
                raise IntegrationError('The upstream response is too large.', 'invalid_response', 502) from None
            except IntegrationError:
                raise
            except (OSError, ssl.SSLError, http.client.HTTPException):
                raise IntegrationError('Could not reach Prowlarr or its indexer.', 'upstream_unavailable', 502) from None
        try:
            port = p.port or (443 if p.scheme == 'https' else 80)
            addresses = socket.getaddrinfo(p.hostname, port, type=socket.SOCK_STREAM)
            if not addresses:
                raise OSError('no addresses')
            allowed = p.hostname.lower().rstrip('.') in allowed_hosts
            if external and not allowed:
                for entry in addresses:
                    address = ipaddress.ip_address(entry[4][0].split('%')[0])
                    if not address.is_global:
                        raise IntegrationError('A download redirect targets a restricted network address.', 'blocked_redirect', 502)
            address = addresses[0][4][0]
            # Connect to the checked address, but use the URL hostname for TLS and Host.
            conn = http.client.HTTPSConnection(p.hostname, port, timeout=TIMEOUT) if p.scheme == 'https' else http.client.HTTPConnection(p.hostname, port, timeout=TIMEOUT)
            sock = socket.create_connection((address, port), TIMEOUT)
            try:
                if p.scheme == 'https':
                    sock = http_pool.ssl_context().wrap_socket(sock, server_hostname=p.hostname)
            except Exception:
                sock.close()
                raise
            conn.sock = sock
            path = urlunsplit(('', '', p.path or '/', p.query, ''))
            conn.request('GET', path, headers={**headers, 'Accept-Encoding': 'identity', 'Connection': 'close'})
            response = conn.getresponse()
            length = response.getheader('Content-Length')
            if length is not None and (not length.isdigit() or int(length) > max_bytes):
                raise IntegrationError('The upstream response is too large.', 'invalid_response', 502)
            body = response.read(max_bytes + 1)
            if len(body) > max_bytes:
                raise IntegrationError('The upstream response is too large.', 'invalid_response', 502)
            return response.status, {k.lower(): v for k, v in response.getheaders()}, body
        except IntegrationError:
            raise
        except (OSError, ValueError, ssl.SSLError, http.client.HTTPException):
            raise IntegrationError('Could not reach Prowlarr or its indexer.', 'upstream_unavailable', 502) from None
        finally:
            if 'conn' in locals():
                conn.close()


_PUBLIC = ('title', 'indexer', 'sizeBytes', 'seeds', 'peers', 'publishedAt', 'quality', 'codec', 'language')


def public_release(release):
    return {key: release.get(key) for key in _PUBLIC}


def _count(value):
    return value if type(value) is int and value >= 0 else None


def _text(value, limit):
    return value[:limit] if isinstance(value, str) else ''


class ProwlarrClient:
    def __init__(self, url, api_key, indexer_ids=None, allowed_redirect_hosts=(), transport=None):
        if not url or not api_key:
            raise IntegrationError('Set up Prowlarr in Settings on the computer.', 'setup_required', 503)
        self.url = normalize_url(url)
        if not isinstance(api_key, str) or not api_key or len(api_key) > 1024 or any(ord(c) < 33 or ord(c) == 127 for c in api_key):
            raise ValueError('Enter a valid Prowlarr API key.')
        self.api_key = api_key
        if indexer_ids is not None and (not isinstance(indexer_ids, (list, tuple)) or any(type(i) is not int or i <= 0 for i in indexer_ids)):
            raise ValueError('Invalid Prowlarr indexer selection.')
        self.indexer_ids = set(indexer_ids or [])
        self.allowed_redirect_hosts = frozenset(str(h).lower().rstrip('.') for h in allowed_redirect_hosts)
        self._custom_transport = transport is not None
        self.transport = transport or _Transport()

    def _cache_key(self):
        return (self.url, hashlib.sha256(self.api_key.encode()).hexdigest(), frozenset(self.indexer_ids))

    def _request(self, url, *, external=False, max_bytes=MAX_JSON):
        try:
            status, headers, body = self.transport.request(url, {} if external else {'X-Api-Key': self.api_key}, max_bytes, external=external, allowed_hosts=self.allowed_redirect_hosts)
            if not isinstance(body, bytes) or len(body) > max_bytes or not isinstance(headers, dict) or len(headers) > 100 or any(len(str(k)) + len(str(v)) > 16384 for k, v in headers.items()):
                raise IntegrationError('Prowlarr returned an invalid response.', 'invalid_response', 502)
            return status, headers, body
        except IntegrationError:
            raise
        except Exception:
            raise IntegrationError('Could not reach Prowlarr or its indexer.', 'upstream_unavailable', 502) from None

    def _json(self, path, params=()):
        url = self.url + path + (('?' + urlencode(params, doseq=True)) if params else '')
        status, _, body = self._request(url)
        if status != 200:
            raise _error(status)
        try:
            return json.loads(body)
        except (ValueError, UnicodeError, TypeError):
            raise IntegrationError('Prowlarr returned an invalid response.', 'invalid_response', 502) from None

    def test_connection(self):
        if self._custom_transport:
            status = self._json('/api/v1/system/status')
            resources = self._json('/api/v1/indexer')
            health = self._json('/api/v1/indexerstatus')
        else:
            f_status = _EXECUTOR.submit(self._json, '/api/v1/system/status')
            f_resources = _EXECUTOR.submit(self._json, '/api/v1/indexer')
            f_health = _EXECUTOR.submit(self._json, '/api/v1/indexerstatus')
            status = f_status.result()
            resources = f_resources.result()
            health = f_health.result()
        if not isinstance(status, dict) or not isinstance(resources, list) or not isinstance(health, list):
            raise IntegrationError('Prowlarr returned an invalid response.', 'invalid_response', 502)
        disabled_ids = {row['indexerId'] for row in health[:1000] if isinstance(row, dict) and type(row.get('indexerId')) is int and row.get('disabledTill')}
        indexers = []
        for raw in resources[:1000]:
            if not isinstance(raw, dict) or type(raw.get('id')) is not int or raw['id'] <= 0:
                continue
            if str(raw.get('protocol', '')).lower() != 'torrent' or raw.get('enable') is not True or raw.get('supportsSearch') is False:
                continue
            if self.indexer_ids and raw['id'] not in self.indexer_ids:
                continue
            indexers.append({'id': raw['id'], 'name': _text(raw.get('name'), 200), 'supportsSearch': raw.get('supportsSearch') is not False, 'disabled': raw['id'] in disabled_ids})
        result = {'version': _text(status.get('version'), 80), 'indexers': indexers, 'warnings': []}
        if any(i['disabled'] for i in indexers):
            result['warnings'].append('One or more indexers may be temporarily unavailable.')
        if not indexers:
            result['warnings'].append('No enabled torrent indexers are available for interactive search.')
        if not self._custom_transport:
            key = self._cache_key()
            with _CONN_LOCK:
                if len(_CONN_CACHE) >= 32:
                    _CONN_CACHE.pop(next(iter(_CONN_CACHE)))
                _CONN_CACHE[key] = (time.monotonic() + _CONN_CACHE_TTL, result)
        return result

    def _cached_connection(self):
        if self._custom_transport:
            return self.test_connection()
        key = self._cache_key()
        now = time.monotonic()
        with _CONN_LOCK:
            cached = _CONN_CACHE.get(key)
            if cached and cached[0] > now:
                return cached[1]
            pending = _CONN_INFLIGHT.get(key)
            owner = pending is None
            if owner:
                pending = _CONN_INFLIGHT[key] = Future()
        if not owner:
            return pending.result()
        try:
            result = self.test_connection()
            pending.set_result(result)
            return result
        except BaseException as exc:
            pending.set_exception(exc)
            raise
        finally:
            with _CONN_LOCK:
                if _CONN_INFLIGHT.get(key) is pending:
                    _CONN_INFLIGHT.pop(key, None)

    def _proxy_valid(self, value, indexer):
        if _magnet(value):
            return True
        try:
            p = urlsplit(value)
            if _origin(value) != _origin(self.url) or p.username is not None or p.password is not None or p.fragment:
                return False
            prefix = urlsplit(self.url).path
            paths = (f'{prefix}/{indexer}/download', f'{prefix}/api/v1/indexer/{indexer}/download')
            return p.path in paths and bool(p.query)
        except (TypeError, ValueError, AttributeError):
            return False

    def search(self, item, season=None):
        if not isinstance(item, dict) or not isinstance(item.get('title'), str) or not item['title'].strip():
            raise ValueError('A valid catalog title is required.')
        is_tv = item.get('kind') == 'tv' or item.get('source') == 'tvmaze'
        if is_tv and (not isinstance(season, dict) or type(season.get('number')) is not int or season['number'] < 0):
            raise ValueError('Select a numbered season.')
        connection = self._cached_connection()
        indexes = {x['id']: x['name'] for x in connection['indexers']}
        if not indexes:
            return {'items': [], 'warnings': list(connection['warnings'])}
        title = re.sub(r'[{}\x00-\x1f]', ' ', item['title']).strip()[:200]
        imdb = str(item.get('imdbId') or item.get('imdb_code') or '')
        structured = ''
        if re.fullmatch(r'tt\d{5,12}', imdb, re.I):
            structured = '{imdbId:' + imdb.lower() + '}'
            if is_tv:
                structured += '{season:' + str(season['number']) + '}'
        fallback = title + (f" S{season['number']:02d}" if is_tv else (f" {item['year']}" if str(item.get('year', '')).isdigit() else ''))
        params = [('type', 'tvsearch' if is_tv else 'movie'), ('categories', 5000 if is_tv else 2000), ('limit', MAX_RESULTS)] + [('indexerIds', i) for i in indexes]
        def query(q):
            raw = self._json('/api/v1/search', params + [('query', q)])
            if not isinstance(raw, list):
                raise IntegrationError('Prowlarr returned an invalid search response.', 'invalid_response', 502)
            return raw[:MAX_RESULTS]
        results, seen = [], set()
        # Fallback only when no usable, identity-compatible results remain.
        for q in ([structured, fallback] if structured else [fallback]):
            rows = query(q)
            for raw in rows:
                if not isinstance(raw, dict) or str(raw.get('protocol', '')).lower() != 'torrent':
                    continue
                indexer = raw.get('indexerId')
                if type(indexer) is not int or indexer not in indexes:
                    continue
                name = _text(raw.get('title'), 500).strip()
                if not name:
                    continue
                source = next((v for v in (raw.get('downloadUrl'), raw.get('magnetUrl')) if self._proxy_valid(v, indexer)), None)
                if source is None:
                    continue
                if imdb and raw.get('imdbId') and str(raw['imdbId']).removeprefix('tt').lstrip('0') != imdb.lower().removeprefix('tt').lstrip('0'):
                    continue
                provider = 'tvMazeId' if is_tv else 'tmdbId'
                if item.get('source') == ('tvmaze' if is_tv else 'tmdb') and item.get('id') and raw.get(provider) and str(raw[provider]) != str(item['id']):
                    continue
                key = (indexer, raw.get('guid') or source)
                if key in seen:
                    continue
                seen.add(key)
                text = name.lower()
                quality = next((x for x in ('2160p', '1080p', '720p', '480p') if x in text), None)
                codec = next((x for x in ('x265', 'h.265', 'hevc', 'x264', 'h.264', 'av1') if x in text), None)
                seeds, leechers = _count(raw.get('seeders')), _count(raw.get('leechers'))
                entry = {'title': name, 'indexer': indexes[indexer], 'sizeBytes': _count(raw.get('size')) or None, 'seeds': seeds,
                         'peers': seeds + leechers if seeds is not None and leechers is not None else None,
                         'publishedAt': _text(raw.get('publishDate'), 80) or None, 'quality': quality, 'codec': codec, 'language': None,
                         '_sourceUrl': source, '_indexerId': indexer}
                infohash = raw.get('infoHash')
                if isinstance(infohash, str) and re.fullmatch(r'[a-fA-F0-9]{40}', infohash):
                    entry['_expectedHashes'] = {'v1': infohash.lower()}
                elif isinstance(infohash, str) and re.fullmatch(r'[a-fA-F0-9]{64}', infohash):
                    entry['_expectedHashes'] = {'v2': infohash.lower()}
                results.append(entry)
            if results:
                break
        return {'items': results, 'warnings': list(connection['warnings'])}

    def resolve(self, release):
        if not isinstance(release, dict) or type(release.get('_indexerId')) is not int:
            raise IntegrationError('Invalid release selection.', 'invalid_release', 400)
        url = release.get('_sourceUrl')
        if not self._proxy_valid(url, release['_indexerId']):
            raise IntegrationError('Invalid release selection.', 'invalid_release', 400)
        left_prowlarr = False
        for hop in range(MAX_REDIRECTS + 1):
            if _magnet(url):
                result = {'magnetUri': url}
                break
            try:
                p = urlsplit(url)
                if p.scheme not in ('http', 'https') or not p.hostname or p.username is not None or p.password is not None or p.fragment:
                    raise ValueError()
                external = _origin(url) != _origin(self.url)
                if left_prowlarr and not external:
                    raise ValueError()
                if not external and not self._proxy_valid(url, release['_indexerId']):
                    raise ValueError()
                left_prowlarr = left_prowlarr or external
            except (ValueError, AttributeError):
                raise IntegrationError('Invalid download destination.', 'invalid_release', 502) from None
            status, headers, body = self._request(url, external=external, max_bytes=MAX_TORRENT)
            headers = {k.lower(): v for k, v in headers.items()}
            if status in (301, 302, 303, 307, 308):
                location = headers.get('location')
                if hop == MAX_REDIRECTS or not isinstance(location, str) or any(ord(c) < 32 for c in location):
                    raise IntegrationError('Invalid download redirect.', 'invalid_response', 502)
                url = urljoin(url, location)
                continue
            if status != 200:
                raise _error(status)
            if not isinstance(body, bytes) or not body.startswith(b'd') or not body.endswith(b'e'):
                raise IntegrationError('Indexer did not return a valid torrent file.', 'invalid_response', 502)
            result = {'torrentBytes': body}
            break
        if release.get('_expectedHashes'):
            result['expectedHashes'] = release['_expectedHashes']
        if release.get('title'):
            result['title'] = release['title']
        return result
