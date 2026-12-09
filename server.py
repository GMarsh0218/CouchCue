"""Couch Cue: same-origin React hosting, catalog proxy, and durable selection inbox."""
import argparse
import concurrent.futures
from contextlib import contextmanager
import hashlib
import hmac
import html
import ipaddress
import json
import mimetypes
import math
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer as HTTPServer
from urllib.parse import parse_qs, urlencode, urlparse
from urllib.error import HTTPError
import http_pool
from on_selection import on_selection
from magnets import tv_magnet
from torrent_engine import TorrentEngine, TorrentError
from integration_errors import IntegrationError
from integration_settings import IntegrationSettings
from prowlarr import ProwlarrClient
from releases import ReleaseBroker
from tmdb import TMDBClient
from yts import YTSClient
from env_config import load_env
from media_libraries import discover_libraries

ROOT = Path(__file__).resolve().parent
load_env(ROOT / '.env')
DATA = ROOT / 'data'
INTEGRATIONS = None
RELEASES = None
CACHE = {}
_REMOTE_INFLIGHT = {}
CACHE_LOCK = threading.Lock()
FAILURES = {}
DB_LOCK = threading.Lock()
PAIRING_CODE = ''
_PAIRING_DIGEST_CACHE = ('', hashlib.sha256(b'').digest())
ENGINE = None
STOPPING = False
OPTIONS_LOCK = threading.Lock()
_OPTIONS_CACHE = None
_INBOX_CACHE = None
_STATIC_CACHE = {}
_STATIC_LOCK = threading.Lock()
_SEARCH_POOL = concurrent.futures.ThreadPoolExecutor(max_workers=4, thread_name_prefix='catalog')
_HOSTNAME = socket.gethostname()

_PAIRING_RE = re.compile(r'[A-Za-z0-9]+')
_HTML_TAG_RE = re.compile(r'<[^>]+>')
_NUM_RE = re.compile(r'[0-9]{1,12}')
_RECEIPT_RE = re.compile(r'[a-zA-Z0-9-]{1,80}')
_REQUEST_ID_RE = re.compile(r'[a-zA-Z0-9-]{16,80}')
_HEX_HASH_RE = re.compile(r'(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})')
_IMDB_RE = re.compile(r'tt[0-9]{5,12}')
_COMPRESSIBLE_TYPES = ('text/', 'application/javascript', 'text/javascript', 'application/json', 'image/svg+xml')

# Allow validated Unicode fields even when JSON uses surrogate-pair escapes.
POST_BODY_LIMITS = {'/api/selections': 4096, '/api/inbox/remove': 4096, '/api/downloads': 48 * 1024,
                    '/api/options': 96 * 1024, '/api/downloads/move': 32 * 1024,
                    '/api/downloads/recover-storage': 4096, '/api/downloads/remove': 4096, '/api/downloads/pause': 4096,
                    '/api/downloads/resume': 4096, '/api/integrations': 16 * 1024,
                    '/api/integrations/test': 4096}


class ThreadingHTTPServer(HTTPServer):
    # Windows SO_REUSEADDR can let multiple app instances share a listening port.
    # Reserve it exclusively so phones always reach the instance shown in the terminal.
    allow_reuse_address = os.name != 'nt'
    daemon_threads = True
    request_queue_size = 64

    def server_bind(self):
        if os.name == 'nt':
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        super().server_bind()


@contextmanager
def database():
    connection = sqlite3.connect(DATA / 'inbox.sqlite3', timeout=5.0)
    try:
        with connection:
            yield connection
    finally:
        connection.close()


def _db_stamp(path):
    try:
        st = path.stat()
        base = (st.st_mtime_ns, st.st_size)
    except OSError:
        return None
    wal = Path(str(path) + '-wal')
    try:
        wst = wal.stat()
        return (base, wst.st_mtime_ns, wst.st_size)
    except OSError:
        return (base, 0, 0)


def pairing_code_value(value):
    if not isinstance(value, str) or not _PAIRING_RE.fullmatch(value):
        raise ValueError('Pairing code must contain one or more letters or numbers (A-Z, a-z, 0-9).')
    return value


def _pairing_digest():
    global _PAIRING_DIGEST_CACHE
    code = PAIRING_CODE
    cached_code, digest = _PAIRING_DIGEST_CACHE
    if cached_code == code:
        return digest
    digest = hashlib.sha256(code.encode()).digest()
    _PAIRING_DIGEST_CACHE = (code, digest)
    return digest


def init_storage(pairing_code=None):
    global PAIRING_CODE, INTEGRATIONS, RELEASES, _OPTIONS_CACHE, _INBOX_CACHE
    if pairing_code is not None:
        pairing_code_value(pairing_code)
    DATA.mkdir(exist_ok=True)
    code_file = DATA / 'pairing-code.txt'
    if pairing_code is None:
        pairing_code = (code_file.read_text(encoding='utf-8').strip() if code_file.exists()
                        else f'{secrets.randbelow(1_000_000):06d}')
    pairing_code_value(pairing_code)
    code_file.write_text(pairing_code, encoding='utf-8')
    PAIRING_CODE = pairing_code
    _OPTIONS_CACHE = None
    _INBOX_CACHE = None
    with database() as db:
        db.execute('PRAGMA journal_mode=WAL')
        db.execute('PRAGMA synchronous=NORMAL')
        db.execute('CREATE TABLE IF NOT EXISTS selections (id TEXT PRIMARY KEY, created TEXT, payload TEXT)')
        columns = {row[1] for row in db.execute('PRAGMA table_info(selections)')}
        if 'handler_status' not in columns:
            db.execute("ALTER TABLE selections ADD COLUMN handler_status TEXT NOT NULL DEFAULT 'unknown'")
        if 'handler_warning' not in columns:
            db.execute('ALTER TABLE selections ADD COLUMN handler_warning TEXT')
        if 'removed' not in columns:
            db.execute('ALTER TABLE selections ADD COLUMN removed INTEGER NOT NULL DEFAULT 0')
        db.execute('CREATE INDEX IF NOT EXISTS idx_selections_active ON selections(removed, created DESC)')
        db.execute('CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT)')
        db.execute('CREATE TABLE IF NOT EXISTS movie_mappings (imdb TEXT PRIMARY KEY,tmdb TEXT NOT NULL)')
    INTEGRATIONS = IntegrationSettings(DATA)
    RELEASES = ReleaseBroker(INTEGRATIONS)


