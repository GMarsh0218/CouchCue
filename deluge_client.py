"""Server-only Deluge TorrentAPI client (standard library)."""
import json
import ipaddress
import os
import threading
from urllib.error import HTTPError
from urllib.parse import urlparse
from urllib.request import build_opener, HTTPRedirectHandler, Request

SEND_LOCK = threading.Lock()


class DelugeError(Exception):
    pass


def configured():
    return bool(os.environ.get('TORRENT_API_TOKEN'))


def shared_filesystem():
    """Whether PC paths may be forwarded unchanged to the Deluge daemon."""
    opt_in = os.environ.get('TORRENT_API_SHARED_FILESYSTEM', '').strip().lower()
    if opt_in:
        return opt_in == 'true'
    try:
        host = urlparse(os.environ.get('TORRENT_API_URL', 'http://127.0.0.1:8190')).hostname
        if host == 'localhost':
            return True
        return ipaddress.ip_address(host or '').is_loopback
    except ValueError:
        return False


def require_shared_filesystem():
    if not shared_filesystem():
        raise DelugeError(
            'Folder moves require Couch Cue and Deluge to see the same absolute paths. '
            'For a remote daemon, configure matching shared mounts, set '
            'TORRENT_API_SHARED_FILESYSTEM=true, and restart Couch Cue. '
            'Listing and adding torrents remain available.')


def send_magnet(torrent):
    if not configured():
        raise DelugeError('Set TORRENT_API_TOKEN on your computer and restart Couch Cue to enable Deluge.')
    with SEND_LOCK:
        return _send_api_magnet(torrent)


class NoRedirects(HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, msg, headers, newurl):
        # Never forward the daemon's bearer token to a redirect target.
        return None


def _api_request():
    if not configured():
        raise DelugeError('Set TORRENT_API_TOKEN on your computer and restart Couch Cue to enable Deluge.')
    token = os.environ['TORRENT_API_TOKEN']
    if any(ord(char) < 33 or ord(char) > 126 for char in token):
        raise DelugeError('TORRENT_API_TOKEN must contain only visible ASCII characters without spaces.')
    url = os.environ.get('TORRENT_API_URL', 'http://127.0.0.1:8190').rstrip('/')
    try:
        parsed = urlparse(url)
        valid = (parsed.scheme in ('http', 'https') and parsed.hostname and parsed.port != 0
                 and not (parsed.username or parsed.password or parsed.query or parsed.fragment)
                 and not any(char.isspace() or ord(char) < 32 for char in url))
    except ValueError:
        valid = False
    if not valid:
        raise DelugeError('TORRENT_API_URL must be an HTTP or HTTPS API base address without credentials or query parameters.')
    opener = build_opener(NoRedirects())

    def request(method, path, body=None):
        req = Request(url + '/v1' + path,
                      data=json.dumps(body).encode() if body is not None else None,
                      method=method, headers={'Authorization': 'Bearer ' + token,
                                              'Content-Type': 'application/json', 'Accept': 'application/json'})
        try:
            with opener.open(req, timeout=12) as response:
                return response.status, json.load(response)
        except HTTPError as error:
            status = error.code
            error.close()
            if status in (404, 409):
                return status, None
            if status == 401:
                raise DelugeError('TorrentAPI login failed. Check TORRENT_API_TOKEN and restart Couch Cue.') from None
            if status == 403:
                raise DelugeError('TorrentAPI denied this request. Check the daemon download paths and allowed_paths configuration.') from None
            raise DelugeError(f'TorrentAPI rejected the request (HTTP {status}). Check its URL and daemon, then retry.') from None
        except (OSError, ValueError) as error:
            raise DelugeError('Could not reach TorrentAPI or read its response. Check TORRENT_API_URL and that the plugin is enabled, then retry.') from error

    return request


def list_torrents(limit=100, offset=0):
    request = _api_request()
    status, result = request('GET', f'/torrents?limit={limit}&offset={offset}')
    if (status != 200 or not isinstance(result, dict)
            or not isinstance(result.get('torrents'), list)
            or not isinstance(result.get('total'), int)
            or result['total'] < 0
            or any(not isinstance(t, dict) or not isinstance(t.get('torrent_id'), str)
                   for t in result['torrents'])):
        raise DelugeError('TorrentAPI returned an unexpected torrent list. Check the plugin version.')
    fields = ('torrent_id', 'name', 'state', 'progress', 'download_payload_rate',
              'upload_payload_rate', 'eta', 'total_wanted', 'total_done', 'num_peers', 'num_seeds',
              'is_finished', 'moving', 'moving_to', 'download_location', 'move_completed', 'move_completed_path')
    return {'items': [{key: t.get(key) for key in fields} for t in result['torrents']],
            'total': result['total'], 'limit': limit, 'offset': offset}


def _send_api_magnet(torrent):
    request = _api_request()
    torrent_id = torrent['hash'].lower()

    def exists():
        status, result = request('GET', '/torrents/' + torrent_id)
        if status == 404:
            return False
        if status != 200 or not isinstance(result, dict) or result.get('torrent_id') != torrent_id:
            raise DelugeError('TorrentAPI returned an unexpected torrent status. Check TORRENT_API_URL and the plugin version.')
        return True

    if exists():
        return {'torrentId': torrent_id, 'duplicate': True}
    status, result = request('POST', '/torrents', {'magnet': torrent['magnetUri']})
    # Another client may add it between our check and submission. A conflict
    # alone is not proof of a duplicate: the plugin also uses 409 for rejections.
    if status == 409 and exists():
        return {'torrentId': torrent_id, 'duplicate': True}
    if status != 201 or not isinstance(result, dict) or result.get('torrent_id') != torrent_id:
        raise DelugeError('TorrentAPI did not confirm adding the torrent. Check Deluge before retrying.')
    return {'torrentId': torrent_id, 'duplicate': False}


def relocate_torrent(torrent_id, destination):
    """Move completed data through Deluge, or set its completion destination."""
    require_shared_filesystem()
    request = _api_request()
    torrent_id = torrent_id.lower()
    endpoint = '/torrents/' + torrent_id
    with SEND_LOCK:
        status, torrent = request('GET', endpoint)
        if status == 404:
            raise DelugeError('This torrent is no longer in Deluge. Refresh the list.')
        if status != 200 or not isinstance(torrent, dict) or torrent.get('torrent_id') != torrent_id:
            raise DelugeError('TorrentAPI returned an unexpected torrent status.')
        if torrent.get('moving'):
            raise DelugeError('A move is already in progress. Wait for it to finish.')
        if not isinstance(torrent.get('is_finished'), bool):
            raise DelugeError('TorrentAPI did not report download completion. Check the plugin version.')
        if torrent['is_finished']:
            status, result = request('POST', endpoint + '/move', {'destination': destination})
            if (status not in (200, 202) or not isinstance(result, dict)
                    or result.get('torrent_id') != torrent_id
                    or result.get('status') not in ('already_there', 'move_requested')):
                raise DelugeError('Deluge could not start the move. Refresh and check folder permissions; a move may already be in progress.')
            return {'message': 'Already in this folder.' if result['status'] == 'already_there' else 'Move requested. Deluge is moving the files.'}
        status, result = request('PATCH', endpoint, {'move_completed_path': destination})
        if (status != 200 or not isinstance(result, dict) or result.get('torrent_id') != torrent_id
                or result.get('move_completed') is not True or result.get('move_completed_path') != destination):
            raise DelugeError('Deluge did not confirm the completion folder. Refresh and try again; the download may have just finished.')
        return {'message': 'Folder saved. Deluge will move the files when the download finishes.'}
