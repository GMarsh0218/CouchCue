import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from env_config import load_env


class EnvConfigTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / '.env'
        env = patch.dict(os.environ, {}, clear=True)
        env.start()
        self.addCleanup(env.stop)

    def test_missing_file_is_optional(self):
        load_env(self.path)
        self.assertEqual(dict(os.environ), {})

    def test_loads_bom_quotes_comments_and_literal_passwords(self):
        self.path.write_text(
            '\ufeff# settings\nexport TORRENT_API_TOKEN = \'p$a#ss\\word "ok"\' # comment\n'
            'PAIRING_CODE="Ab0123"\nPORT=8123 # local port\nOPTIONAL_SETTING=\n'
            'TORRENT_API_URL=http://localhost:8190\n', encoding='utf-8')
        load_env(self.path)
        self.assertEqual(os.environ['TORRENT_API_TOKEN'], 'p$a#ss\\word "ok"')
        self.assertEqual(os.environ['PAIRING_CODE'], 'Ab0123')
        self.assertEqual(os.environ['PORT'], '8123')
        self.assertEqual(os.environ['OPTIONAL_SETTING'], '')
        self.assertEqual(os.environ['TORRENT_API_URL'], 'http://localhost:8190')

    def test_existing_environment_wins_including_explicit_empty_value(self):
        self.path.write_text('TORRENT_API_TOKEN=saved\nPAIRING_CODE=Saved123\n')
        os.environ.update(TORRENT_API_TOKEN='session', PAIRING_CODE='')
        load_env(self.path)
        self.assertEqual(os.environ['TORRENT_API_TOKEN'], 'session')
        self.assertEqual(os.environ['PAIRING_CODE'], '')

    def test_invalid_file_reports_line_without_exposing_password_or_partial_load(self):
        for invalid in ('secret-password', 'PASSWORD="secret-password', 'PASSWORD="secret-password" junk'):
            with self.subTest(invalid=invalid):
                self.path.write_text('PORT=8123\n' + invalid)
                with self.assertRaises(ValueError) as error:
                    load_env(self.path)
                self.assertIn('.env line 2:', str(error.exception))
                self.assertNotIn('secret-password', str(error.exception))
                self.assertNotIn('PORT', os.environ)