def media_folders():
    options = download_options()
    return {key: options[key] for key in ('tvFolder', 'moviesFolder')}


def default_options():
    return {'tvFolder': '', 'moviesFolder': '',
            'downloadFolder': str(Path.home() / 'Downloads' / 'CouchCue'),
            'downloadLimitKiB': 0, 'uploadLimitKiB': 0, 'maxDownloads': 3,
            'seedingMode': 'ratio', 'seedRatio': 1.0}


def download_options():
    global _OPTIONS_CACHE
    db_path = DATA / 'inbox.sqlite3'
    stamp = _db_stamp(db_path)
    cache = _OPTIONS_CACHE
    if cache is not None and cache[0] == str(db_path) and cache[1] == stamp and stamp is not None:
        return dict(cache[2])
    with database() as db:
        rows = dict(db.execute('SELECT key,value FROM settings'))
    result = default_options()
    for key in result:
        if key in rows:
            result[key] = json.loads(rows[key]) if key in ('downloadLimitKiB', 'uploadLimitKiB', 'maxDownloads', 'seedRatio') else rows[key]
    _OPTIONS_CACHE = (str(db_path), _db_stamp(db_path), dict(result))
    return result


def checked_folder(value):
    if not isinstance(value, str) or not value.strip() or len(value) > 2048:
        raise ValueError('Select an existing folder on the server PC.')
    path = Path(value)
    if not path.is_absolute() or not path.is_dir():
        raise ValueError('Select an existing absolute folder on the server PC.')
    return str(path.resolve())


def save_options(payload):
    global _OPTIONS_CACHE
    if set(payload) - set(default_options()):
        raise ValueError('Unknown download setting.')
    with OPTIONS_LOCK:
        previous = download_options()
        values = {**previous, **payload}
        for key in ('tvFolder', 'moviesFolder', 'downloadFolder'):
            if key in payload:
                if key != 'downloadFolder' and payload[key] == '':
                    values[key] = ''
                else:
                    values[key] = checked_folder(payload[key])
        for key in ('downloadLimitKiB', 'uploadLimitKiB', 'maxDownloads'):
            minimum, maximum = (1, 100) if key == 'maxDownloads' else (0, 2097151)
            if type(values[key]) is not int or not minimum <= values[key] <= maximum:
                raise ValueError(f'{key} must be a whole number between {minimum} and {maximum}.')
        if values['seedingMode'] not in ('ratio', 'unlimited', 'stop'):
            raise ValueError('Choose a valid seeding mode.')
        ratio = values['seedRatio']
        if type(ratio) not in (int, float) or not math.isfinite(ratio) or not 0 < ratio <= 1000:
            raise ValueError('Seed ratio must be greater than zero and no more than 1000.')
        encoded = {key: str(value) for key, value in values.items()}
        applied = False
        try:
            with DB_LOCK, database() as db:
                db.executemany('INSERT OR REPLACE INTO settings VALUES (?,?)', encoded.items())
                if ENGINE is not None and ENGINE.ready:
                    ENGINE.update_settings(values)
                    applied = True
        except Exception:
            if applied:
                ENGINE.update_settings(previous)
            _OPTIONS_CACHE = None
            raise
        _OPTIONS_CACHE = (str(DATA / 'inbox.sqlite3'), _db_stamp(DATA / 'inbox.sqlite3'), dict(values))
        return values


def require_engine():
    if STOPPING:
        raise TorrentError('Couch Cue is shutting down. Reopen it to manage downloads.')
    if ENGINE is None or not ENGINE.ready:
        raise TorrentError(getattr(ENGINE, 'error', '') or 'The download engine is unavailable. Restart Couch Cue or run setup.')
    return ENGINE


def send_magnet(torrent, kind):
    return require_engine().add(torrent, kind)


def list_torrents(offset=0):
    return require_engine().list_torrents(offset=offset)


def relocate_torrent(torrent_id, destination):
    return require_engine().relocate(torrent_id, destination)


def remove_torrent(torrent_id, delete_files=False):
    return require_engine().remove(torrent_id, delete_files=delete_files)


def browse_folders(value):
    if not value:
        roots = ([Path(f'{drive}:/') for drive in 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'
                  if Path(f'{drive}:/').is_dir()] if os.name == 'nt' else [Path('/')])
        return {'path': '', 'parent': None, 'items': [{'name': str(p), 'path': str(p)} for p in roots]}
    path = Path(checked_folder(value))
    try:
        children = []
        with os.scandir(path) as entries:
            for entry in entries:
                try:
                    if entry.is_dir(follow_symlinks=True):
                        children.append({'name': entry.name, 'path': entry.path})
                except OSError:
                    continue
    except OSError:
        raise ValueError('This folder cannot be browsed. Check PC permissions.') from None
    children.sort(key=lambda item: item['name'].casefold())
    return {'path': str(path), 'parent': str(path.parent) if path.parent != path else '',
            'items': children}


