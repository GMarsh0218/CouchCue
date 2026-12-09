"""Computer-side integration settings, separate from download engine options."""
from concurrent.futures import Future
from contextlib import contextmanager
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import sqlite3
import socket
import threading
import time
from urllib.parse import urlsplit

from integration_errors import IntegrationError
from prowlarr import normalize_url


ENV = {'prowlarrUrl': 'PROWLARR_URL', 'prowlarrApiKey': 'PROWLARR_API_KEY',
       'tmdbReadAccessToken': 'TMDB_READ_ACCESS_TOKEN'}
DEFAULTS = {'prowlarrUrl': '', 'prowlarrApiKey': '', 'prowlarrIndexerIds': [],
            'prowlarrRedirectHosts': [], 'tmdbReadAccessToken': '', 'releaseProvider': 'auto'}
SECRETS = {'prowlarrApiKey', 'tmdbReadAccessToken'}


def checked_url(value):
    if value == '':
        return ''
    return normalize_url(value)


def checked_hosts(values):
    if not isinstance(values, list) or len(values) > 32:
        raise ValueError('Enter at most 32 permitted redirect hostnames.')
    result = []
    for host in values:
        if not isinstance(host, str) or len(host) > 253:
            raise ValueError('Enter hostnames only for permitted redirects.')
        host = host.strip().lower()
        try:
            ipaddress.ip_address(host)
        except ValueError:
            if not re.fullmatch(r'[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?', host) or '..' in host:
                raise ValueError('Enter hostnames only for permitted redirects.') from None
        if host not in result:
            result.append(host)
    return result


