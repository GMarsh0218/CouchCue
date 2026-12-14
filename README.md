# Couch Cue

A mobile-friendly React app that searches movies and TV shows and downloads selected
releases from YTS or your Prowlarr indexers through an embedded libtorrent 2.1.1 engine
on your computer. Browse movies from YTS or TMDB and shows from TVmaze.

## Set up and start

Windows setup uses **CPython 3.12 x64**, **Node.js 22.12+**, and **Rust** (`rustup` / `cargo`, pinned via `desktop/rust-toolchain.toml`). From this folder run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\Build-Tray.ps1
```

The shared setup helper creates `.venv`, installs the pinned binary dependency
from `requirements.txt`, and verifies that a native libtorrent session starts.
On this computer it uses the bundled CPython to create that environment; the
shared Python installation is not changed. The first setup needs internet access.
Later builds and starts reuse the installed dependency.

Double-click **Couch Cue.exe**. Click its tray icon by the clock to show a locally
generated QR code and selectable connect code. Scan it on a phone on the same
home network and enter the code in **Connect computer**. Closing the box keeps the
server, downloads, and seeding running. Opening the executable again shows the
same box. Right-click the icon and choose **Quit Couch Cue** to stop the server
and save download state. Quit waits up to 30 seconds for shutdown before forcing
an unresponsive child process to exit. No HTTP shutdown endpoint is exposed.

The desktop window and system tray are built natively in Rust with [Rune](https://github.com/anomalyco/rune) (`desktop/`), with a native Windows tray icon, zero-GPU idle when hidden, and native folder picker. It shares the same Python backend and settings endpoints as the web app.
Keep `Couch Cue.exe` in this folder with `.venv`, the Python files, `dist`, and `data`.
Node and Rust are needed only for setup and builds. Quit before rebuilding. Stop any terminal server before using the tray.
The launcher does not add itself to Windows Startup.

For desktop development, run `npm run build` then `npm run tray`. `npm run build:tray` builds the web app and compiles the native Rune release binary to `Couch Cue.exe`; `Build-Tray.ps1` also sets up Python. Run `npm run test:tray` to run the Rust desktop and headless Rune UI test suite.

For a terminal launch, double-click `Start.cmd` or run `.\Start.cmd` in PowerShell.
It performs setup if needed, installs web dependencies on first use, builds the
web app, and runs until Ctrl+C. Server arguments work, for example
`.\Start.cmd --pairing-code MyCode123`.

For development or manual setup:

```powershell
node scripts/setup-python.cjs
npm ci
npm run build
npm start
```

`npm start` validates the installed dependency and gives setup instructions if it
is missing; it never installs packages. If Python works but the native dependency
cannot load, catalog browsing and the inbox stay available while download actions
show the engine error. The npm launcher and tray both select
`.venv\Scripts\python.exe` on Windows. `COUCH_PYTHON` explicitly overrides this
selection in all launchers. An override must already contain `libtorrent==2.1.1`;
setup validates it rather than modifying it. For example, install requirements
with that interpreter's `-m pip install -r requirements.txt`. On other platforms,
manual setup uses `python3` and `.venv/bin/python` (CPython 3.12 x64).

## Settings and connecting

Copy `.env.example` to `.env` for optional computer-side settings, then restart:

```dotenv
PAIRING_CODE=MyCode123
PORT=8765
# Optional overrides; leave commented to use connection Settings on the PC.
# PROWLARR_URL=http://localhost:9696
# PROWLARR_API_KEY=your-prowlarr-api-key
# TMDB_READ_ACCESS_TOKEN=your-tmdb-api-read-access-token
```

Existing process environment variables take precedence over `.env`, and
`--pairing-code` takes precedence over `PAIRING_CODE`. Blank pairing codes reuse
`data/pairing-code.txt` or generate a six-digit numeric code on first start.
Custom codes accept case-sensitive letters and digits. Values in `.env` are
literal; quote spaces or `#` characters. `.env` is ignored by Git. Old TorrentAPI
variables can be removed; they are unused. `YTS_API_BASE` optionally overrides
the YTS API URL. An integration
override, including an explicitly empty value, locks that field in Settings.

