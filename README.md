# Couch Cue

A mobile-friendly React app that searches movies and TV shows and sends selected
titles to a Python server on your computer. No API keys or Python packages needed.

Movie searches and details use the [YTS API documented at yts.gg/api](https://yts.gg/api).
That page currently specifies `https://movies-api.accel.li/api/v2/` as its base,
with `list_movies.json` for searches and `movie_details.json` for individual movies.
It marks `https://yts.gg/api/v2/` as the old base. TV shows and seasons use TVmaze.

## Start on your computer

### Windows system tray app

Run `powershell -NoProfile -ExecutionPolicy Bypass -File .\Build-Tray.ps1` once,
then double-click **Couch Cue.exe** in this folder. It starts the server hidden
and lives in the Windows system tray (the icons by the clock, sometimes under
the up arrow). Click its film/play icon to open a small box with a QR code and your
connect code. Scan the QR with your phone camera to open the app, then enter the
code in **Connect computer**. Your phone and PC must be on the same Wi-Fi/home
network. QR generation happens locally. The code is selectable for copying.
Closing the box keeps Couch Cue running.
Right-click the tray icon and choose **Quit Couch Cue** to stop it.

Opening the executable again shows the same box without starting another server.
Stop any terminal-launched Couch Cue server before starting the tray app. Keep the
executable in this folder with the Python files, `dist`, `.env`, and `data`.
It uses the same saved settings and code. Python 3.10+ is still required; Node.js
is needed to build, but not to run the tray app. Re-run the build script after
updating the app, with the tray app closed. This launcher does not automatically
start with Windows; you can add a shortcut to it to your Windows Startup folder
if desired. The terminal launchers below remain available for development.

Requires Node.js 20+ and Python 3.10+.

For a fresh checkout, clone the repository into the `CouchCue` folder:

```powershell
git clone https://github.com/GMarsh0218/CouchCue.git CouchCue
cd CouchCue
```

If you already renamed `Movie search app` to `CouchCue`, open a terminal in the
renamed folder. The launchers resolve paths from their own location, so no code
or `.env` changes are needed for the folder rename.

From the `CouchCue` folder, run:

```powershell
npm install
npm run build
npm start
```

On Windows you can also double-click `Start.cmd` to install, build, and start.
Or run `.\Start.cmd` from PowerShell. It installs dependencies on first use,
rebuilds the app each time, and keeps the server running until you press Ctrl+C.
Server options are supported, for example `.\Start.cmd --pairing-code MyCode123`.
The npm launcher prefers the bundled CPython runtime when available on this
computer, since its MSYS Python lacks working HTTPS trust roots. On other
computers it uses `python` (Windows) or `python3`. Override with `COUCH_PYTHON`
if needed. You can also run `python server.py` with a working Python installation.
Certificate verification stays enabled.

### Save settings in `.env`

A local `.env` file is included for this checkout. For a fresh clone, copy the
template with `Copy-Item .env.example .env`. Edit `.env` in the project folder:

```dotenv
TORRENT_API_TOKEN='your-generated-api-token'
TORRENT_API_URL=http://127.0.0.1:8190
PAIRING_CODE=MyCode123
PORT=8000
YTS_API_BASE=https://movies-api.accel.li/api/v2/
```

The server automatically loads this file with `npm start`, `Start.cmd`,
`Start-Deluge.ps1`, or `python server.py`, regardless of the terminal's directory.
No additional packages are needed. Restart after editing. Existing terminal
environment variables take precedence over `.env`; `--pairing-code` takes
precedence over `PAIRING_CODE`. Leave `PAIRING_CODE` blank to reuse the saved code
or generate one on first start. `.env` is ignored by Git; `.env.example` contains only empty/example
settings. Keep credentials in server settings, without a `VITE_` prefix.

Values are literal: dollar signs and backslashes are preserved, with no variable
interpolation or escape processing. Wrap values in single or double quotes to
preserve spaces and `#` characters; use the other quote style if the password
contains a quote. Unquoted inline comments start with whitespace followed by `#`.

Keep that terminal running. It prints your local-network URL (for example,
`http://192.168.1.25:8000`) and a pairing code. Open that URL in your phone's
browser while on the same Wi-Fi. Tap **Connect computer** and enter the code.
New installations generate a six-digit numeric code (including possible leading
zeros). To set or replace it when starting the server, use:

```powershell
npm start -- --pairing-code MyCode123
# Or: python server.py --pairing-code MyCode123
```

Custom codes are case-sensitive and accept any length of one or more letters
(`A-Z`, `a-z`) and digits (`0-9`), without spaces or punctuation. The code is saved
and reused on future starts; existing saved codes remain valid until replaced.

If Windows Firewall prompts, allow Python on **private networks**. If your phone
cannot connect, check that you're using your Wi-Fi adapter's IPv4 address from
`ipconfig`, not localhost or a VPN/virtual adapter, and that your router isn't
isolating guest devices. The computer must stay awake while you use the app.

Search by title, switch between Movies and TV shows, open a result, and tap
**Save to inbox** to save its details, or **Send to Deluge** to add a torrent.
For TV shows, use **Choose a season** to send an individual season, or leave
**All seasons** selected. The sent-picks inbox labels individual seasons.
The **Sent picks** inbox shows your last 50 received selections.

## Handle the selection in Python

Edit `on_selection.py`. The `on_selection(selection)` function receives:

```python
{
    'id': '123',
    'kind': 'movie',  # or 'tv'
    'source': 'yts',  # or 'tvmaze'
    'title': 'A title',
    'year': 2024,
    'imdbId': 'tt1234567',
    'poster': 'https://...',
    'summary': '...',
    'genres': ['Drama'],
    'runtime': 120,
    'rating': 7.5,
    'receiptId': 'unique-request-id',
    'receivedAt': 'UTC ISO timestamp',
    # language and other available catalog metadata
}
```

The default handler prints the title. Restart the server after editing Python.
For movies, Python also constructs magnet links using the hash, URL-encoded
movie name, and repeated tracker parameters documented by YTS. The payload's
`torrents` list includes each valid variant's `quality`, `type`, `size`, `sizeBytes`,
`seeds`, `peers`, `hash`, and `magnetUri`. The top-level `magnetUri` is the first
valid variant in YTS's response order (not a quality preference), or null if none
is available. The default handler prints every variant's link; `magnets.py`
contains the reusable builder and documented tracker list. These values are also
saved in the inbox. TVmaze supplies metadata only, so TV/season selections do not
include magnet links. Creating these links does not open a torrent client.
The separate **Send to Deluge** action below adds a chosen movie version or a
TV magnet supplied in the dialog.
For an individual TV season, the payload also includes `season`, an object with
`id` (TVmaze season ID as a string), `number`, `name`, `episodeCount`,
`premiereDate`, and `endDate`. Catalog fields may be null. Whole-series and movie
selections omit `season`. Python verifies that the season belongs to the show.
The durable inbox is `data/inbox.sqlite3`; a retried request ID does not repeat
the hook. A hook failure leaves the selection saved and is shown in the UI and
terminal. Processing outcomes and warnings are stored with each receipt, returned
on retries, and included in the inbox. Existing receipts retain an `unknown`
outcome because their earlier hook results were not recorded. New receipts stay
`pending` until the hook reports success or failure.
Hook delivery isn't a durable worker queue: a process crash after saving
but before calling the hook can leave a saved title unprocessed. Add your own
worker if you need reliable background processing.

The app hands off metadata. Playback or other desktop actions can be implemented
in your handler. It does not start a media player or download anything by default.

## Send to Deluge

### TorrentAPI

Couch Cue supports your daemon-side **TorrentAPI** plugin directly. Install and
enable the plugin on the Deluge daemon using its included installation guide.
Copy the generated `api_token` from the daemon's `torrentapi.conf` into Couch
Cue's `.env` (the token stays on the Python server):

```dotenv
TORRENT_API_TOKEN='your-generated-api-token'
TORRENT_API_URL=http://127.0.0.1:8190
```

Use the API base address without `/v1`; reverse-proxy base paths are supported.
For a remote daemon, use HTTPS or a private tunnel as described in the plugin's
guide. Set Deluge's default download and completion folders within the plugin's
`allowed_paths`, if configured.

Restart with `Start.cmd`, `npm start`, or `.\Start-Deluge.ps1`. A configured token
enables **Send to Deluge**. Couch Cue connects directly to the TorrentAPI plugin.

Couch Cue checks `GET /v1/torrents/{hash}` before adding via
`POST /v1/torrents` with only the verified magnet, preserving Deluge's defaults.
If an add returns 409, it checks that exact torrent again before reporting
**Already in Deluge**. Authentication, path restrictions, connection failures,
and unexpected responses show actionable errors. Credentials and raw daemon
errors are never returned to the phone. A configured token indicates saved
settings; actual connectivity is checked when sending.

Open **Torrents** in the desktop or mobile navigation to see the current Deluge
queue, including torrents added outside Couch Cue. The page shows progress,
download and upload speeds, time remaining, and seed/peer counts. It refreshes
every 10 seconds while open and also has a manual refresh button. Filters show
actively transferring torrents (nonzero download or upload speed), downloading,
seeding, paused, queued, or error states. All torrents are shown by default.
The server retrieves every page from `GET /v1/torrents`; the API token stays on
the computer. Connection errors mark displayed values as potentially out of date.

For a different API base address, run:

```powershell
.\Start-Deluge.ps1 -ApiUrl 'http://127.0.0.1:8190'
```

The launcher builds the app and loads your saved `.env` settings. Keep its
terminal open; press Ctrl+C to stop. It restores any API URL override on exit.

Refresh the app after restarting. Open a movie, choose a version (quality, type,
size, and seed count), and tap **Send to Deluge**. It adds that version using
Deluge's configured download folder and other defaults. The separate **Save to
inbox** action saves metadata for later.

For TV, open a show, choose a season if desired, and paste a magnet link.
TVmaze supplies show details only; TV torrent lookup is not configured.
Deluge adds the full torrent linked by the magnet. Changing seasons clears
that link and the send status. Hexadecimal and base32 v1 hashes are supported.
Success is shown only after Deluge confirms the torrent exists or was added.
An existing torrent is reported as **Already in Deluge**. Failures show a retryable
error; a timeout can happen after Deluge accepts a torrent, so retries check its
status before adding it again. Movie hashes are verified against the movie
catalog. Manual TV magnets are validated and their hashes normalized; any selected season is verified against TVmaze. Cached catalog responses expire after five minutes.

## Does lbenie/yify-api still work?

**Live-tested October 24, 2026:** npm package `yify-api@1.1.3` imported successfully,
and `new YifyService().getMovies({query_term: 'Interstellar', limit: 1})` returned
`status: ok` and a movie. Its default `https://yts.lt/api/v2/` address worked in
this test, but the response advertises migration to
`https://movies-api.accel.li/api/v2/`. `yts.mx` failed DNS resolution here.

The wrapper only has movie methods (`getMovies`, `getMovie`, `getSuggestions`),
and its old Axios dependency has high-severity npm advisories. It is **not a
dependency of the app**. Python calls the advertised movie endpoint directly;
TV search uses TVmaze. Upstream availability and metadata completeness can change.

To repeat the original-library probe, install its dependencies separately:

```powershell
npm install --prefix tools/yify-check
npm run check:yify
```

This optional probe installs the old library and its vulnerable dependencies only
inside `tools/yify-check/node_modules`. It is not required to run the app.

Sources: [library source and README](https://github.com/lbenie/yify-api),
[TVmaze API](https://www.tvmaze.com/api). TVmaze data is attributed in the app
under [CC BY-SA](https://creativecommons.org/licenses/by-sa/4.0/).

## Development and tests

Run `npm start` and, in another terminal, `npm run dev`. Vite serves React
on port 5173 and proxies `/api` to Python on 8000. Use the Python URL on your phone
for the built app; rebuild with `npm run build` after frontend edits.

```powershell
npm test
npm run build
```

`PORT` changes the Python port (default 8000). `YTS_API_BASE` overrides the movie
API base. These are computer-side environment variables. If you change the Python
port, update the development proxy in `vite.config.js` too.

The app is intended for a trusted home network. Pairing codes are stored only in
browser session storage and `data/pairing-code.txt` on the computer. To rotate the
code, restart with `--pairing-code`, or stop Python, delete that file, and restart
to generate a new six-digit code. Re-pair your browsers. HTTP on
home Wi-Fi is unencrypted; use an HTTPS VPN/tunnel with appropriate access control
if you later need remote access. Do not forward port 8000 publicly. Poster images
and optional Google Fonts load from external servers; system font and missing
poster fallbacks are included.


## Download folders and moving torrents

Open **Options** to choose a **TV Show folder** and **Movies folder**. **Browse PC**
lists drives and folders on the computer running Couch Cue, even on your phone.
You can also enter an existing absolute PC path, including a network share.
Click **Save options**. Both paths are stored in `data/inbox.sqlite3` on the server,
shared by paired devices, and survive browser resets and server restarts.

On **Torrents**, choose **Move download**, then Movies, TV Show, or **Another folder**.
Completed downloads move through Deluge so it can continue tracking and seeding
those files. For unfinished downloads, **Move when finished** saves a completion
folder in Deluge. Moves are asynchronous; watch the folder and moving status as
the list refreshes. The destination must exist, be writable by Deluge, and be
within TorrentAPI's `allowed_paths` when configured. These settings do not change
where new torrents initially download.

The folder browser and destination checks use the Couch Cue server's filesystem.
They cannot browse or validate folders on a separate Deluge computer. Moves are
enabled by default for loopback TorrentAPI addresses (`localhost`, `127.0.0.1`,
or `::1`). For a remote daemon, listing and adding torrents still work, but moves
are disabled unless you explicitly set this server setting and restart:

```dotenv
TORRENT_API_SHARED_FILESYSTEM=true
```

Set this only after mounting the same shared data at the **same absolute paths**
for both Couch Cue and Deluge. For example, `C:\Media` on Windows and `/media` on
Linux are different paths even if they share storage; Couch Cue does not translate
paths. The Deluge account must have write access and TorrentAPI must allow the
destination. This setting attests to your shared mount configuration; local
folder validation does not prove the remote daemon can access it. Loopback
proxies and containers also need matching mounts; set the flag to `false` if
they use a different filesystem namespace. Leaving it blank restores the default
based on the API address. The flag affects relocation and completion folders,
and leaves torrent listing, adding, and Deluge's initial download defaults intact.