def remote_json(url):
    now = time.monotonic()
    with CACHE_LOCK:
        cached = CACHE.get(url)
        if cached and cached[0] > now:
            CACHE.pop(url)
            CACHE[url] = cached
            return cached[1]
        pending = _REMOTE_INFLIGHT.get(url)
        owner = pending is None
        if owner:
            pending = _REMOTE_INFLIGHT[url] = concurrent.futures.Future()
    if not owner:
        return pending.result()
    try:
        result = http_pool.get_json(url, {'User-Agent': 'CouchCue/1.0', 'Accept': 'application/json'},
                                    timeout=12, max_bytes=8 * 1024 * 1024)
        with CACHE_LOCK:
            CACHE.pop(url, None)
            if len(CACHE) >= 300:
                CACHE.pop(next(iter(CACHE)))
            CACHE[url] = (time.monotonic() + 300, result)
        pending.set_result(result)
        return result
    except BaseException as exc:
        pending.set_exception(exc)
        raise
    finally:
        with CACHE_LOCK:
            if _REMOTE_INFLIGHT.get(url) is pending:
                _REMOTE_INFLIGHT.pop(url, None)


def plain(value):
    return html.unescape(_HTML_TAG_RE.sub('', value or '')).strip()


def movie_client():
    return TMDBClient(INTEGRATIONS.config()['tmdbReadAccessToken'])


def tv_item(s):
    img = s.get('image') or {}
    original = img.get('original')
    medium = img.get('medium')
    return {'id': str(s['id']), 'kind': 'tv', 'source': 'tvmaze', 'title': s['name'],
            'year': (s.get('premiered') or '')[:4], 'rating': (s.get('rating') or {}).get('average'),
            'runtime': s.get('averageRuntime') or s.get('runtime'), 'genres': s.get('genres', []),
            'poster': original, 'posterThumb': medium or original, 'summary': plain(s.get('summary')),
            'imdbId': (s.get('externals') or {}).get('imdb'), 'language': s.get('language'),
            'status': s.get('status')}


def movies(query, page, sort, filters=None):
    config = INTEGRATIONS.config()
    if not config['tmdbReadAccessToken'] and config['effectiveReleaseProvider'] == 'yts':
        return YTSClient().movies(query, page, sort)
    if page > 500:
        return [], False
    return movie_client().movies(query, page, sort, filters) if filters else movie_client().movies(query, page, sort)


def shows(query, page, sort):
    if query:
        if page > 1:
            return [], False
        data = [r['show'] for r in remote_json('https://api.tvmaze.com/search/shows?' + urlencode({'q': query}))]
    else:
        try:
            data = list(remote_json('https://api.tvmaze.com/shows?' + urlencode({'page': page - 1})))
        except HTTPError as error:
            if error.code != 404:
                raise
            error.close()
            return [], False
    if sort == 'rating' or not query:
        data.sort(key=lambda s: (s.get('rating') or {}).get('average') or 0, reverse=True)
    if sort == 'newest':
        data.sort(key=lambda s: s.get('premiered') or '', reverse=True)
    # TVmaze's show index is a catalog page, not a live popularity ranking.
    return [tv_item(s) for s in data], not query and bool(data)


def matches_filters(item, filters):
    genre = filters.get('genre')
    aliases = {'sci-fi': 'science fiction', 'science-fiction': 'science fiction'}
    def genre_key(value):
        key = value.casefold()
        return aliases.get(key, key)
    if genre and not any(isinstance(g, str) and genre_key(g) == genre_key(genre) for g in (item.get('genres') or [])):
        return False
    if filters.get('yearFrom') or filters.get('yearTo'):
        year = str(item.get('year') or '')
        if not re.fullmatch(r'\d{4}', year):
            return False
        if filters.get('yearFrom') and int(year) < filters['yearFrom']:
            return False
        if filters.get('yearTo') and int(year) > filters['yearTo']:
            return False
    if filters.get('minRating') is not None:
        rating = item.get('rating')
        if not isinstance(rating, (int, float)) or isinstance(rating, bool) or not rating or rating < filters['minRating']:
            return False
    return True


def catalog_filters(args):
    filters = {}
    genre = args.get('genre', [''])[0].strip()
    if genre:
        if len(genre) > 50 or not re.fullmatch(r"[\w &'-]+", genre):
            raise ValueError('Invalid genre')
        filters['genre'] = genre
    for field in ('yearFrom', 'yearTo'):
        value = args.get(field, [''])[0]
        if value:
            if not re.fullmatch(r'\d{4}', value) or not 1800 <= int(value) <= 2100:
                raise ValueError('Invalid year')
            filters[field] = int(value)
    if filters.get('yearFrom', 1800) > filters.get('yearTo', 2100):
        raise ValueError('Invalid year range')
    rating = args.get('minRating', [''])[0]
    if rating:
        if not re.fullmatch(r'(?:10(?:\.0)?|[0-9](?:\.[0-9])?)', rating):
            raise ValueError('Invalid rating')
        filters['minRating'] = float(rating)
    return filters


