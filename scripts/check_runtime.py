"""Validate the pinned native dependency without starting network activity."""
import importlib.metadata
import sys


def check_runtime(smoke=False):
    import libtorrent as lt
    fast_version = str(getattr(lt, '__version__', '')).split('.')
    if fast_version[:3] != ['2', '1', '1']:
        version = importlib.metadata.version('libtorrent')
        if version != '2.1.1':
            raise RuntimeError(f'Expected libtorrent==2.1.1; found {version}.')
    if smoke:
        session = lt.session({
            'listen_interfaces': '', 'outgoing_interfaces': '',
            'enable_dht': False, 'enable_lsd': False,
            'enable_upnp': False, 'enable_natpmp': False,
        })
        session.pause()
        del session


if __name__ == '__main__':
    try:
        check_runtime('--smoke' in sys.argv)
    except Exception as error:
        print(f'Couch Cue runtime unavailable: {error}', file=sys.stderr)
        sys.exit(1)
