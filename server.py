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
from urllib.request import Request, urlopen
from urllib.error import HTTPError
from on_selection import on_selection
from magnets import movie_torrents, tv_magnet
from torrent_engine import TorrentEngine, TorrentError
from env_config import load_env
from media_libraries import discover_libraries

ROOT = Path(__file__).resolve().parent
load_env(ROOT / '.env')
DATA = ROOT / 'data'
# Current base published at https://yts.gg/api (the yts.gg/api/v2 base is legacy).
MOVIE_BASE = os.environ.get('YTS_API_BASE', 'https://movies-api.accel.li/api/v2/').rstrip('/')
CACHE = {}
CACHE_LOCK = threading.Lock()
FAILURES = {}
DB_LOCK = threading.Lock()
PAIRING_CODE = ''
ENGINE = None
STOPPING = False
OPTIONS_LOCK = threading.Lock()
# Allow validated Unicode fields even when JSON uses surrogate-pair escapes.
POST_BODY_LIMITS = {'/api/selections': 4096, '/api/inbox/remove': 4096, '/api/downloads': 48 * 1024,
                    '/api/options': 96 * 1024, '/api/downloads/move': 32 * 1024,
                    '/api/downloads/remove': 4096, '/api/downloads/pause': 4096,
                    '/api/downloads/resume': 4096}


class ThreadingHTTPServer(HTTPServer):
    # Windows SO_REUSEADDR can let multiple app instances share a listening port.
    # Reserve it exclusively so phones always reach the instance shown in the terminal.
    allow_reuse_address = os.name != 'nt'

    def server_bind(self):
        if os.name == 'nt':
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        super().server_bind()


@contextmanager
def database():
    connection = sqlite3.connect(DATA / 'inbox.sqlite3')
    try:
        with connection:
            yield connection
    finally:
        connection.close()


def pairing_code_value(value):
    if not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9]+', value):
        raise ValueError('Pairing code must contain one or more letters or numbers (A-Z, a-z, 0-9).')
    return value


def init_storage(pairing_code=None):
    global PAIRING_CODE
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
    with database() as db:
        db.execute('CREATE TABLE IF NOT EXISTS selections (id TEXT PRIMARY KEY, created TEXT, payload TEXT)')
        columns = {row[1] for row in db.execute('PRAGMA table_info(selections)')}
        if 'handler_status' not in columns:
            db.execute("ALTER TABLE selections ADD COLUMN handler_status TEXT NOT NULL DEFAULT 'unknown'")
        if 'handler_warning' not in columns:
            db.execute('ALTER TABLE selections ADD COLUMN handler_warning TEXT')
        if 'removed' not in columns:
            db.execute('ALTER TABLE selections ADD COLUMN removed INTEGER NOT NULL DEFAULT 0')
        db.execute('CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT)')


def media_folders():
    options = download_options()
    return {key: options[key] for key in ('tvFolder', 'moviesFolder')}


def default_options():
    return {'tvFolder': '', 'moviesFolder': '',
            'downloadFolder': str(Path.home() / 'Downloads' / 'CouchCue'),
            'downloadLimitKiB': 0, 'uploadLimitKiB': 0, 'maxDownloads': 3,
            'seedingMode': 'ratio', 'seedRatio': 1.0}


def download_options():
    with database() as db:
        rows = dict(db.execute('SELECT key,value FROM settings'))
    result = default_options()
    for key in result:
        if key in rows:
            result[key] = json.loads(rows[key]) if key in ('downloadLimitKiB', 'uploadLimitKiB', 'maxDownloads', 'seedRatio') else rows[key]
    return result


def checked_folder(value):
    if not isinstance(value, str) or not value.strip() or len(value) > 2048:
        raise ValueError('Select an existing folder on the server PC.')
    path = Path(value)
    if not path.is_absolute() or not path.is_dir():
        raise ValueError('Select an existing absolute folder on the server PC.')
    return str(path.resolve())


def save_options(payload):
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
            raise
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


def remove_torrent(torrent_id):
    return require_engine().remove(torrent_id)


def browse_folders(value):
    if not value:
        roots = ([Path(f'{drive}:/') for drive in 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'
                  if Path(f'{drive}:/').is_dir()] if os.name == 'nt' else [Path('/')])
        return {'path': '', 'parent': None, 'items': [{'name': str(p), 'path': str(p)} for p in roots]}
    path = Path(checked_folder(value))
    try:
        children = []
        for child in path.iterdir():
            try:
                if child.is_dir():
                    children.append({'name': child.name, 'path': str(child)})
            except OSError:
                continue
    except OSError:
        raise ValueError('This folder cannot be browsed. Check PC permissions.') from None
    return {'path': str(path), 'parent': str(path.parent) if path.parent != path else '',
            'items': sorted(children, key=lambda item: item['name'].casefold())}