If Windows Firewall prompts, allow Python on private networks. Your computer must
stay awake. Use its Wi-Fi/Ethernet IPv4 address, not localhost or a VPN adapter,
from your phone; guest network isolation can prevent access. Pairing codes are
kept in browser session storage and on the computer. Rotate the code by restarting
with `--pairing-code` and pair browsers again. HTTP on the home network is
unencrypted. Do not forward port 8765 publicly.

## Catalog and Prowlarr connections

The default **Automatic** release source uses configured Prowlarr while its host
and port are reachable, otherwise YTS (checked at most every 10 seconds). Choose
**YTS** or **Prowlarr** explicitly in Settings to keep that source selected.
YTS provides movie browsing and downloads without API keys or TMDB setup.
When a TMDB credential is configured, movie browsing uses TMDB with either
release source. Without it, YTS supplies its own movie catalog. Shows/seasons
come from TVmaze.
Prowlarr supplies releases from your configured torrent indexers. Couch Cue's
embedded libtorrent engine performs downloads; no external download client or
Prowlarr download-client configuration is required.

Install and configure Prowlarr separately, then open **Settings → Connections**
on the server PC, either in the tray window or at `http://127.0.0.1:8765`:

1. Enter its URL (usually `http://localhost:9696`) and select **Replace** to enter
   the API key from Prowlarr's Settings → General.
2. Enter a TMDB **API Key (v3 auth)** or **API Read Access Token**, available in
   your TMDB account's API settings, using **Replace**. Choose **Save connections**
   or **Test TMDB** to store it. TMDB provides movie metadata, not releases.
3. Choose **Test Prowlarr** and **Test TMDB**. Testing saves connection settings
   first. Indexer IDs are optional; blank searches all enabled torrent indexers.

Credentials are never prefilled or returned to paired browsers. **Keep current**
preserves a stored credential, and **Clear** removes it. Phones see connection
readiness; changing connections requires the server PC. Reverse proxies must
report the configured host/protocol and URL prefix consistently. Redirects to
private network tracker hosts require an explicit host in the advanced allowlist.

Connection settings are saved in `data/integrations.sqlite3`, separately from
download options. Treat the entire `data` directory, its SQLite journals and
backups, and `.env` as private: Windows files inherit their directory permissions;
SQLite does not encrypt secrets. Queue metadata can also contain private tracker
passkeys. Never share these files.

YTS provides movies only. TV browsing and the inbox still work with YTS selected;
TV downloads require Prowlarr or a manual magnet. Existing saved YTS movies can
use YTS directly. With Prowlarr selected, saved YTS movies are matched to TMDB by
their saved IMDb ID before finding releases. Receipts remain intact.

## Downloads and folders

Open a movie to search releases automatically. For TV, select a numbered season
to start searching. Inspect the release name, indexer, size,
quality and seed count, select a release, then choose **Download**. TV release
search requires a numbered season. An explicit manual TV magnet mode remains
available and downloads every file included in that magnet. Finding releases
does not start a download or retrieve torrent files. Release choices expire;
refresh the search if asked. Duplicate hashes reuse the existing queue entry.
**Save to inbox** saves metadata without starting a download.

Open the **Settings** tab in the desktop app (or **Settings** at `http://127.0.0.1:8765`) to select the download folder, Movies folder, and TV Show folder.
**Browse** opens the native folder picker in the desktop app. Folder locations are read-only on phones and other remote devices; remote folder browsing and download moves are also blocked by the server. Speed limits, queue size, and seeding preferences can still be changed from a phone.
Paths must exist and be writable. Downloads use isolated per-torrent staging
folders under the download folder's `.couchcue-staging` directory. Completed movie
and TV downloads move automatically to the matching destination, where seeding
continues. The destination is captured when each torrent is added: changing folder
options affects new additions. With no category destination selected, completed
files remain in their torrent's staging folder under the download folder.
Do not manually move files while the engine is tracking them.

The default is **3 concurrent downloads**, with unlimited transfer rates and
seeding until **ratio 1.0**. Settings can change the concurrent download limit,
download/upload limits in KiB/s (0 means unlimited), and seeding behavior: stop
when complete, seed to a ratio, or seed indefinitely. Downloads waiting for a slot
are queued. A ratio-limited completion pauses when its upload ratio reaches the
configured value; **Resume** can explicitly continue it.

