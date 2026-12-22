# Couch Cue

A mobile-friendly React app that searches movies and TV shows and downloads selected
releases from YTS or your Prowlarr indexers through an embedded pure-Rust BitTorrent
engine (`librqbit`) on your computer. Browse movies from YTS or TMDB and shows from TVmaze.

## Set up and start

Windows setup uses **Node.js 22.12+** (to build the React web UI) and **Rust**
(`rustup` / `cargo`, pinned via `rust-toolchain.toml`). No Python installation or
virtual environment is required. From this folder run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\Build-Tray.ps1
```

Double-click **Couch Cue.exe**. Click its tray icon by the clock to show a locally
generated QR code and selectable connect code. Scan it on a phone on the same
home network and enter the code in **Connect computer**. Closing the box keeps the
server, downloads, and seeding running. Opening the executable again shows the
same box. Right-click the icon and choose **Quit Couch Cue** to stop the server
and save download state. No HTTP shutdown endpoint is exposed.

The desktop window, system tray, HTTP server (`axum`), catalog integrations, and
BitTorrent engine (`librqbit`) are all compiled natively into a single standalone
`Couch Cue.exe` powered by [Rune](https://github.com/anomalyco/rune) (`desktop/`)
and `crates/couch-core/`. Both **Couch Cue.exe** and **couch-server** embed
`dist/` at build time. You can move either binary without copying `dist/`.
For development, a local `dist/index.html` under the detected root takes
precedence over the embedded UI. Set `COUCH_DIST_DIR` to serve a specific build
instead. Node and Rust are needed only for builds. You can rebuild while the
tray app is running. Choose **Quit Couch Cue** and reopen the executable to
load the new desktop code. Unchanged web assets retain their timestamps so
Cargo can reuse the previous build.
Stop any terminal server before using the tray. The launcher does not add itself
to Windows Startup.

For desktop development, run `npm run build` then `npm run tray`. `npm run build:tray`
builds the web app and compiles the native release binary to `Couch Cue.exe`.
Run `npm test` to run the full Rust workspace test suite (`couch-core` + `desktop`),
and `npm run test:tray` to run the Rune desktop & headless UI tests.

For a terminal launch without the tray UI, double-click `Start.cmd` or run
`.\Start.cmd` in PowerShell. Both `Start.cmd` and `npm start` build and run
`couch-server` in release mode. The first build can take several minutes.
Press Ctrl+C to stop the server. To pass a pairing code, run
`.\Start.cmd --pairing-code MyCode123`.

For manual setup:

```powershell
npm ci
npm run build
npm start
```

### Headless Linux or Ubuntu

With Node.js and Rust installed, build the frontend before compiling the server
so the binary includes the web UI.

```sh
npm ci
npm run build
cargo build --release -p couch-core --bin couch-server
./target/release/couch-server --data-dir "$HOME/.local/share/couch-cue" --port 8765
```

The server prints the connection URL, pairing code and data directory. Press
Ctrl+C or send `SIGTERM` to save download state and shut down gracefully.
Run `couch-server --help` for all options. Flags accept both `--name value`
and `--name=value` and take precedence over environment variables.

| Server flag | Environment variable | Purpose |
| --- | --- | --- |
| `--data-dir PATH` | `COUCH_DATA_DIR` | Store settings, pairing code and queue here |
| `--dist-dir PATH` | `COUCH_DIST_DIR` | Serve a directory containing `index.html` |
| `--port PORT` | `PORT` | HTTP port, default `8765` |
| `--bind HOST` | `BIND_HOST` | Listen on `0.0.0.0` by default, or `127.0.0.1` for local access only |
| `--pairing-code CODE` | `PAIRING_CODE` | Override the saved code |

## Settings and connecting

Both programs use `./data` in a repository or portable folder. They look for
`package.json` or `dist/index.html` up from the executable and then the working
directory. Without those markers, an existing `data/` next to the executable
or in the working directory enables portable storage. Otherwise standalone
installations use `%LOCALAPPDATA%\CouchCue` on Windows or
`$XDG_DATA_HOME/couch-cue` on Linux (default `~/.local/share/couch-cue`).
To keep your existing settings and queue after moving the binary, point
`COUCH_DATA_DIR` or the server's `--data-dir` at the original data directory.

In a repository or portable folder, Couch Cue reads the root `.env` first,
then the data directory's `.env`. Standalone runs check the data directory
first, then the working directory. The first value wins. Set `COUCH_ENV_FILE`
in the process environment to read only the specified file.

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
`pairing-code.txt` in the data directory or generate a six-digit numeric code on first start.
Custom codes accept case-sensitive letters and digits. Values in `.env` are
literal; quote spaces or `#` characters. `.env` is ignored by Git. `YTS_API_BASE`
optionally overrides the YTS API URL. An integration override, including an
explicitly empty value, locks that field in Settings.

