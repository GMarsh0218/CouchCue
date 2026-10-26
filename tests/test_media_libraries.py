import sqlite3
from contextlib import closing
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch
from xml.sax.saxutils import escape
import media_libraries as media


class LibraryDiscoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.roots = {'Jellyfin': [self.root / 'jf'], 'Plex': [self.root / 'plex']}
        stub = patch.object(media, 'data_directories', return_value=self.roots)
        stub.start()
        self.addCleanup(stub.stop)

    def jellyfin(self, name, collection, paths):
        folder = self.roots['Jellyfin'][0] / 'root/default' / name
        folder.mkdir(parents=True)
        (folder / (collection + '.collection')).touch()
        (folder / 'options.xml').write_text('<LibraryOptions><PathInfos>' + ''.join('<MediaPathInfo><Path>' + escape(str(p)) + '</Path></MediaPathInfo>' for p in paths) + '</PathInfos></LibraryOptions>', encoding='utf-8')

    def test_jellyfin_markers_multiple_paths_and_missing_folder(self):
        movie = self.root / 'Movies & Films'
        tv = self.root / 'Shows'
        movie.mkdir(); tv.mkdir()
        self.jellyfin('Cinema', 'movies', [movie, movie, self.root / 'missing'])
        self.jellyfin('Series', 'tvshows', [tv])
        self.jellyfin('Music', 'music', [tv])
        result = media.discover_libraries()
        self.assertEqual([(i['kind'], i['path']) for i in result['items']], [('moviesFolder', str(movie.resolve())), ('tvFolder', str(tv.resolve()))])
        self.assertEqual(result['servers'], ['Jellyfin'])
        self.assertEqual(len(result['warnings']), 1)

    def test_plex_read_only_and_ignores_music(self):
        database = self.roots['Plex'][0] / 'Plug-in Support/Databases/com.plexapp.plugins.library.db'
        database.parent.mkdir(parents=True)
        with closing(sqlite3.connect(database)) as db:
            db.executescript('CREATE TABLE library_sections (id INTEGER, name TEXT, section_type INTEGER); CREATE TABLE section_locations (library_section_id INTEGER, root_path TEXT);')
            for number in (1, 2, 8):
                db.execute('INSERT INTO library_sections VALUES (?,?,?)', (number, 'Library', number))
                db.execute('INSERT INTO section_locations VALUES (?,?)', (number, str(self.root)))
            db.commit()
        before = database.read_bytes()
        result = media.discover_libraries()
        self.assertEqual([i['kind'] for i in result['items']], ['moviesFolder', 'tvFolder'])
        self.assertEqual(before, database.read_bytes())

    def test_bad_config_does_not_hide_other_libraries(self):
        self.jellyfin('Bad', 'movies', [])
        (self.roots['Jellyfin'][0] / 'root/default/Bad/options.xml').write_text('<invalid')
        self.jellyfin('Good', 'tvshows', [self.root])
        result = media.discover_libraries()
        self.assertEqual(len(result['items']), 1)
        self.assertEqual(len(result['warnings']), 1)

    def test_empty_detection_does_not_create_data(self):
        self.assertEqual(media.discover_libraries(), {'items': [], 'servers': [], 'warnings': []})
        self.assertEqual(list(self.root.iterdir()), [])

class LibraryEndpointTests(unittest.TestCase):
    def test_discovery_requires_pairing_and_local_access(self):
        import server
        from unittest.mock import Mock
        handler = object.__new__(server.Handler)
        handler.path = '/api/media-libraries'
        handler.json_response = Mock()
        handler.authorized = Mock(return_value=False)
        handler.require_local_folders = Mock(return_value=True)
        result = {'items': [], 'servers': [], 'warnings': []}
        with patch.object(server, 'discover_libraries', return_value=result) as discover:
            handler.do_GET()
            discover.assert_not_called()
            handler.authorized.return_value = True
            handler.require_local_folders.return_value = False
            handler.do_GET()
            discover.assert_not_called()
            handler.require_local_folders.return_value = True
            handler.do_GET()
            discover.assert_called_once_with()
            handler.json_response.assert_called_once_with(200, result)