def search(query, kind, page, sort, filters=None):
    results = []
    warnings = []
    has_more = False
    if kind == 'movie':
        try:
            items, has_more = movies(query, page, sort, filters) if filters else movies(query, page, sort)
            results.append([item for item in items if matches_filters(item, filters)] if filters else items)
        except IntegrationError as error:
            warnings.append(str(error))
        except Exception:
            warnings.append('Movie catalog is unavailable. Try again shortly.')
    elif kind == 'tv':
        try:
            items, has_more = shows(query, page, sort)
            results.append([item for item in items if matches_filters(item, filters)] if filters else items)
        except IntegrationError as error:
            warnings.append(str(error))
        except Exception:
            warnings.append('TV catalog is unavailable. Try again shortly.')
    else:
        tasks = [('Movie', _SEARCH_POOL.submit(movies, query, page, sort, filters) if filters else _SEARCH_POOL.submit(movies, query, page, sort)),
                 ('TV', _SEARCH_POOL.submit(shows, query, page, sort))]
        for label, task in tasks:
            try:
                items, more = task.result()
                results.append([item for item in items if matches_filters(item, filters)] if filters else items)
                has_more = has_more or more
            except IntegrationError as error:
                warnings.append(str(error))
            except Exception:
                warnings.append(f'{label} catalog is unavailable. Try again shortly.')
    if len(results) == 1:
        merged = results[0]
    else:
        # Interleave sources without losing each provider's relevance ordering.
        merged = []
        for index in range(max((len(r) for r in results), default=0)):
            for items in results:
                if index < len(items):
                    merged.append(items[index])
    if sort == 'rating':
        merged.sort(key=lambda x: x.get('rating') or 0, reverse=True)
    elif sort == 'newest':
        merged.sort(key=lambda x: int(x.get('year') or 0), reverse=True)
    return {'items': merged, 'hasMore': has_more, 'warnings': warnings, 'pageComplete': not warnings}


def details(kind, item_id):
    if kind == 'movie':
        return movie_client().details(item_id)
    return tv_item(remote_json(f'https://api.tvmaze.com/shows/{item_id}'))


def show_seasons(show_id):
    seasons = remote_json(f'https://api.tvmaze.com/shows/{show_id}/seasons')
    return [{'id': str(s['id']), 'number': s.get('number'), 'name': s.get('name') or '',
             'episodeCount': s.get('episodeOrder'), 'premiereDate': s.get('premiereDate'),
             'endDate': s.get('endDate')} for s in seasons]


def handler_outcome(status, warning):
    result = {'handlerStatus': status}
    if warning:
        result['handlerWarning'] = warning
    elif status == 'pending':
        result['handlerWarning'] = 'Saved on your computer; the custom Python handler has not confirmed completion.'
    return result


def selection_key(item):
    def numeric(value):
        text = str(value)
        return str(int(text)) if _NUM_RE.fullmatch(text) else text
    return (item.get('source') or ('yts' if item['kind'] == 'movie' else 'tvmaze'),
            item['kind'], numeric(item['id']), numeric((item.get('season') or {}).get('id', '')))


def title_reference(payload):
    """Validate a catalog/receipt reference without contacting any provider."""
    if 'receiptId' in payload:
        receipt_id = payload['receiptId']
        if not isinstance(receipt_id, str) or not _RECEIPT_RE.fullmatch(receipt_id):
            raise ValueError('Invalid saved selection.')
        if any(key in payload for key in ('source', 'kind', 'id', 'seasonId')):
            raise ValueError('Use either a saved selection or a catalog reference.')
        with database() as db:
            row = db.execute('SELECT payload FROM selections WHERE id=?', (receipt_id,)).fetchone()
        if not row:
            raise ValueError('This saved selection is no longer available.')
        item = json.loads(row[0])
        return item, (*selection_key(item), receipt_id)
    kind, source, item_id = payload.get('kind'), payload.get('source'), payload.get('id')
    if kind not in ('movie', 'tv') or source not in (('tmdb', 'yts') if kind == 'movie' else ('tvmaze',)):
        raise ValueError('Choose a title from the current catalog.')
    if not isinstance(item_id, str) or not _NUM_RE.fullmatch(item_id):
        raise ValueError('Invalid title ID.')
    season_id = payload.get('seasonId')
    if season_id is not None and (kind != 'tv' or not isinstance(season_id, str) or not _NUM_RE.fullmatch(season_id)):
        raise ValueError('Invalid season selection.')
    item = {'source': source, 'kind': kind, 'id': str(int(item_id))}
    if season_id is not None:
        item['season'] = {'id': str(int(season_id))}
    return item, (*selection_key(item), '')


def resolved_reference(payload, for_release=False):
    reference, binding = title_reference(payload)
    source, kind, item_id, season_id, _ = binding
    if source == 'yts':
        if not binding[-1] or INTEGRATIONS.config()['effectiveReleaseProvider'] == 'yts':
            return YTSClient().details(item_id), None, binding
        if not for_release:
            return reference, None, binding
        imdb = reference.get('imdbId')
        if not isinstance(imdb, str) or not _IMDB_RE.fullmatch(imdb):
            raise IntegrationError('Find this movie in the current catalog to choose a release.', 'legacy_title_unmapped', 409)
        with database() as db:
            mapped = db.execute('SELECT tmdb FROM movie_mappings WHERE imdb=?', (imdb,)).fetchone()
        item = movie_client().details(mapped[0]) if mapped else movie_client().find_imdb(imdb)
        if not item or item.get('imdbId') != imdb:
            raise IntegrationError('Could not match this saved movie. Find it in the current catalog.', 'legacy_title_unmapped', 409)
        with DB_LOCK, database() as db:
            db.execute('INSERT OR REPLACE INTO movie_mappings VALUES (?,?)', (imdb, item['id']))
    else:
        item = details(kind, item_id)
    season = None
    if season_id:
        season = next((s for s in show_seasons(item_id) if str(s['id']) == season_id), None)
        if season is None:
            raise ValueError('This season does not belong to the selected show')
        item = {**item, 'season': season}
    if for_release and kind == 'tv' and (season is None or type(season.get('number')) is not int or season['number'] < 0):
        raise ValueError('Choose a numbered TV season before finding releases.')
    return item, season, binding


