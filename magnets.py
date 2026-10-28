"""Validate magnets without altering tracker or other supplied parameters."""
import base64
import re
from urllib.parse import parse_qs, urlparse


def tv_magnet(uri, display_name):
    """Validate a manual magnet, retaining its original parameters and v1 compatibility."""
    if not isinstance(uri, str) or len(uri) > 3500 or any(ord(c) < 32 for c in uri):
        raise ValueError('Paste a valid magnet link (up to 3500 characters).')
    uri = uri.strip()
    parsed = urlparse(uri)
    params = parse_qs(parsed.query)
    if parsed.scheme.lower() != 'magnet' or parsed.netloc or parsed.path or parsed.fragment:
        raise ValueError('Paste a valid magnet link.')
    identities = {}
    for xt in params.get('xt', []):
        if xt.lower().startswith('urn:btih:'):
            value = xt[9:]
            if re.fullmatch(r'[A-Za-z2-7]{32}', value):
                value = base64.b32decode(value.upper()).hex()
            if 'v1' in identities or not re.fullmatch(r'[0-9a-fA-F]{40}', value):
                raise ValueError('The magnet link needs a valid BitTorrent info hash.')
            identities['v1'] = value.lower()
        elif xt.lower().startswith('urn:btmh:'):
            value = xt[9:]
            if 'v2' in identities or not re.fullmatch(r'1220[0-9a-fA-F]{64}', value):
                raise ValueError('The magnet link needs a valid BitTorrent info hash.')
            identities['v2'] = value[4:].lower()
    if not identities:
        raise ValueError('The magnet link needs a valid BitTorrent info hash.')
    return {'hash': (identities.get('v1') or identities['v2']).upper(), 'magnetUri': uri}