The **Torrents** page shows this app's queue, progress, speeds, ETA, peers, and
states, with filters and refresh. Use **Pause**, **Resume**, **Move download**, or
**Remove torrent (keep files)**. Removal preserves complete and partial files.
A move must finish before removal. Moving incomplete downloads schedules their
completion destination; completed downloads move their storage through the engine.

The engine lives inside the Python server. Closing the browser has no effect;
quitting the tray or terminal stops transfers. Queue metadata and resume state
are persisted under `data`, restored on the next start, and checkpointed during
operation and graceful shutdown. After a crash, the engine may recheck files or
recover a pending move before transfers continue. Keep `data` and the download
files together when backing up. There is no automatic import of another client's
queue or existing files.

## Inbox and selection hook

The inbox is a saved list showing the newest 50 unique title/season selections
from `data/inbox.sqlite3`. Saving does not start a download. Use **Remove from
saved list** to hide a title/season; downloads and files are kept. Older duplicate
receipts are hidden too, while receipt history remains stored for retry safety.
Edit `on_selection.py` to customize the Python hook, then
restart. It receives title/catalog metadata (`id`, `kind`, `source`, `title`,
`year`, `imdbId`, `poster`, `summary`, `genres`, `runtime`, `rating`) plus
`receiptId` and `receivedAt`. A selected TV season adds its verified season
metadata. Selection payloads contain no torrent variants, magnets, API keys, or
download URLs. Hooks that previously consumed YTS movie variants must be updated
to use metadata only. Merely saving does not start a download or media player.

Request IDs prevent duplicate hook delivery on retries. Hook success, failure,
and warnings are saved and shown to the phone. The hook is not a durable worker:
a crash between saving the selection and invoking it can leave it unprocessed.

## Development and tests

Run `npm start` and `npm run dev` in separate terminals. Vite runs on port 5173 and
proxies `/api` to Python on 8765. Use the Python URL for the built app on a phone.
Rebuild after frontend changes. If `PORT` changes, update the Vite proxy too.

```powershell
npm test
node --test tests/launcher.test.cjs
npm run build
npx playwright install chromium
npm run test:ui
```

Browser tests mock catalog/engine responses. Python engine tests use local fixtures
and avoid public peer transfers. To use installed Edge, set
`$env:PLAYWRIGHT_CHANNEL = 'msedge'` before the browser tests. Their isolated Vite
server uses `127.0.0.1:4175`.

Discover supports genre, release-year range, and minimum-rating filters. TMDB movie
browsing applies filters to its catalog; movie title searches, TVmaze, and the YTS
fallback filter returned pages. Explore more pages to find further matches where
available. Titles missing a selected value are excluded. Ratings vary by provider.

Movie metadata comes from [TMDB](https://www.themoviedb.org/). This product uses
the TMDB API but is not endorsed or certified by TMDB. TV metadata comes from [TVmaze](https://www.tvmaze.com/api) under
[CC BY-SA](https://creativecommons.org/licenses/by-sa/4.0/). Catalog availability
can change. TV discovery pages are based on catalog IDs, and sorting compares
loaded titles. Poster images and optional fonts load from external servers.

Releases come from YTS or your [Prowlarr](https://prowlarr.com/) instance. Source URLs and
tracker credentials stay on the server, and original torrent metadata is stored
durably for download recovery. Supported payloads are magnets and torrent files;
Usenet results are excluded. Movie search and TV sorting compare loaded results
where provider-wide sorting is unavailable.

Couch Cue uses [libtorrent](https://www.libtorrent.org/), copyright Arvid Norberg,
under its BSD license. See [third-party notices](THIRD-PARTY-NOTICES.md).

Local Jellyfin/Plex libraries can supply your destination folders: in desktop
Settings or browser Settings on the server PC, choose **Find Jellyfin / Plex
folders**, pick a TV/movie destination, then **Save settings**. Detection reads
Jellyfin library options and Plex's database in read-only mode; neither server
needs to be running or signed in. Multiple libraries remain separate choices.
Windows discovery checks standard data folders plus Jellyfin's DataFolder and
Plex's LocalAppDataPath registry overrides. Jellyfin's JELLYFIN_DATA_DIR is also
supported. Missing/inaccessible destinations are skipped with a warning. Other
users' installations, Docker paths, and unsupported portable locations may need
manual folder selection. Detection does not change either media server.