def selection_retry(payload):
    request_id = payload.get('requestId')
    if not isinstance(request_id, str) or not _REQUEST_ID_RE.fullmatch(request_id):
        raise ValueError('Invalid request ID')
    with DB_LOCK, database() as db:
        prior = db.execute('SELECT payload,handler_status,handler_warning FROM selections WHERE id=?', (request_id,)).fetchone()
    if prior:
        old = json.loads(prior[0])
        candidate = dict(payload)
        candidate.setdefault('source', 'yts' if payload['kind'] == 'movie' else 'tvmaze')
        if 'seasonId' in payload:
            candidate['season'] = {'id': payload['seasonId']}
        if selection_key(candidate) != selection_key(old):
            raise ValueError('Request ID was already used for another title or season')
        return {'receiptId': request_id, 'duplicate': True, **handler_outcome(prior[1], prior[2])}
    return None


def remove_inbox_item(receipt_id):
    """Hide every receipt for a saved title/season, retaining retry idempotency."""
    global _INBOX_CACHE
    with DB_LOCK, database() as db:
        row = db.execute('SELECT payload,removed FROM selections WHERE id=?', (receipt_id,)).fetchone()
        if row:
            key = selection_key(json.loads(row[0]))
            ids = [(saved_id,) for saved_id, payload in db.execute('SELECT id,payload FROM selections WHERE removed=0 ORDER BY created DESC,rowid DESC')
                   if selection_key(json.loads(payload)) == key]
            if ids and ids[0][0] != receipt_id:
                return {'removed': False, 'stale': True}
            if ids:
                db.executemany('UPDATE selections SET removed=1 WHERE id=?', ids)
                _INBOX_CACHE = None
    return {'removed': True}


def inbox_items():
    """Show the latest receipt per title/season, including existing duplicates."""
    global _INBOX_CACHE
    db_path = DATA / 'inbox.sqlite3'
    stamp = _db_stamp(db_path)
    cache = _INBOX_CACHE
    if cache is not None and cache[0] == str(db_path) and cache[1] == stamp and stamp is not None:
        return [dict(item) for item in cache[2]]
    items, seen = [], set()
    with database() as db:
        rows = db.execute('SELECT id,created,payload,handler_status,handler_warning FROM selections WHERE removed=0 ORDER BY created DESC, rowid DESC')
        for receipt_id, created, payload, status, warning in rows:
            item = json.loads(payload)
            key = selection_key(item)
            if key in seen:
                continue
            seen.add(key)
            item.pop('torrents', None)
            item.pop('magnetUri', None)
            item['source'] = key[0]
            item['receiptId'] = receipt_id
            item['receivedAt'] = created
            item.update(handler_outcome(status, warning))
            items.append(item)
            if len(items) == 50:
                break
    _INBOX_CACHE = (str(db_path), _db_stamp(db_path), [dict(item) for item in items])
    return items


def receive_selection(item, request_id):
    """Persist once per request ID. Hooks run after durable receipt, not on retries."""
    global _INBOX_CACHE
    now = datetime.now(timezone.utc).isoformat()
    with DB_LOCK, database() as db:
        prior = db.execute('SELECT payload,handler_status,handler_warning FROM selections WHERE id=?', (request_id,)).fetchone()
        if prior:
            old = json.loads(prior[0])
            if selection_key(old) != selection_key(item):
                raise ValueError('Request ID was already used for another title or season')
            return {'receiptId': request_id, 'duplicate': True, **handler_outcome(prior[1], prior[2])}
        db.execute("INSERT INTO selections (id,created,payload,handler_status) VALUES (?,?,?,'pending')", (request_id, now, json.dumps(item)))
        _INBOX_CACHE = None
    status, warning = 'succeeded', None
    try:
        on_selection({**item, 'receiptId': request_id, 'receivedAt': now})
    except Exception as error:
        print(f'Selection saved; custom handler failed: {error}', flush=True)
        status = 'failed'
        warning = 'Saved on your computer, but the custom Python handler failed.'
    with DB_LOCK, database() as db:
        db.execute('UPDATE selections SET handler_status=?,handler_warning=? WHERE id=?', (status, warning, request_id))
        _INBOX_CACHE = None
    return {'receiptId': request_id, **handler_outcome(status, warning)}