If Windows Firewall prompts, allow `Couch Cue.exe` (or `couch-server.exe`) on
private networks. Your computer must stay awake. Use its Wi-Fi/Ethernet IPv4
address, not localhost or a VPN adapter, from your phone; guest network isolation
can prevent access. By default, the browser keeps the connection code only for
the session. On a private phone or computer, select **Remember this device** in
**Connect computer** and optionally edit the device name. The browser saves a
device token in local storage and discards the code. The server stores token
hashes, names and pairing and activity times in `devices.sqlite3` in the data directory.

On the server PC, open **Settings → Paired devices & suggestion links** to
revoke a device or a suggestion link. On a phone, choose **Forget this device** there or in the
connection dialog to sign out and revoke that browser. Restarting with a
different pairing code (for example, using `--pairing-code`) invalidates all
remembered devices. HTTP on the home network is unencrypted. Do not forward port 8765 publicly.

## Catalog and Prowlarr connections

The default **Automatic** release source uses configured Prowlarr while its host
and port are reachable, otherwise YTS (checked at most every 10 seconds). Choose
**YTS** or **Prowlarr** explicitly in Settings to keep that source selected.
YTS provides movie browsing and downloads without API keys or TMDB setup.
When a TMDB credential is configured, movie browsing uses TMDB with either
release source. Without it, YTS supplies its own movie catalog. Shows/seasons
come from TVmaze.
Prowlarr supplies releases from your configured torrent indexers. Couch Cue's
embedded `librqbit` engine performs downloads; no external download client or
Prowlarr download-client configuration is required.

Install and configure Prowlarr separately, then open **Settings**
on the server PC, either in the desktop window or at `http://127.0.0.1:8765`:

1. Open **Prowlarr**. Enter its URL (usually `http://localhost:9696`) and the API
   key from Prowlarr's Settings → General, then choose **Test Prowlarr**. Indexer
   IDs are optional; blank searches all enabled torrent indexers.
2. Open **TMDB catalog**. Enter a TMDB **API Key (v3 auth)** or **API Read Access
   Token**, available in your TMDB account's API settings, then choose **Test
   TMDB**. TMDB provides movie metadata, not releases.

Testing saves that screen's settings first. Each save button applies only to its
own screen. Credentials are never prefilled or returned to paired browsers. A
saved credential stays masked until you **Replace** it, and **Clear** removes it
when you save. Phones see connection
readiness; changing connections requires the server PC. Redirects to private
network tracker hosts require an explicit host in the advanced allowlist.

Connection settings are saved in `integrations.sqlite3` in the data directory,
separately from download options. Treat the entire data directory, its SQLite journals and
backups, and `.env` as private: SQLite does not encrypt secrets, and queue
metadata can contain private tracker passkeys. Never share these files.

YTS provides movies only. TV browsing and the inbox still work with YTS selected;
TV downloads require Prowlarr or a manual magnet. Existing saved YTS movies can
use YTS directly. With Prowlarr selected, saved YTS movies are matched to TMDB by
their saved IMDb ID before finding releases. Receipts remain intact.

## Downloads and folders

