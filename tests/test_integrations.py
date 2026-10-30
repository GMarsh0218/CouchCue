"""Integration settings persistence, redaction, and environment precedence."""
import os
import tempfile
import unittest
from unittest.mock import patch
from integration_settings import IntegrationSettings, ENV


class IntegrationSettingsTests(unittest.TestCase):
    def setUp(self):
        self.env = patch.dict(os.environ, {k: v for k, v in os.environ.items() if k not in ENV.values()}, clear=True)
        self.env.start()
        self.addCleanup(self.env.stop)
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.settings = IntegrationSettings(self.temp.name)

    def test_automatic_defaults_to_yts_and_detects_running_prowlarr(self):
        self.assertEqual(self.settings.config()['effectiveReleaseProvider'], 'yts')
        with patch('integration_settings.socket.create_connection', side_effect=OSError('not running')):
            self.settings.save({'prowlarrUrl': 'http://localhost:9696',
                                'prowlarrApiKey': {'action': 'replace', 'value': 'key'}})
            self.assertEqual(self.settings.config()['effectiveReleaseProvider'], 'yts')
        self.settings._availability.clear()
        with patch('integration_settings.socket.create_connection') as connection:
            self.assertEqual(self.settings.config()['effectiveReleaseProvider'], 'prowlarr')
            connection.assert_called_once_with(('localhost', 9696), timeout=0.5)
            self.settings.config()
            connection.assert_called_once()

    def test_explicit_provider_persists_and_bypasses_detection(self):
        for provider in ('yts', 'prowlarr'):
            self.settings.save({'releaseProvider': provider})
            with patch('integration_settings.socket.create_connection', side_effect=AssertionError('must not probe')):
                restored = IntegrationSettings(self.temp.name)
                self.assertEqual(restored.snapshot()['effectiveReleaseProvider'], provider)
        with self.assertRaises(ValueError):
            self.settings.save({'releaseProvider': 'unknown'})

    def test_keep_replace_clear_persist_and_redact(self):
        self.settings.save({'prowlarrUrl': 'http://localhost:9696/prefix/',
            'prowlarrApiKey': {'action': 'replace', 'value': 'private-key'},
            'tmdbReadAccessToken': {'action': 'replace', 'value': 'private-token'},
            'prowlarrIndexerIds': [2, 2, 3]})
        local = self.settings.snapshot(local=True)
        remote = self.settings.snapshot()
        self.assertEqual(local['prowlarrUrl'], 'http://localhost:9696/prefix')
        self.assertEqual(local['prowlarrIndexerIds'], [2, 3])
        self.assertNotIn('prowlarrUrl', remote)
        self.assertNotIn('private-key', repr(local) + repr(remote))
        self.assertNotIn('private-token', repr(local) + repr(remote))
        before = self.settings.config()['generation']
        self.settings.save({'prowlarrApiKey': {'action': 'keep'}, 'tmdbReadAccessToken': {'action': 'clear'}})
        again = IntegrationSettings(self.temp.name)
        self.assertEqual(again.config()['prowlarrApiKey'], 'private-key')
        self.assertFalse(again.snapshot()['tmdbReadAccessTokenSet'])
        self.assertNotEqual(before, again.config()['generation'])

    def test_environment_overrides_saved_and_cannot_be_edited(self):
        self.settings.save({'prowlarrApiKey': {'action': 'replace', 'value': 'saved'}})
        with patch.dict(os.environ, {'PROWLARR_API_KEY': 'env-secret'}):
            self.assertEqual(self.settings.config()['prowlarrApiKey'], 'env-secret')
            self.assertIn('prowlarrApiKey', self.settings.snapshot()['environmentControlled'])
            with self.assertRaises(ValueError):
                self.settings.save({'prowlarrApiKey': {'action': 'clear'}})
        self.assertEqual(self.settings.config()['prowlarrApiKey'], 'saved')

    def test_atomic_validation_and_url_validation(self):
        with self.assertRaises(ValueError):
            self.settings.save({'prowlarrUrl': 'http://localhost:9696', 'prowlarrIndexerIds': [1, True]})
        self.assertEqual(self.settings.config()['prowlarrUrl'], '')
        for url in ('http://user:password@localhost', 'http://localhost/?key=secret', 'http://localhost/#x', 'file:///tmp/x'):
            with self.subTest(url=url), self.assertRaises(ValueError):
                self.settings.save({'prowlarrUrl': url})

    def test_invalid_environment_url_never_echoes_embedded_secret(self):
        with patch.dict(os.environ, {'PROWLARR_URL': 'http://user:sentinel-secret@localhost:9696'}):
            snapshot = self.settings.snapshot(local=True)
        self.assertEqual(snapshot['prowlarrUrl'], '')
        self.assertNotIn('sentinel-secret', repr(snapshot))
