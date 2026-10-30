"""Exercise folder permissions through real handlers without opening sockets."""
import io
import json
import unittest
from unittest.mock import Mock, patch
import server


class FolderPermissionTests(unittest.TestCase):
    def request(self, path, payload=None, peer='192.168.1.20'):
        handler = object.__new__(server.Handler)
        handler.client_address = (peer, 1234)
        handler.path = path
        handler.authorized = Mock(return_value=True)
        handler.json_response = Mock()
        body = json.dumps(payload).encode() if payload is not None else b''
        handler.headers = {'Content-Length': str(len(body)), 'Host': '127.0.0.1', 'X-Forwarded-For': '127.0.0.1'}
        handler.rfile = io.BytesIO(body)
        with patch.object(server, 'STOPPING', False):
            (handler.do_POST if payload is not None else handler.do_GET)()
        return handler.json_response.call_args.args

    def test_remote_cannot_browse_edit_or_move_even_with_local_headers(self):
        with patch.object(server, 'save_options') as save, patch.object(server, 'browse_folders') as browse, patch.object(server, 'relocate_torrent') as move:
            for path, payload in [('/api/folders', None),
                                  ('/api/options', {'tvFolder': ''}),
                                  ('/api/options', {'moviesFolder': 'C:\\Media', 'maxDownloads': 5}),
                                  ('/api/options', {'downloadFolder': 'C:\\Downloads'}),
                                  ('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': 'moviesFolder'}),
                                  ('/api/downloads/move', {'torrentId': 'ab' * 20, 'folder': 'custom', 'destination': 'C:\\Media'})]:
                with self.subTest(path=path, payload=payload):
                    status, data = self.request(path, payload)
                    self.assertEqual(status, 403)
                    self.assertIn('computer', data['error'])
            save.assert_not_called()
            browse.assert_not_called()
            move.assert_not_called()

    def test_remote_cannot_change_or_test_integrations_with_forwarded_headers(self):
        integrations = Mock()
        integrations.snapshot.return_value = {'prowlarrConfigured': True, 'tmdbConfigured': True}
        with patch.object(server, 'INTEGRATIONS', integrations):
            status, snapshot = self.request('/api/integrations')
            self.assertEqual(status, 200)
            integrations.snapshot.assert_called_once_with(local=False)
            self.assertNotIn('prowlarrUrl', snapshot)
            for path, payload in (('/api/integrations', {'prowlarrUrl': 'http://localhost'}),
                                  ('/api/integrations/test', {'provider': 'tmdb'})):
                status, _ = self.request(path, payload)
                self.assertEqual(status, 403)
            integrations.save.assert_not_called()

    def test_remote_can_save_other_preferences(self):
        values = {'maxDownloads': 5, 'seedRatio': 1.5}
        with patch.object(server, 'save_options', return_value=values) as save:
            self.assertEqual(self.request('/api/options', values), (200, values))
            save.assert_called_once_with(values)

    def test_loopback_can_edit_folders(self):
        values = {'moviesFolder': 'C:\\Media'}
        with patch.object(server, 'save_options', return_value=values) as save:
            self.assertEqual(self.request('/api/options', values, '127.0.0.1'), (200, values))
            save.assert_called_once_with(values)

    def test_status_exposes_permission_and_disables_remote_moves(self):
        with patch.object(server, 'ENGINE', Mock(ready=True, error='')):
            for peer, allowed in [('127.0.0.1', True), ('::1', True), ('::ffff:127.0.0.1', True), ('192.168.1.20', False), ('::ffff:192.168.1.20', False)]:
                with self.subTest(peer=peer):
                    status, data = self.request('/api/status', peer=peer)
                    self.assertEqual(status, 200)
                    self.assertEqual(data['canManageFolders'], allowed)
                    self.assertEqual(data['torrentMoveEnabled'], allowed)
