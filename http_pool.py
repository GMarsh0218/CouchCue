"""Pooled HTTP/1.1 keep-alive + gzip transport using only Python stdlib."""
import gzip
import http.client
import json
import queue
import socket
import ssl
import threading
import time
import zlib
from urllib.error import HTTPError
from urllib.parse import urlsplit, urlunsplit

_SSL_CONTEXT = ssl.create_default_context()
_SSL_LOCK = threading.Lock()
_POOL_LOCK = threading.Lock()
_POOLS = {}
_MAX_IDLE_PER_HOST = 6
_MAX_IDLE_SECONDS = 45.0


def ssl_context():
    """Return a shared default SSLContext so OS CA certs are loaded once."""
    return _SSL_CONTEXT


def _read_limited_gzip(raw, max_bytes):
    """Decompress gzip safely while enforcing an upper bound on output bytes."""
    decompressor = zlib.decompressobj(16 + zlib.MAX_WBITS)
    out = bytearray()
    view = memoryview(raw)
    step = 65536
    for offset in range(0, len(view), step):
        chunk = decompressor.decompress(view[offset:offset + step], max_bytes - len(out) + 1)
        out.extend(chunk)
        if len(out) > max_bytes:
            raise ValueError('Response too large')
    tail = decompressor.flush(max_bytes - len(out) + 1)
    out.extend(tail)
    if len(out) > max_bytes:
        raise ValueError('Response too large')
    return bytes(out)


def decode_body(body, headers, max_bytes):
    if not body:
        return body
    encoding = ''
    for key, value in headers.items():
        if key.lower() == 'content-encoding':
            encoding = value.strip().lower()
            break
    if not encoding or encoding == 'identity':
        if len(body) > max_bytes:
            raise ValueError('Response too large')
        return body
    if encoding == 'gzip':
        return _read_limited_gzip(body, max_bytes)
    if encoding == 'deflate':
        decompressor = zlib.decompressobj()
        out = decompressor.decompress(body, max_bytes + 1)
        if len(out) > max_bytes:
            raise ValueError('Response too large')
        out += decompressor.flush(max_bytes - len(out) + 1)
        if len(out) > max_bytes:
            raise ValueError('Response too large')
        return out
    raise ValueError('Unsupported content encoding')


def _pool_for(key):
    with _POOL_LOCK:
        pool = _POOLS.get(key)
        if pool is None:
            pool = queue.LifoQueue(maxsize=_MAX_IDLE_PER_HOST)
            _POOLS[key] = pool
        return pool


def _acquire(scheme, host, port, timeout):
    key = (scheme, host, port)
    pool = _pool_for(key)
    now = time.monotonic()
    while True:
        try:
            conn, expires = pool.get_nowait()
        except queue.Empty:
            break
        if expires > now and conn.sock is not None:
            conn.timeout = timeout
            try:
                conn.sock.settimeout(timeout)
            except OSError:
                conn.close()
                continue
            return conn, True
        try:
            conn.close()
        except Exception:
            pass
    if scheme == 'https':
        conn = http.client.HTTPSConnection(host, port, timeout=timeout, context=_SSL_CONTEXT)
    else:
        conn = http.client.HTTPConnection(host, port, timeout=timeout)
    return conn, False


def _release(scheme, host, port, conn):
    key = (scheme, host, port)
    pool = _pool_for(key)
    try:
        pool.put_nowait((conn, time.monotonic() + _MAX_IDLE_SECONDS))
    except queue.Full:
        try:
            conn.close()
        except Exception:
            pass


def request_bytes(url, headers=None, *, timeout=10, max_bytes=4 * 1024 * 1024, accept_gzip=True):
    """Perform a non-redirecting HTTP/1.1 GET using pooled keep-alive connections."""
    parsed = urlsplit(url)
    scheme = parsed.scheme.lower()
    if scheme not in ('http', 'https') or not parsed.hostname:
        raise ValueError('Invalid HTTP URL')
    host = parsed.hostname
    port = parsed.port or (443 if scheme == 'https' else 80)
    path = urlunsplit(('', '', parsed.path or '/', parsed.query, ''))
    req_headers = dict(headers or {})
    if not any(k.lower() == 'accept-encoding' for k in req_headers):
        req_headers['Accept-Encoding'] = 'gzip' if accept_gzip else 'identity'
    if not any(k.lower() == 'connection' for k in req_headers):
        req_headers['Connection'] = 'keep-alive'

    last_error = None
    for attempt in range(2):
        conn, reused = _acquire(scheme, host, port, timeout)
        keep = False
        try:
            conn.request('GET', path, headers=req_headers)
            response = conn.getresponse()
            length = response.getheader('Content-Length')
            if length is not None:
                if not length.isdigit() or int(length) > max_bytes:
                    raise ValueError('Response too large')
            raw = response.read(max_bytes + 1)
            if len(raw) > max_bytes:
                raise ValueError('Response too large')
            resp_headers = {k.lower(): v for k, v in response.getheaders()}
            status = response.status
            reason = response.reason
            keep = not response.will_close and response.version >= 11
            if keep:
                _release(scheme, host, port, conn)
            else:
                conn.close()
            body = decode_body(raw, resp_headers, max_bytes)
            return status, reason, resp_headers, body
        except (http.client.RemoteDisconnected, http.client.BadStatusLine, ConnectionResetError, BrokenPipeError, OSError) as exc:
            try:
                conn.close()
            except Exception:
                pass
            last_error = exc
            if reused and attempt == 0:
                continue
            raise
        except Exception:
            try:
                conn.close()
            except Exception:
                pass
            raise
    raise last_error


def get_json(url, headers=None, *, timeout=10, max_bytes=2 * 1024 * 1024):
    """Fetch JSON over pooled HTTP/1.1 + gzip; raises HTTPError on non-2xx."""
    status, reason, resp_headers, body = request_bytes(url, headers, timeout=timeout, max_bytes=max_bytes)
    if not 200 <= status < 300:
        raise HTTPError(url, status, reason, resp_headers, None)
    return json.loads(body)


def compress_gzip(data, level=5):
    return gzip.compress(data, compresslevel=level)