class IntegrationSettings:
    def __init__(self, data_dir):
        self.data_dir = Path(data_dir)
        self.path = self.data_dir / 'integrations.sqlite3'
        self.guard = threading.RLock()
        self._availability = {}
        self._probes = {}
        self._probe_lock = threading.Lock()
        self._saved_cache = None
        self._gen_cache = None
        self.data_dir.mkdir(parents=True, exist_ok=True)
        with self._database() as db:
            db.execute('CREATE TABLE IF NOT EXISTS integrations (key TEXT PRIMARY KEY,value TEXT NOT NULL)')
        if os.name != 'nt':
            self.path.chmod(0o600)

    @contextmanager
    def _database(self):
        db = sqlite3.connect(self.path)
        try:
            with db:
                yield db
        finally:
            db.close()

    def _stat_key(self):
        try:
            st = self.path.stat()
            return (st.st_mtime_ns, st.st_size)
        except OSError:
            return None

    def _saved_rows(self):
        stat_key = self._stat_key()
        if self._saved_cache is not None and self._saved_cache[0] == stat_key and stat_key is not None:
            return self._saved_cache[1]
        with self._database() as db:
            saved = {key: json.loads(value) for key, value in db.execute('SELECT key,value FROM integrations')}
        self._saved_cache = (self._stat_key(), saved)
        return saved

    def config(self):
        with self.guard:
            saved = self._saved_rows()
            values = {key: list(saved[key]) if isinstance(saved.get(key), list) else saved.get(key, list(value) if isinstance(value, list) else value)
                      for key, value in DEFAULTS.items()}
            for key, env in ENV.items():
                if env in os.environ:
                    values[key] = os.environ[env]
        values['effectiveReleaseProvider'] = self.effective_provider(values)
        cache_key = tuple((k, tuple(v) if isinstance(v, list) else v) for k, v in sorted(values.items()))
        gen_cache = self._gen_cache
        if gen_cache is not None and gen_cache[0] == cache_key:
            values['generation'] = gen_cache[1]
        else:
            generation = hashlib.sha256(json.dumps(values, sort_keys=True).encode()).hexdigest()
            self._gen_cache = (cache_key, generation)
            values['generation'] = generation
        return values

    def effective_provider(self, values):
        if values['releaseProvider'] != 'auto':
            return values['releaseProvider']
        if not values['prowlarrUrl'] or not values['prowlarrApiKey']:
            return 'yts'
        try:
            url = urlsplit(checked_url(values['prowlarrUrl']))
            address = (url.hostname, url.port or (443 if url.scheme == 'https' else 80))
            with self._probe_lock:
                cached = self._availability.get(address)
                if cached and cached[0] > time.monotonic():
                    return cached[1]
                pending = self._probes.get(address)
                owner = pending is None
                if owner:
                    pending = self._probes[address] = Future()
            if not owner:
                return pending.result()
            try:
                try:
                    with socket.create_connection(address, timeout=0.5):
                        provider = 'prowlarr'
                except OSError:
                    provider = 'yts'
                with self._probe_lock:
                    self._availability = {address: (time.monotonic() + 10, provider)}
                pending.set_result(provider)
                return provider
            except BaseException as exc:
                pending.set_exception(exc)
                raise
            finally:
                with self._probe_lock:
                    if self._probes.get(address) is pending:
                        self._probes.pop(address, None)
        except ValueError:
            return 'yts'

    def snapshot(self, local=False):
        values = self.config()
        result = {'releaseProvider': values['releaseProvider'],
                  'effectiveReleaseProvider': values['effectiveReleaseProvider'],
                  'prowlarrConfigured': bool(values['prowlarrUrl'] and values['prowlarrApiKey']),
                  'tmdbConfigured': bool(values['tmdbReadAccessToken']),
                  'prowlarrApiKeySet': bool(values['prowlarrApiKey']),
                  'tmdbReadAccessTokenSet': bool(values['tmdbReadAccessToken']),
                  'environmentControlled': [key for key, env in ENV.items() if env in os.environ]}
        if local:
            try:
                safe_url = checked_url(values['prowlarrUrl'])
            except ValueError:
                # Environment values are untrusted too. An invalid URL could
                # embed credentials and must not be echoed back into the UI.
                safe_url = ''
            result.update({key: values[key] for key in ('prowlarrIndexerIds', 'prowlarrRedirectHosts')})
            result['prowlarrUrl'] = safe_url
        return result

    def save(self, payload):
        if not isinstance(payload, dict) or set(payload) - set(DEFAULTS):
            raise ValueError('Unknown integration setting.')
        updates = {}
        for key, value in payload.items():
            if key in ENV and ENV[key] in os.environ:
                raise ValueError(f'{key} is controlled by an environment variable. Edit it on the PC and restart.')
            if key in SECRETS:
                if not isinstance(value, dict) or set(value) - {'action', 'value'}:
                    raise ValueError('Choose keep, replace, or clear for credentials.')
                action = value.get('action')
                if action == 'keep':
                    continue
                if action == 'clear':
                    updates[key] = ''
                elif action == 'replace':
                    secret = value.get('value')
                    if not isinstance(secret, str) or not secret.strip() or len(secret) > (1024 if key == 'prowlarrApiKey' else 4096) or any(ord(c) < 33 or ord(c) == 127 for c in secret):
                        raise ValueError('Enter a credential without spaces or control characters.')
                    updates[key] = secret
                else:
                    raise ValueError('Choose keep, replace, or clear for credentials.')
            elif key == 'prowlarrUrl':
                updates[key] = checked_url(value)
            elif key == 'releaseProvider':
                if value not in ('auto', 'yts', 'prowlarr'):
                    raise ValueError('Choose Automatic, YTS, or Prowlarr.')
                updates[key] = value
            elif key == 'prowlarrIndexerIds':
                if not isinstance(value, list) or len(value) > 100 or any(type(i) is not int or i <= 0 for i in value):
                    raise ValueError('Choose valid torrent indexer IDs.')
                updates[key] = list(dict.fromkeys(value))
            elif key == 'prowlarrRedirectHosts':
                updates[key] = checked_hosts(value)
        with self.guard, self._database() as db:
            db.executemany('INSERT OR REPLACE INTO integrations VALUES (?,?)',
                           [(key, json.dumps(value)) for key, value in updates.items()])
            self._saved_cache = None
            self._gen_cache = None
        return self.snapshot(local=True)

    @contextmanager
    def current_generation(self, generation):
        # Serialize the final native add with settings changes. Never hold this
        # lock while contacting an upstream provider.
        with self.guard:
            if self.config()['generation'] != generation:
                raise IntegrationError('Settings changed. Find releases again.', 'expired_release', 409)
            yield
