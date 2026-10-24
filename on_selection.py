"""Customize this hook to handle selections on your computer.

Called once after a new selection has been saved to SQLite. The title has been
resolved by the server; the request contains metadata, not code or a shell command.
Keep this hook quick; enqueue slow work in your own worker if needed.
"""


def on_selection(selection):
    season = selection.get('season')
    season_text = f" | Season {season['number']} (TVmaze ID: {season['id']})" if season else ''
    print(f"\nReceived {selection['kind']}: {selection['title']} ({selection.get('year', '')})"
          f"{season_text} | IMDb: {selection.get('imdbId') or 'n/a'} | Receipt: {selection['receiptId']}", flush=True)
    for torrent in selection.get('torrents', []):
        label = ' / '.join(str(torrent[key]) for key in ('quality', 'type', 'size') if torrent.get(key))
        print(f"Magnet ({label or 'movie'}): {torrent['magnetUri']}", flush=True)