def _static_asset(path):
    try:
        st = path.stat()
    except OSError:
        return None
    stamp = (st.st_mtime_ns, st.st_size)
    key = str(path)
    with _STATIC_LOCK:
        cached = _STATIC_CACHE.get(key)
        if cached is not None and cached[0] == stamp:
            return cached
    raw = path.read_bytes()
    ctype = mimetypes.guess_type(key)[0] or 'application/octet-stream'
    etag = f'"{hashlib.sha256(raw).hexdigest()[:16]}"'
    gz = None
    if len(raw) >= 512 and ctype.startswith(_COMPRESSIBLE_TYPES):
        compressed = http_pool.compress_gzip(raw, level=6)
        if len(compressed) < len(raw):
            gz = compressed
    entry = (stamp, ctype, etag, raw, gz)
    with _STATIC_LOCK:
        if len(_STATIC_CACHE) >= 128:
            _STATIC_CACHE.pop(next(iter(_STATIC_CACHE)))
        _STATIC_CACHE[key] = entry
    return entry


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def setup(self):
        super().setup()
        try:
            self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except OSError:
            pass

    def _accepts_gzip(self):
        return 'gzip' in (self.headers.get('Accept-Encoding') or '').lower()

    def can_manage_folders(self):
        # Trust the socket peer, never Host, user-agent, or forwarded headers.
        address = ipaddress.ip_address(self.client_address[0])
        return address.is_loopback or bool(getattr(address, 'ipv4_mapped', None) and address.ipv4_mapped.is_loopback)

    def require_local_folders(self):
        if self.can_manage_folders():
            return True
        self.json_response(403, {'error': 'Change folder locations in Settings on the computer running Couch Cue.'})
        return False

    def json_response(self, status, value):
        body = json.dumps(value, separators=(',', ':')).encode()
        compressed = False
        if len(body) >= 512 and self._accepts_gzip():
            gz = http_pool.compress_gzip(body, level=1)
            if len(gz) < len(body):
                body = gz
                compressed = True
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        if compressed:
            self.send_header('Content-Encoding', 'gzip')
        self.send_header('Vary', 'Accept-Encoding')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.end_headers()
        self.wfile.write(body)

    def authorized(self):
        provided = self.headers.get('X-Pairing-Code', '')
        # No CORS headers: paired API calls must come from the app's origin.
        origin = self.headers.get('Origin')
        if origin and urlparse(origin).netloc != self.headers.get('Host'):
            self.json_response(403, {'error': 'Use the app on this server to connect.'})
            return False
        ip = self.client_address[0]
        now = time.monotonic()
        with CACHE_LOCK:
            attempts = [t for t in FAILURES.get(ip, []) if now - t < 60]
            if len(attempts) >= 10:
                self.json_response(429, {'error': 'Too many pairing attempts. Wait one minute.'})
                return False
            if not hmac.compare_digest(hashlib.sha256(provided.encode()).digest(), _pairing_digest()):
                FAILURES[ip] = attempts + [now]
                self.json_response(401, {'error': 'Enter the pairing code shown on your computer.'})
                return False
            FAILURES.pop(ip, None)
        return True

    def do_GET(self):
        parsed = urlparse(self.path)
        if parsed.path == '/api/health':
            return self.json_response(200, {'name': 'Couch Cue', 'online': True})
        if parsed.path.startswith('/api/'):
            if not self.authorized():
                return
            args = parse_qs(parsed.query)
            try:
                if parsed.path == '/api/status':
                    return self.json_response(200, {'name': _HOSTNAME, 'online': True,
                                                   'torrentEngineReady': ENGINE is not None and ENGINE.ready,
                                                   'torrentEngineError': getattr(ENGINE, 'error', '') or '',
                                                   'canManageFolders': self.can_manage_folders(),
                                                   'torrentMoveEnabled': self.can_manage_folders() and ENGINE is not None and ENGINE.ready})
                if parsed.path == '/api/options':
                    return self.json_response(200, download_options())
                if parsed.path == '/api/integrations':
                    return self.json_response(200, INTEGRATIONS.snapshot(local=self.can_manage_folders()))
                if parsed.path == '/api/media-libraries':
                    if not self.require_local_folders():
                        return
                    return self.json_response(200, discover_libraries())
                if parsed.path == '/api/folders':
                    if not self.require_local_folders():
                        return
                    return self.json_response(200, browse_folders(args.get('path', [''])[0]))
                if parsed.path in ('/api/releases', '/api/details'):
                    allowed = {'source', 'kind', 'id', 'seasonId', 'receiptId', 'refresh'}
                    if set(args) - allowed or any(len(values) != 1 for values in args.values()):
                        raise ValueError('Invalid title reference.')
                    reference = {key: values[0] for key, values in args.items() if key != 'refresh'}
                    item, season, binding = resolved_reference(reference, for_release=parsed.path == '/api/releases')
                    if parsed.path == '/api/details':
                        return self.json_response(200, item)
                    return self.json_response(200, RELEASES.search(item, season, binding, refresh=args.get('refresh') == ['1']))
                if parsed.path == '/api/downloads':
                    offset = int(args.get('offset', ['0'])[0])
                    if not 0 <= offset <= 1000000:
                        raise ValueError('Invalid torrent offset')
                    return self.json_response(200, list_torrents(offset=offset))
                if parsed.path == '/api/seasons':
                    show_id = args.get('showId', [''])[0]
                    if not _NUM_RE.fullmatch(show_id):
                        raise ValueError('Invalid show ID')
                    return self.json_response(200, {'items': show_seasons(show_id)})
                if parsed.path == '/api/search':
                    kind = args.get('kind', ['all'])[0]
                    if kind not in ('all', 'movie', 'tv'):
                        raise ValueError('Invalid catalog')
                    page = int(args.get('page', ['1'])[0])
                    if not 1 <= page <= 1000:
                        raise ValueError('Invalid page')
                    return self.json_response(200, search(args.get('q', [''])[0][:200], kind, page, args.get('sort', ['popular'])[0], catalog_filters(args)))
                if parsed.path == '/api/inbox':
                    return self.json_response(200, {'items': inbox_items()})
                return self.json_response(404, {'error': 'Endpoint not found'})
            except IntegrationError as error:
                return self.json_response(error.status, {'error': str(error), 'code': error.code})
            except TorrentError as error:
                return self.json_response(502, {'error': str(error)})
            except ValueError as error:
                return self.json_response(400, {'error': str(error)})
            except Exception:
                return self.json_response(502, {'error': 'Could not reach the catalog. Please try again.'})
        dist_root = (ROOT / 'dist').resolve()
        path = (dist_root / parsed.path.lstrip('/')).resolve()
        if not path.is_relative_to(dist_root):
            return self.json_response(403, {'error': 'Forbidden'})
        is_fallback = False
        if not path.is_file():
            path = dist_root / 'index.html'
            is_fallback = True
        asset = _static_asset(path)
        if asset is None:
            return self.json_response(503, {'error': 'Run npm install and npm run build first.'})
        _, ctype, etag, raw, gz = asset
        is_immutable = not is_fallback and parsed.path.startswith('/assets/')
        cache_control = 'public, max-age=31536000, immutable' if is_immutable else 'no-cache'
        inm = self.headers.get('If-None-Match', '')
        if inm and (inm.strip() == etag or etag in [part.strip() for part in inm.split(',')]):
            self.send_response(304)
            self.send_header('ETag', etag)
            self.send_header('Cache-Control', cache_control)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        use_gzip = gz is not None and self._accepts_gzip()
        body = gz if use_gzip else raw
        self.send_response(200)
        self.send_header('Content-Type', ctype)
        if use_gzip:
            self.send_header('Content-Encoding', 'gzip')
        self.send_header('Vary', 'Accept-Encoding')
        self.send_header('ETag', etag)
        self.send_header('Cache-Control', cache_control)
        self.send_header('Content-Length', str(len(body)))
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.send_header('Referrer-Policy', 'no-referrer')
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        path = urlparse(self.path).path
        if path not in POST_BODY_LIMITS:
            return self.json_response(404, {'error': 'Endpoint not found'})
        if not self.authorized():
            return
        if STOPPING:
            return self.json_response(503, {'error': 'Couch Cue is shutting down.'})
        try:
            length = int(self.headers.get('Content-Length', '0'))
            if length > POST_BODY_LIMITS[path]:
                return self.json_response(413, {'error': 'Request body is too large.'})
            if length <= 0:
                raise ValueError('Invalid request size')
            payload = json.loads(self.rfile.read(length))
            if not isinstance(payload, dict):
                raise ValueError('Expected an object')
            if path == '/api/options':
                if set(payload) & {'tvFolder', 'moviesFolder', 'downloadFolder'} and not self.require_local_folders():
                    return
                return self.json_response(200, save_options(payload))
            if path in ('/api/integrations', '/api/integrations/test'):
                if not self.can_manage_folders():
                    return self.json_response(403, {'error': 'Configure connections in Settings on the PC running Couch Cue.'})
                if path == '/api/integrations':
                    return self.json_response(200, INTEGRATIONS.save(payload))
                if set(payload) != {'provider'} or payload['provider'] not in ('prowlarr', 'tmdb'):
                    raise ValueError('Choose a connection to test.')
                config = INTEGRATIONS.config()
                if payload['provider'] == 'prowlarr':
                    return self.json_response(200, ProwlarrClient(config['prowlarrUrl'], config['prowlarrApiKey'],
                        indexer_ids=config['prowlarrIndexerIds'], allowed_redirect_hosts=config['prowlarrRedirectHosts']).test_connection())
                movie_client().movies('', 1, 'popular')
                return self.json_response(200, {'ok': True})
            if path == '/api/inbox/remove':
                receipt_id = payload.get('receiptId')
                if set(payload) != {'receiptId'} or not isinstance(receipt_id, str) or not _RECEIPT_RE.fullmatch(receipt_id):
                    raise ValueError('Select a saved entry; only receiptId is accepted.')
                return self.json_response(200, remove_inbox_item(receipt_id))
            if path in ('/api/downloads/pause', '/api/downloads/resume'):
                torrent_id = payload.get('torrentId')
                if set(payload) != {'torrentId'} or not isinstance(torrent_id, str) or not _HEX_HASH_RE.fullmatch(torrent_id):
                    raise ValueError('Select a valid torrent; only torrentId is accepted.')
                engine = require_engine()
                action = engine.pause if path.endswith('/pause') else engine.resume
                return self.json_response(200, action(torrent_id))
            if path == '/api/downloads/recover-storage':
                if not self.require_local_folders():
                    return
                torrent_id = payload.get('torrentId')
                if set(payload) != {'torrentId', 'choice'} or not isinstance(torrent_id, str) or not _HEX_HASH_RE.fullmatch(torrent_id) or payload.get('choice') not in ('source', 'destination'):
                    raise ValueError('Select a valid torrent and recovery location.')
                return self.json_response(200, require_engine().recover_storage(torrent_id, payload['choice']))
            if path == '/api/downloads/remove':
                torrent_id = payload.get('torrentId')
                if not isinstance(torrent_id, str) or not _HEX_HASH_RE.fullmatch(torrent_id):
                    raise ValueError('Select a valid torrent.')
                if set(payload) - {'torrentId', 'deleteFiles'} or not isinstance(payload.get('deleteFiles', False), bool):
                    raise ValueError('Only torrentId and a boolean deleteFiles are accepted.')
                return self.json_response(200, remove_torrent(torrent_id, delete_files=payload.get('deleteFiles', False)))
            if path == '/api/downloads/move':
                if not self.require_local_folders():
                    return
                torrent_id = payload.get('torrentId')
                if not isinstance(torrent_id, str) or not _HEX_HASH_RE.fullmatch(torrent_id):
                    raise ValueError('Select a valid torrent.')
                key = payload.get('folder')
                if key not in ('tvFolder', 'moviesFolder', 'custom'):
                    raise ValueError('Select a destination folder.')
                destination = checked_folder(payload.get('destination') if key == 'custom' else media_folders()[key])
                return self.json_response(200, relocate_torrent(torrent_id, destination))
            if path == '/api/downloads':
                if set(payload) - {'source', 'kind', 'id', 'seasonId', 'receiptId', 'releaseId', 'magnetUri'}:
                    raise ValueError('Choose a current release or a manual TV magnet.')
                if ('releaseId' in payload) == ('magnetUri' in payload):
                    raise ValueError('Choose one release or one manual TV magnet.')
                engine = require_engine()
                if 'magnetUri' in payload:
                    if payload.get('kind') != 'tv' or 'receiptId' in payload:
                        raise ValueError('Manual magnets are available for TV selections.')
                    tv_magnet(payload['magnetUri'], 'TV selection')
                    item, season, _ = resolved_reference(payload)
                    name = item['title'] + (f" - Season {season['number']}" if season else '')
                    return self.json_response(200, engine.add(tv_magnet(payload['magnetUri'], name), 'tv'))
                _, binding = title_reference(payload)
                return self.json_response(200, RELEASES.submit(payload['releaseId'], binding,
                    lambda torrent: engine.add(torrent, binding[1])))
            if set(payload) - {'source', 'kind', 'id', 'requestId', 'seasonId'}:
                raise ValueError('Invalid selection fields.')
            if payload.get('kind') not in ('movie', 'tv') or not isinstance(payload.get('id'), str) or not _NUM_RE.fullmatch(payload['id']):
                raise ValueError('Invalid title')
            if 'seasonId' in payload and (payload['kind'] != 'tv' or not isinstance(payload['seasonId'], str) or not _NUM_RE.fullmatch(payload['seasonId'])):
                raise ValueError('Invalid season selection')
            retry = selection_retry(payload)
            if retry:
                return self.json_response(200, retry)
            item, _, _ = resolved_reference(payload)
            self.json_response(200, receive_selection(item, payload['requestId']))
        except IntegrationError as error:
            self.json_response(error.status, {'error': str(error), 'code': error.code})
        except TorrentError as error:
            self.json_response(502, {'error': str(error)})
        except (ValueError, TypeError) as error:
            self.json_response(400, {'error': str(error)})
        except Exception:
            self.json_response(502, {'error': 'Could not verify this title or start the download. Please retry.' if path == '/api/downloads' else 'Could not save settings or complete this request. Please retry.'})


