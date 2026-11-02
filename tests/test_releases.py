"""Release broker tests use fixtures and never contact upstream services."""
import os
import tempfile
import threading
import unittest
from concurrent.futures import Future, ThreadPoolExecutor
from unittest.mock import patch
from integration_errors import IntegrationError
from integration_settings import ENV, IntegrationSettings
from releases import ReleaseBroker


class ReleaseBrokerTests(unittest.TestCase):
    def setUp(self):
        self.env = patch.dict(os.environ, {k: v for k, v in os.environ.items() if k not in ENV.values()}, clear=True)
        self.env.start()
        self.addCleanup(self.env.stop)
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.settings = IntegrationSettings(self.temp.name)
        self.settings.save({'releaseProvider': 'prowlarr'})
        self.now = 1000
        self.calls = []
        self.release = {'title': 'Example', 'indexer': 'Indexer', 'downloadUrl': 'https://private/passkey', 'guid': 'secret-guid'}
        owner = self
        class Client:
            def __init__(self, *args, **kwargs): pass
            def search(self, item, season):
                owner.calls.append('search')
                return {'items': [owner.release], 'warnings': []}
            def resolve(self, release):
                owner.calls.append('resolve')
                return {'torrentBytes': b'fixture'}
        self.client = Client
        self.broker = ReleaseBroker(self.settings, Client, clock=lambda: self.now)
        self.binding = ('tmdb', 'movie', '42', '', '')

    def choice(self):
        return self.broker.search({'title': 'Example'}, None, self.binding)['items'][0]['releaseId']

    def test_opaque_scoped_expiring_and_cached(self):
        result = self.broker.search({'title': 'Example'}, None, self.binding)
        self.assertNotIn('passkey', repr(result))
        self.assertNotIn('secret-guid', repr(result))
        rid = result['items'][0]['releaseId']
        self.assertEqual(self.choice(), rid)
        self.assertEqual(self.calls, ['search'])
        for invalid_id, binding in ((rid + 'x', self.binding), (rid, ('tmdb', 'movie', '43', '', ''))):
            with self.assertRaises(IntegrationError):
                self.broker.submit(invalid_id, binding, lambda _: self.fail('must not add'))
        self.now += 601
        with self.assertRaises(IntegrationError):
            self.broker.submit(rid, self.binding, lambda _: self.fail('expired'))

    def test_settings_changes_invalidate_choice_before_and_during_resolution(self):
        rid = self.choice()
        self.settings.save({'prowlarrUrl': 'http://localhost:9696'})
        with self.assertRaises(IntegrationError):
            self.broker.submit(rid, self.binding, lambda _: self.fail('stale add'))
        rid = self.choice()
        def resolve(_):
            self.settings.save({'prowlarrIndexerIds': [2]})
            return {'torrentBytes': b'fixture'}
        with patch.object(self.client, 'resolve', side_effect=resolve):
            with self.assertRaises(IntegrationError):
                self.broker.submit(rid, self.binding, lambda _: self.fail('stale add'))

    def test_settings_change_invalidates_previously_submitted_choice(self):
        rid = self.choice()
        self.broker.submit(rid, self.binding, lambda _: {'torrentId': 'a' * 40, 'duplicate': False})
        self.settings.save({'prowlarrIndexerIds': [1]})
        with self.assertRaises(IntegrationError):
            self.broker.submit(rid, self.binding, lambda _: self.fail('stale add'))

    def test_settings_change_during_search_rejects_results(self):
        def search(item, season):
            self.settings.save({'prowlarrIndexerIds': [3]})
            return {'items': [self.release]}
        with patch.object(self.client, 'search', side_effect=search):
            with self.assertRaises(IntegrationError):
                self.choice()
        self.assertFalse(self.broker.choices)

    def test_concurrent_submissions_resolve_and_add_once(self):
        rid = self.choice()
        entered, release, waiting = threading.Event(), threading.Event(), threading.Event()
        original_result = Future.result
        def wait_for_result(future, *args, **kwargs):
            waiting.set()
            return original_result(future, *args, **kwargs)
        def resolve(_):
            self.calls.append('resolve')
            entered.set()
            self.assertTrue(release.wait(3))
            return {'torrentBytes': b'fixture'}
        def add(torrent):
            self.calls.append('add')
            return {'torrentId': 'a' * 40, 'duplicate': False}
        with patch.object(self.client, 'resolve', side_effect=resolve), \
             patch.object(Future, 'result', wait_for_result), ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(self.broker.submit, rid, self.binding, add)
            self.assertTrue(entered.wait(3))
            second = pool.submit(self.broker.submit, rid, self.binding, add)
            self.assertTrue(waiting.wait(3))
            release.set()
            results = [first.result(timeout=3), second.result(timeout=3)]
        self.assertEqual(self.calls.count('resolve'), 1)
        self.assertEqual(self.calls.count('add'), 1)
        self.assertEqual({r['duplicate'] for r in results}, {False, True})

    def test_later_submissions_use_current_engine_state(self):
        rid = self.choice()
        present = set()
        def add(torrent):
            duplicate = 'hash' in present
            present.add('hash')
            return {'torrentId': 'a' * 40, 'duplicate': duplicate}
        self.assertFalse(self.broker.submit(rid, self.binding, add)['duplicate'])
        self.assertTrue(self.broker.submit(rid, self.binding, add)['duplicate'])
        present.remove('hash')
        self.assertFalse(self.broker.submit(rid, self.binding, add)['duplicate'])
        self.assertEqual(self.calls.count('resolve'), 3)

    def test_failed_submission_can_be_retried(self):
        rid = self.choice()
        def fail(_):
            raise RuntimeError('add failed')
        with self.assertRaisesRegex(RuntimeError, 'add failed'):
            self.broker.submit(rid, self.binding, fail)
        self.assertFalse(self.broker.submit(rid, self.binding,
                         lambda _: {'duplicate': False})['duplicate'])
