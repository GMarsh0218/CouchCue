# Prowlarr implementation verification

Implemented on `codex/prowlarr-support`, October 28, 2026, with three GPT-6.1 Terra
subagents using high reasoning effort. The coordinator integrated and reviewed
the catalog, indexer client, server, settings, browser UI, and embedded engine.

## Result

- TMDB supplies movie metadata; TVmaze continues to supply shows and seasons.
- Prowlarr supplies user-selected torrent releases. Search is explicit and never
  starts a download. Opaque release IDs keep upstream URLs on the PC.
- Local-PC browser and Windows tray settings support saved or environment-controlled
  connections, credential keep/replace/clear, and provider tests. Phones see readiness.
- The embedded libtorrent engine accepts magnets and torrent files, stores the
  original source durably, preserves private tracker metadata, and detects v1/v2
  hybrid duplicates. Existing magnet records remain readable.
- Legacy YTS inbox snapshots remain readable and resolve through their stored
  IMDb ID for release searches. Provider-aware identity and offline receipt retry
  handling prevent YTS/TMDB numeric-ID collisions and repeated hook delivery.
- Active YTS catalog/download paths and the old YIFY wrapper probe are removed.

## Checks completed

| Check | Result |
| --- | --- |
| `npm test` | 127 passed, including local fake HTTP provider and native loopback transfers |
| `node --test tests/launcher.test.cjs` | 6 passed |
| Browser tests in installed Microsoft Edge | All 43 cases validated; the full run passed 42 and exposed a mobile test locator using hidden desktop navigation. After changing that test to use mobile navigation, all 5 connection tests passed, including that case. The other 38 cases passed in the full run. |
| `npm run build` | Passed after final UI/style changes |
| Windows tray C# compilation | Passed using the existing .NET Framework compiler; verification executable removed |
| `git diff --check` | Passed |

Native tests use synthetic content and loopback networking. No public tracker or
swarm transfer was used for verification. The sandbox denied some temporary-file
and loopback operations; those tests passed when rerun with execution approval.
Mobile connection settings were also inspected from the Playwright screenshot.

Regression checks include settings changes during search/resolution, completed
release tokens after configuration changes, expired and title-mismatched tokens,
coalesced download starts, source-less historical retries, credential redaction,
private tracker tiers/web seeds surviving modified resume data, and local
torrent-file transfer/move/restart/remove while keeping files.

## Remaining live verification and limits

The user's Prowlarr URL/API key and TMDB API Read Access Token have not been
provided. Test connection, actual configured indexer queries, and live TMDB
browsing still need verification after setup. The clients were checked against
official documentation/source; no installed Prowlarr version is certified yet.

Prowlarr's REST search can deduplicate identical GUIDs across indexers upstream.
CouchCue preserves distinct alternatives returned by Prowlarr but cannot restore
ones it has already removed. Separate per-indexer searches are not used because
they increase tracker requests. Empty HTTP-200 results also cannot prove that
every upstream indexer succeeded; available health warnings qualify the results.

Reverse proxies must report the configured Prowlarr origin and prefix. Deliberate
private-network redirect hosts need an explicit local-PC allowlist. Windows data
files inherit directory ACLs; credentials and private tracker passkeys in local
SQLite files/backups are not encrypted by SQLite. See README setup notes.
