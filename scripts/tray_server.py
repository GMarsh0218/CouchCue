"""Tray-only startup information. QR generation is entirely local."""
import os
from pathlib import Path
import socket
import sys
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from vendor.qrcodegen import QrCode
import server
from check_runtime import check_runtime


def phone_link(port):
    host = os.environ.get('COUCH_PHONE_HOST')
    if not host:
        # Route selection only: UDP connect does not send a packet.
        try:
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as route:
                route.connect(('192.0.2.1', 80))
                host = route.getsockname()[0]
        except OSError:
            host = next((r[4][0] for r in socket.getaddrinfo(
                socket.gethostname(), None, socket.AF_INET)
                if not r[4][0].startswith('127.')), None)
    if not host or host.startswith('127.'):
        raise ValueError('Connect the computer to Wi-Fi or Ethernet, then restart Couch Cue.')
    return f'http://{host}:{port}/'


def announce_phone(port):
    print(f'Desktop link: http://127.0.0.1:{port}', flush=True)
    try:
        url = phone_link(port)
        qr = QrCode.encode_text(url, QrCode.Ecc.MEDIUM)
        bits = ''.join('1' if qr.get_module(x, y) else '0'
                       for y in range(qr.get_size()) for x in range(qr.get_size()))
        print(f'Phone link: {url}', flush=True)
        print(f'Phone QR: {bits}', flush=True)
    except (OSError, ValueError) as error:
        print(f'Phone unavailable: {error}', flush=True)


def watch_shutdown(stream, stop_event):
    """The native launcher owns this pipe; losing the parent also stops Python."""
    try:
        for line in stream:
            if line.strip() == 'shutdown':
                break
        # EOF is also a shutdown request.
    finally:
        stop_event.set()


if __name__ == '__main__':
    try:
        check_runtime()
    except Exception as error:
        print(f'Download runtime unavailable: {error}. Run node scripts/setup-python.cjs. Catalog and inbox remain available.', file=sys.stderr, flush=True)
    stop_event = threading.Event()
    threading.Thread(target=watch_shutdown, args=(sys.stdin, stop_event), daemon=True).start()
    server.main(on_ready=announce_phone, stop_event=stop_event)
