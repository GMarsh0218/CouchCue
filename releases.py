"""Bounded server-owned release choices; upstream links never cross the API."""
from concurrent.futures import Future
import secrets
import threading
import time

from integration_errors import IntegrationError
from prowlarr import ProwlarrClient
from yts import YTSClient


PUBLIC_FIELDS = ('title', 'indexer', 'sizeBytes', 'seeds', 'peers', 'publishedAt',
                 'quality', 'codec', 'language')


class ReleaseBroker:
    def __init__(self, settings, client_factory=ProwlarrClient, clock=time.monotonic):
        self.settings = settings
        self.client_factory = client_factory
        self.clock = clock
        self.lock = threading.RLock()
        self.choices = {}
        self.searches = {}
        self.pending = {}
        self.adds = {}

    def _client(self, config):
        if config['effectiveReleaseProvider'] == 'yts':
            return YTSClient()
        return self.client_factory(config['prowlarrUrl'], config['prowlarrApiKey'],
                                   indexer_ids=config['prowlarrIndexerIds'],
                                   allowed_redirect_hosts=config['prowlarrRedirectHosts'])

    def _prune(self):
        now = self.clock()
        for release_id in list(self.choices):
            if self.choices[release_id]['expires'] <= now:
                self.choices.pop(release_id)
                self.adds.pop(release_id, None)
        for key in list(self.searches):
            if self.searches[key][0] <= now:
                self.searches.pop(key)

    def search(self, item, season, binding, refresh=False):
        config = self.settings.config()
        key = (config['generation'], tuple(binding))
        with self.lock:
            self._prune()
            cached = self.searches.get(key)
            if cached and not refresh and all(row['releaseId'] in self.choices for row in cached[1]['items']):
                return cached[1]
            pending = self.pending.get(key)
            owner = pending is None
            if owner:
                if len(self.pending) >= 16:
                    raise IntegrationError('Too many searches. Try again shortly.', 'rate_limited', 429)
                pending = self.pending[key] = Future()
        if not owner:
            return pending.result()
        try:
            found = self._client(config).search(item, season)
            with self.settings.current_generation(config['generation']), self.lock:
                self._prune()
                public = []
                for release in found['items'][:200]:
                    while len(self.choices) >= 1000:
                        evicted = next(iter(self.choices))
                        self.choices.pop(evicted)
                        self.adds.pop(evicted, None)
                    release_id = secrets.token_urlsafe(24)
                    self.choices[release_id] = {'release': release, 'binding': tuple(binding),
                                                'generation': config['generation'], 'config': config,
                                                'expires': self.clock() + 600}
                    public.append({'releaseId': release_id, **{k: release[k] for k in PUBLIC_FIELDS if k in release}})
                result = {'items': public, 'warnings': found.get('warnings', [])}
                if len(self.searches) >= 100:
                    self.searches.pop(next(iter(self.searches)))
                self.searches[key] = (self.clock() + 120, result)
            pending.set_result(result)
            return result
        except BaseException as exc:
            pending.set_exception(exc)
            raise
        finally:
            with self.lock:
                self.pending.pop(key, None)

    def submit(self, release_id, binding, add):
        if not isinstance(release_id, str) or len(release_id) > 100:
            raise ValueError('Choose a release from the current search.')
        generation = self.settings.config()['generation']
        with self.lock:
            self._prune()
            choice = self.choices.get(release_id)
            if not choice or choice['binding'] != tuple(binding):
                raise IntegrationError('This release expired. Find releases again.', 'expired_release', 409)
            if choice['generation'] != generation:
                raise IntegrationError('Settings changed. Find releases again.', 'expired_release', 409)
            pending = self.adds.get(release_id)
            owner = pending is None
            if owner:
                pending = self.adds[release_id] = Future()
        if not owner:
            return {**pending.result(), 'duplicate': True}
        try:
            if choice['generation'] != self.settings.config()['generation']:
                raise IntegrationError('Settings changed. Find releases again.', 'expired_release', 409)
            torrent = self._client(choice['config']).resolve(choice['release'])
            with self.settings.current_generation(choice['generation']):
                result = add(torrent)
            with self.lock:
                if self.adds.get(release_id) is pending:
                    self.adds.pop(release_id)
                pending.set_result(result)
            return result
        except BaseException as exc:
            with self.lock:
                if self.adds.get(release_id) is pending:
                    self.adds.pop(release_id)
                pending.set_exception(exc)
            raise