def remote_json(url):
    with CACHE_LOCK:
        cached = CACHE.get(url)
        if cached and cached[0] > time.monotonic():
            return cached[1]
    req = Request(url, headers={'User-Agent': 'CouchCue/1.0', 'Accept': 'application/json'})
    with urlopen(req, timeout=12) as response:
        result = json.load(response)
    with CACHE_LOCK:
        if len(CACHE) > 300:
            CACHE.clear()
        CACHE[url] = (time.monotonic() + 300, result)
    return result


def plain(value):
    return html.unescape(re.sub('<[^>]+>', '', value or '')).strip()


def movie_item(m):
    return {'id': str(m['id']), 'kind': 'movie', 'source': 'yts', 'title': m['title'],
            'year': m.get('year'), 'rating': m.get('rating'), 'runtime': m.get('runtime'),
            'genres': m.get('genres', []), 'poster': m.get('large_cover_image') or m.get('medium_cover_image'),
            'backdrop': m.get('background_image_original'), 'summary': plain(m.get('description_full') or m.get('summary')),
            'imdbId': m.get('imdb_code'), 'language': m.get('language')}


def tv_item(s):
    return {'id': str(s['id']), 'kind': 'tv', 'source': 'tvmaze', 'title': s['name'],
            'year': (s.get('premiered') or '')[:4], 'rating': (s.get('rating') or {}).get('average'),
            'runtime': s.get('averageRuntime') or s.get('runtime'), 'genres': s.get('genres', []),
            'poster': (s.get('image') or {}).get('original'), 'summary': plain(s.get('summary')),
            'imdbId': (s.get('externals') or {}).get('imdb'), 'language': s.get('language'),
            'status': s.get('status')}


def movies(query, page, sort):
    params = {'limit': 20, 'page': page, 'sort_by': {'popular': 'download_count', 'rating': 'rating', 'newest': 'year'}.get(sort, 'download_count')}
    if query:
        params['query_term'] = query
    result = remote_json(MOVIE_BASE + '/list_movies.json?' + urlencode(params))
    if result.get('status') != 'ok':
        raise ValueError('Movie catalog returned an error')
    data = result.get('data', {})
    return [movie_item(m) for m in data.get('movies', [])], page * 20 < data.get('movie_count', 0)


def shows(query, page, sort):
    if query:
        if page > 1:
            return [], False
        data = [r['show'] for r in remote_json('https://api.tvmaze.com/search/shows?' + urlencode({'q': query}))]
    else:
        try:
            data = remote_json('https://api.tvmaze.com/shows?' + urlencode({'page': page - 1}))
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


def search(query, kind, page, sort):
    tasks = []
    results = []
    warnings = []
    has_more = False
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        if kind in ('all', 'movie'):
            tasks.append(('Movie', pool.submit(movies, query, page, sort)))
        if kind in ('all', 'tv'):
            tasks.append(('TV', pool.submit(shows, query, page, sort)))
        for label, task in tasks:
            try:
                items, more = task.result()
                results.append(items)
                has_more = has_more or more
            except Exception as error:
                print(f'{label} catalog: {error}', flush=True)
                warnings.append(f'{label} catalog is unavailable. Try again shortly.')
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
        result = remote_json(MOVIE_BASE + '/movie_details.json?' + urlencode({'movie_id': item_id}))
        if result.get('status') != 'ok' or not result.get('data', {}).get('movie', {}).get('id'):
            raise ValueError('Movie not found')
        movie = result['data']['movie']
        torrents = movie_torrents(movie)
        return {**movie_item(movie), 'torrents': torrents,
                'magnetUri': torrents[0]['magnetUri'] if torrents else None}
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
    return (item['kind'], str(item['id']), str((item.get('season') or {}).get('id') or ''))


def remove_inbox_item(receipt_id):
    """Hide every receipt for a saved title/season, retaining retry idempotency."""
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
    return {'removed': True}


def inbox_items():
    """Show the latest receipt per title/season, including existing duplicates."""
    items, seen = [], set()
    with database() as db:
        rows = db.execute('SELECT id,created,payload,handler_status,handler_warning FROM selections WHERE removed=0 ORDER BY created DESC, rowid DESC')
        for receipt_id, created, payload, status, warning in rows:
            item = json.loads(payload)
            key = selection_key(item)
            if key in seen:
                continue
            seen.add(key)
            items.append({**item, 'receiptId': receipt_id, 'receivedAt': created,
                          **handler_outcome(status, warning)})
            if len(items) == 50:
                break
    return items


