"""Read local Jellyfin/Plex library destinations without modifying server data."""
import os
from pathlib import Path
import sqlite3
import xml.etree.ElementTree as ET


def registry_value(hive, key, name):
    if os.name != 'nt':
        return None
    import winreg
    try:
        with winreg.OpenKey(getattr(winreg, hive), key) as handle:
            return os.path.expandvars(winreg.QueryValueEx(handle, name)[0])
    except OSError:
        return None


def data_directories():
    roots = {'Jellyfin': [], 'Plex': []}
    def add(source, value, suffix=''):
        if value:
            path = Path(value) / suffix
            if path not in roots[source]:
                roots[source].append(path)
    add('Jellyfin', os.environ.get('JELLYFIN_DATA_DIR'))
    for key in (r'SOFTWARE\WOW6432Node\Jellyfin\Server', r'SOFTWARE\Jellyfin\Server'):
        add('Jellyfin', registry_value('HKEY_LOCAL_MACHINE', key, 'DataFolder'))
    add('Jellyfin', os.environ.get('PROGRAMDATA'), 'Jellyfin/Server')
    add('Jellyfin', os.environ.get('LOCALAPPDATA'), 'Jellyfin')
    add('Jellyfin', os.environ.get('APPDATA'), 'jellyfin')
    add('Plex', registry_value('HKEY_CURRENT_USER', r'Software\Plex, Inc.\Plex Media Server', 'LocalAppDataPath'), 'Plex Media Server')
    add('Plex', os.environ.get('LOCALAPPDATA'), 'Plex Media Server')
    if os.name != 'nt':
        add('Jellyfin', os.environ.get('XDG_DATA_HOME', str(Path.home() / '.local/share')), 'jellyfin')
        add('Jellyfin', '/var/lib/jellyfin')
        add('Plex', Path.home(), 'Library/Application Support/Plex Media Server')
        add('Plex', '/var/lib/plexmediaserver/Library/Application Support/Plex Media Server')
    return roots


def discover_libraries():
    result = {'items': [], 'servers': [], 'warnings': []}
    seen = set()
    def append(source, name, kind, value):
        path = Path(value)
        if not path.is_absolute() or not path.is_dir():
            result['warnings'].append(f'{source}: a library folder is missing or inaccessible: {value}')
            return
        path = str(path.resolve())
        identity = (source, kind, os.path.normcase(path))
        if identity not in seen:
            seen.add(identity)
            result['items'].append({'source': source, 'name': name, 'kind': kind, 'path': path})
    for source, roots in data_directories().items():
        for root in roots:
            try:
                if source == 'Jellyfin':
                    library_root = root / 'root/default'
                    if not library_root.is_dir():
                        continue
                    if source not in result['servers']:
                        result['servers'].append(source)
                    for options in sorted(library_root.glob('*/options.xml')):
                        try:
                            if options.stat().st_size > 1024 * 1024:
                                raise ValueError('oversized library options')
                            library = ET.fromstring(options.read_bytes())
                            collection = library.findtext('CollectionType')
                            for marker in ('movies', 'tvshows'):
                                if (options.parent / (marker + '.collection')).is_file():
                                    collection = marker
                                    break
                            kind = {'movies': 'moviesFolder', 'tvshows': 'tvFolder'}.get(collection)
                            if kind:
                                for info in library.findall('./PathInfos/MediaPathInfo/Path'):
                                    if info.text:
                                        append(source, options.parent.name, kind, info.text)
                        except (OSError, ET.ParseError, ValueError):
                            result['warnings'].append('Jellyfin: could not read a library configuration.')
                else:
                    database = root / 'Plug-in Support/Databases/com.plexapp.plugins.library.db'
                    if not database.is_file():
                        continue
                    if source not in result['servers']:
                        result['servers'].append(source)
                    connection = sqlite3.connect(database.resolve().as_uri() + '?mode=ro', uri=True, timeout=1)
                    try:
                        rows = connection.execute('SELECT s.name, s.section_type, l.root_path FROM library_sections s JOIN section_locations l ON l.library_section_id = s.id WHERE s.section_type IN (1,2)').fetchall()
                    finally:
                        connection.close()
                    for name, section_type, path in rows:
                        if path:
                            append(source, name, 'moviesFolder' if section_type == 1 else 'tvFolder', path)
            except (OSError, sqlite3.Error, ValueError):
                result['warnings'].append(f'{source}: could not read local library settings; check permissions or try again.')
    result['warnings'] = list(dict.fromkeys(result['warnings']))
    return result