def main(argv=None, on_ready=None, stop_event=None):
    global ENGINE, STOPPING
    STOPPING = False
    parser = argparse.ArgumentParser(description='Start Couch Cue on your local network.')
    parser.add_argument('--pairing-code', help='Save a custom pairing code containing one or more letters or numbers.')
    args = parser.parse_args(argv)
    pairing_code = args.pairing_code if args.pairing_code is not None else os.environ.get('PAIRING_CODE') or None
    try:
        if pairing_code is not None:
            pairing_code_value(pairing_code)
    except ValueError as error:
        parser.error(str(error))
    try:
        port = int(os.environ.get('PORT', '8765'))
        if not 1 <= port <= 65535:
            raise ValueError
    except ValueError:
        parser.error('PORT must be an integer between 1 and 65535.')
    try:
        server = ThreadingHTTPServer(('0.0.0.0', port), Handler)
    except OSError:
        parser.error(f'Could not listen on port {port}. Stop the existing Couch Cue server before starting another, or change PORT in .env.')
    try:
        init_storage(pairing_code)
    except (ValueError, OSError) as error:
        server.server_close()
        parser.error(str(error))
    try:
        ENGINE = TorrentEngine(DATA, download_options())
        ENGINE.start()
    except Exception as error:
        # A missing native dependency must not take the catalog or inbox offline.
        print(f'Download engine unavailable: {error}', flush=True)
    try:
        print(f'\nCouch Cue is ready: http://localhost:{port}', flush=True)
        print('Downloads: ' + ('ready' if ENGINE is not None and ENGINE.ready else 'unavailable; check setup'), flush=True)
        try:
            addresses = socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET)
        except OSError:
            addresses = []
        for ip in sorted({r[4][0] for r in addresses}):
            if not ip.startswith('127.'):
                print(f'Phone on the same Wi-Fi: http://{ip}:{port}', flush=True)
        print(f'Pairing code: {PAIRING_CODE}\nSelections are saved in data/inbox.sqlite3. Ctrl+C stops the server.\n', flush=True)
        if on_ready is not None:
            on_ready(port)
        if stop_event is not None:
            def watch_shutdown():
                global STOPPING
                stop_event.wait()
                STOPPING = True
                server.shutdown()
            threading.Thread(target=watch_shutdown, daemon=True).start()
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        STOPPING = True
        server.server_close()
        if ENGINE is not None:
            ENGINE.close()
            ENGINE = None


if __name__ == '__main__':
    main()