def receive_selection(item, request_id):
    """Persist once per request ID. Hooks run after durable receipt, not on retries."""
    now = datetime.now(timezone.utc).isoformat()
    with DB_LOCK, database() as db:
        prior = db.execute('SELECT payload,handler_status,handler_warning FROM selections WHERE id=?', (request_id,)).fetchone()
        if prior:
            old = json.loads(prior[0])
            if (old['id'], old['kind'], (old.get('season') or {}).get('id')) != (item['id'], item['kind'], (item.get('season') or {}).get('id')):
                raise ValueError('Request ID was already used for another title or season')
            return {'receiptId': request_id, 'duplicate': True, **handler_outcome(prior[1], prior[2])}
        db.execute("INSERT INTO selections (id,created,payload,handler_status) VALUES (?,?,?,'pending')", (request_id, now, json.dumps(item)))
    status, warning = 'succeeded', None
    try:
        on_selection({**item, 'receiptId': request_id, 'receivedAt': now})
    except Exception as error:
        print(f'Selection saved; custom handler failed: {error}', flush=True)
        status = 'failed'
        warning = 'Saved on your computer, but the custom Python handler failed.'
    with DB_LOCK, database() as db:
        db.execute('UPDATE selections SET handler_status=?,handler_warning=? WHERE id=?', (status, warning, request_id))
    return {'receiptId': request_id, **handler_outcome(status, warning)}


