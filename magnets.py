"""Assemble YTS magnet URIs locally; generating a URI performs no network I/O."""
import base64
import re
from urllib.parse import parse_qs, urlencode, urlparse

# Recommended trackers in the List Movies section at https://yts.gg/api.
YTS_TRACKERS = (
    'udp://tracker.opentrackr.org:1337/announce',
    'udp://tracker.torrent.eu.org:451/announce',
    'udp://tracker.dler.org:6969/announce',
    'udp://open.stealth.si:80/announce',
    'udp://open.demonii.com:1337/announce',
    'https://tracker.moeblog.cn:443/announce',
    'udp://open.dstud.io:6969/announce',
    'udp://tracker.srv00.com:6969/announce',
    'https://tracker.zhuqiy.com:443/announce',
    'https://tracker.pmman.tech:443/announce',
)


def build_magnet(torrent_hash, display_name, trackers=YTS_TRACKERS):
    """YTS format: xt=urn:btih:HASH, URL-encoded dn, repeated tr parameters."""
    if not isinstance(torrent_hash, str) or not re.fullmatch(r'[0-9a-fA-F]{40}', torrent_hash):
        raise ValueError('Expected a 40-character hexadecimal torrent hash')
    params = [('dn', display_name), *(('tr', tracker) for tracker in trackers)]
    return f'magnet:?xt=urn:btih:{torrent_hash.upper()}&{urlencode(params)}'


def movie_torrents(movie):
    """Keep YTS variant order and skip entries with missing or malformed hashes."""
    name = movie.get('title_long') or f"{movie['title']} ({movie.get('year', '')})"
    result = []
    for torrent in movie.get('torrents') or []:
        try:
            magnet = build_magnet(torrent.get('hash'), name)
        except ValueError:
            continue
        result.append({'hash': torrent['hash'].upper(), 'quality': torrent.get('quality'),
                       'type': torrent.get('type'), 'size': torrent.get('size'),
                       'sizeBytes': torrent.get('size_bytes'), 'seeds': torrent.get('seeds'),
                       'peers': torrent.get('peers'), 'magnetUri': magnet})
    return result


def tv_magnet(uri, display_name):
    """Validate a supplied TV magnet and normalize its v1 info hash for Deluge.

    Keep tracker parameters, but use catalog metadata for the display name.
    Deluge's duplicate/status endpoint requires a 40-character hexadecimal hash.
    """
    if not isinstance(uri, str) or len(uri) > 3500 or any(ord(c) < 32 for c in uri):
        raise ValueError('Paste a valid TV magnet link (up to 3500 characters).')
    parsed = urlparse(uri.strip())
    params = parse_qs(parsed.query)
    hashes = [value[9:] for value in params.get('xt', []) if value.lower().startswith('urn:btih:')]
    if parsed.scheme != 'magnet' or parsed.netloc or parsed.path or parsed.fragment or len(hashes) != 1:
        raise ValueError('Paste a magnet link containing one BitTorrent v1 info hash.')
    torrent_hash = hashes[0]
    if re.fullmatch(r'[A-Za-z2-7]{32}', torrent_hash):
        torrent_hash = base64.b32decode(torrent_hash.upper()).hex()
    if not re.fullmatch(r'[0-9a-fA-F]{40}', torrent_hash):
        raise ValueError('The magnet link needs a valid BitTorrent v1 info hash.')
    trackers = params.get('tr') or YTS_TRACKERS
    return {'hash': torrent_hash.upper(), 'magnetUri': build_magnet(torrent_hash, display_name, trackers)}