Open a movie to search releases automatically. For TV, select a numbered season
to start searching. Inspect the release name, indexer, size, quality and seed
count, select a release, then choose **Download**. An explicit manual TV magnet
mode remains available. Finding releases does not start a download or retrieve
torrent files. Release choices expire; refresh the search if asked. Duplicate
hashes reuse the existing queue entry. **Save to inbox** saves metadata without
starting a download.

Open the **Settings** tab in the desktop app (or **Settings** at
`http://127.0.0.1:8765`) to select the download folder, Movies folder, and TV
Show folder. **Browse** opens the native folder picker in the desktop app. Folder
locations are read-only on phones and other remote devices; remote folder browsing
and download moves are also blocked by the server. Speed limits, queue size, and
seeding preferences can still be changed from a phone.
Downloads use isolated per-torrent staging folders under the download folder's
`.couchcue-staging` directory. Completed movie and TV downloads move automatically
to the matching destination, where seeding continues.

The default is **3 concurrent downloads**, with unlimited transfer rates and
seeding until **ratio 1.0**. Settings can change the concurrent download limit,
download/upload limits in KiB/s (0 means unlimited), and seeding behavior: stop
when complete, seed to a ratio, or seed indefinitely. Downloads waiting for a slot
are queued. A ratio-limited completion pauses when its upload ratio reaches the
configured value; **Resume** can explicitly continue it.

The **Downloads** page shows this app's queue, progress, speeds, ETA, peers, and
states, with filters and refresh. Use **Pause**, **Resume**, **Move download**, or
**Remove from Downloads** / **Delete files**. Removing from Downloads preserves
complete and partial files; **Delete files** permanently removes them.

Active incomplete downloads that make no progress for two minutes are marked
**Stalled**. When catalog metadata is available, choose **Try another release**
to pick an alternative release (already-tried releases are marked and excluded)
and choose whether to **Replace & delete incomplete files** or **Replace & keep
incomplete files**. The replacement is added before the stalled download is
removed.

The torrent engine runs directly inside `Couch Cue.exe` (or `couch-server`).
Closing the browser has no effect; quitting the tray or terminal stops transfers.
Queue metadata and durable torrent sources are saved in the data directory's `torrents.sqlite3`,
restored on the next start, and checkpointed during operation and graceful shutdown.

## Development and tests

See the [architecture diagram](docs/architecture.svg) for how the desktop app, web app,
server and torrent engine fit together.

Run `npm start` and `npm run dev` in separate terminals. Vite runs on port 5173 and
proxies `/api` to `couch-server` on 8765. Rebuild after frontend changes.

```powershell
npm test
npm run test:tray
npm run build
npx playwright install chromium
npm run test:ui
```

Browser tests mock catalog/engine responses. Rust engine tests use local loopback
fixtures and avoid public peer transfers. To use installed Edge, set
`$env:PLAYWRIGHT_CHANNEL = 'msedge'` before the browser tests. Their isolated Vite
server uses `127.0.0.1:4175`.

Movie metadata comes from [TMDB](https://www.themoviedb.org/). This product uses
the TMDB API but is not endorsed or certified by TMDB. TV metadata comes from
[TVmaze](https://www.tvmaze.com/api) under [CC BY-SA](https://creativecommons.org/licenses/by-sa/4.0/).
Releases come from YTS or your [Prowlarr](https://prowlarr.com/) instance.
BitTorrent transfers are powered by [librqbit](https://github.com/ikatson/rqbit).
See [third-party notices](THIRD-PARTY-NOTICES.md).

Local Jellyfin/Plex libraries can supply your destination folders: in desktop
Settings or browser Settings on the server PC, choose **Find Jellyfin / Plex
folders**, pick a TV/movie destination, then **Save folders**. Detection reads
Jellyfin library options and Plex's database in read-only mode; neither server
needs to be running or signed in.

Couch Cue also scans configured movie/TV folders (and detected Jellyfin/Plex
folders) in read-only mode in the background to show **In library** badges on
Discover, Inbox, and title details (including detected TV seasons). Matching is
conservative (embedded IDs/sidecar `.nfo` metadata, or normalized title plus
release year for movies) to avoid false positives, and caches results for five
minutes without blocking requests.