class Handler(BaseHTTPRequestHandler):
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
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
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
            if not hmac.compare_digest(hashlib.sha256(provided.encode()).digest(), hashlib.sha256(PAIRING_CODE.encode()).digest()):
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
                    return self.json_response(200, {'name': socket.gethostname(), 'online': True,
                                                   'torrentEngineReady': ENGINE is not None and ENGINE.ready,
                                                   'torrentEngineError': getattr(ENGINE, 'error', '') or '',
                                                   'canManageFolders': self.can_manage_folders(),
                                                   'torrentMoveEnabled': self.can_manage_folders() and ENGINE is not None and ENGINE.ready})
                if parsed.path == '/api/options':
                    return self.json_response(200, download_options())
                if parsed.path == '/api/media-libraries':
                    if not self.require_local_folders():
                        return
                    return self.json_response(200, discover_libraries())
                if parsed.path == '/api/folders':
                    if not self.require_local_folders():
                        return
                    return self.json_response(200, browse_folders(args.get('path', [''])[0]))
                if parsed.path == '/api/torrents':
                    item_id = args.get('movieId', [''])[0]
                    if not re.fullmatch(r'[0-9]{1,12}', item_id):
                        raise ValueError('Invalid movie ID')
                    return self.json_response(200, {'items': details('movie', item_id)['torrents']})
                if parsed.path == '/api/downloads':
                    offset = int(args.get('offset', ['0'])[0])
                    if not 0 <= offset <= 1000000:
                        raise ValueError('Invalid torrent offset')
                    return self.json_response(200, list_torrents(offset=offset))
                if parsed.path == '/api/seasons':
                    show_id = args.get('showId', [''])[0]
                    if not re.fullmatch(r'[0-9]{1,12}', show_id):
                        raise ValueError('Invalid show ID')
                    return self.json_response(200, {'items': show_seasons(show_id)})
                if parsed.path == '/api/search':
                    kind = args.get('kind', ['all'])[0]
                    if kind not in ('all', 'movie', 'tv'):
                        raise ValueError('Invalid catalog')
                    page = int(args.get('page', ['1'])[0])
                    if not 1 <= page <= 1000:
                        raise ValueError('Invalid page')
                    return self.json_response(200, search(args.get('q', [''])[0][:200], kind, page, args.get('sort', ['popular'])[0]))
                if parsed.path == '/api/inbox':
                    return self.json_response(200, {'items': inbox_items()})
                return self.json_response(404, {'error': 'Endpoint not found'})
            except TorrentError as error:
                return self.json_response(502, {'error': str(error)})
            except ValueError as error:
                return self.json_response(400, {'error': str(error)})
            except Exception as error:
                print(f'API error: {error}', flush=True)
                return self.json_response(502, {'error': 'Could not reach the catalog. Please try again.'})
        path = (ROOT / 'dist' / parsed.path.lstrip('/')).resolve()
        if not path.is_relative_to((ROOT / 'dist').resolve()):
            return self.json_response(403, {'error': 'Forbidden'})
        if not path.is_file():
            path = ROOT / 'dist' / 'index.html'
        if not path.exists():
            return self.json_response(503, {'error': 'Run npm install and npm run build first.'})
        body = path.read_bytes()
        self.send_response(200)
        self.send_header('Content-Type', mimetypes.guess_type(str(path))[0] or 'application/octet-stream')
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
            if path == '/api/inbox/remove':
                receipt_id = payload.get('receiptId')
                if set(payload) != {'receiptId'} or not isinstance(receipt_id, str) or not re.fullmatch(r'[a-zA-Z0-9-]{1,80}', receipt_id):
                    raise ValueError('Select a saved entry; only receiptId is accepted.')
                return self.json_response(200, remove_inbox_item(receipt_id))
            if path in ('/api/downloads/pause', '/api/downloads/resume'):
                torrent_id = payload.get('torrentId')
                if set(payload) != {'torrentId'} or not isinstance(torrent_id, str) or not re.fullmatch(r'(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})', torrent_id):
                    raise ValueError('Select a valid torrent; only torrentId is accepted.')
                engine = require_engine()
                action = engine.pause if path.endswith('/pause') else engine.resume
                return self.json_response(200, action(torrent_id))
            if path == '/api/downloads/remove':
                torrent_id = payload.get('torrentId')
                if not isinstance(torrent_id, str) or not re.fullmatch(r'(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})', torrent_id):
                    raise ValueError('Select a valid torrent.')
                if set(payload) != {'torrentId'}:
                    raise ValueError('Only torrentId is accepted. Downloaded files are always kept.')
                return self.json_response(200, remove_torrent(torrent_id))
            if path == '/api/downloads/move':
                if not self.require_local_folders():
                    return
                torrent_id = payload.get('torrentId')
                if not isinstance(torrent_id, str) or not re.fullmatch(r'(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})', torrent_id):
                    raise ValueError('Select a valid torrent.')
                key = payload.get('folder')
                if key not in ('tvFolder', 'moviesFolder', 'custom'):
                    raise ValueError('Select a destination folder.')
                destination = checked_folder(payload.get('destination') if key == 'custom' else media_folders()[key])
                return self.json_response(200, relocate_torrent(torrent_id, destination))
            kind = payload.get('kind')
            item_id = str(payload.get('id', ''))
            request_id = str(payload.get('requestId', ''))
            if path == '/api/downloads':
                torrent_hash = payload.get('hash')
                if kind not in ('movie', 'tv') or not re.fullmatch(r'[0-9]{1,12}', item_id):
                    raise ValueError('Select a movie or TV show to download')
                if kind == 'tv':
                    # A show/season is metadata, not a torrent. Require an actual
                    # magnet and verify the season against the selected show.
                    torrent = tv_magnet(payload.get('magnetUri'), 'TV selection')
                    item = details('tv', item_id)
                    season_id = payload.get('seasonId')
                    name = item['title']
                    if season_id is not None:
                        if not re.fullmatch(r'[0-9]{1,12}', str(season_id)):
                            raise ValueError('Invalid season selection')
                        season = next((s for s in show_seasons(item_id) if s['id'] == str(season_id)), None)
                        if season is None:
                            raise ValueError('This season does not belong to the selected show')
                        name += f" - Season {season['number']}"
                    torrent = tv_magnet(payload.get('magnetUri'), name)
                    return self.json_response(200, send_magnet(torrent, kind))
                if not isinstance(torrent_hash, str) or not re.fullmatch(r'[0-9a-fA-F]{40}', torrent_hash):
                    raise ValueError('Select a valid torrent variant')
                item = details('movie', item_id)
                torrent = next((t for t in item['torrents'] if t['hash'].upper() == torrent_hash.upper()), None)
                if torrent is None:
                    raise ValueError('This torrent is no longer listed for the selected movie. Reopen the movie and try again.')
                return self.json_response(200, send_magnet(torrent, kind))
            if kind not in ('movie', 'tv') or not re.fullmatch(r'[0-9]{1,12}', item_id):
                raise ValueError('Invalid title')
            if not re.fullmatch(r'[a-zA-Z0-9-]{16,80}', request_id):
                raise ValueError('Invalid request ID')
            season_id = payload.get('seasonId')
            if season_id is not None and (kind != 'tv' or not re.fullmatch(r'[0-9]{1,12}', str(season_id))):
                raise ValueError('Invalid season selection')
            # Retrieve trusted catalog metadata; never execute commands supplied by a phone.
            item = details(kind, item_id)
            if season_id is not None:
                season = next((s for s in show_seasons(item_id) if s['id'] == str(season_id)), None)
                if season is None:
                    raise ValueError('This season does not belong to the selected show')
                item = {**item, 'season': season}
            self.json_response(200, receive_selection(item, request_id))
        except TorrentError as error:
            self.json_response(502, {'error': str(error)})
        except (ValueError, TypeError) as error:
            self.json_response(400, {'error': str(error)})
        except Exception as error:
            print(f'Handoff error: {error}', flush=True)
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
        port = int(os.environ.get('PORT', '8000'))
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
