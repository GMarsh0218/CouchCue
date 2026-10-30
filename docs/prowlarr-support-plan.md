# Prowlarr support implementation plan

Status: implemented and locally verified; live provider setup remains to be tested.
Updated October 28, 2026. See [verification notes](prowlarr-verification.md).

Branch: `codex/prowlarr-support`, created from `origin/master` at `2fc9364`.

Reviewed by three GPT-6.1 Terra subagents at high reasoning effort: Prowlarr/API,
embedded engine, and catalog/UI. Implementation also used those agents at high.

## Intended behavior

Keep CouchCue's poster catalog and title details. Replace the default YIFY/YTS
release source with the user's configured Prowlarr instance. Downloads continue
through CouchCue's embedded libtorrent engine.

The user selected a separate metadata provider for the poster catalog. Proposed
provider choice: TMDB for movies, retaining TVmaze for shows and seasons. TMDB is
a new setup dependency and requires a user-supplied API Read Access Token. Its
[API supports movie search and details](https://developer.themoviedb.org/docs/search-and-query-for-details),
with [application authentication](https://developer.themoviedb.org/docs/authentication-application).

```mermaid
flowchart LR
    TMDB[TMDB movie metadata] --> CC[CouchCue catalog and title dialog]
    TV[TVmaze shows and seasons] --> CC
    CC -->|Find releases| API[CouchCue Python server]
    API -->|Search configured torrent indexers| P[Prowlarr]
    P -->|Release choices| API
    API -->|Sanitized release list| CC
    CC -->|Download selected release| API
    API -->|Resolve magnet or torrent file| P
    API --> LT[Embedded libtorrent engine]
    LT --> F[Existing staging and destination folders]
```

Prowlarr manages indexer configuration; CouchCue searches it and retrieves the
selected torrent. No Prowlarr download-client configuration is needed for this
integration. Its [setup guide](https://wiki.servarr.com/en/prowlarr/quick-start-guide)
distinguishes searches from connected apps from downloads initiated inside Prowlarr.

## Scope and defaults

- Prowlarr is the only default release provider. Missing configuration opens a
  setup prompt; connection failures offer retry. Neither case falls back to YTS.
- Remove YTS from active movie browsing, details, release selection, attribution,
  and default environment settings once the replacement works end to end.
- Support movies and TV season releases with explicit user selection. Keep the
  current manual TV magnet option as an advanced fallback.
- Preserve saving to the inbox as a metadata-only action. Saving never searches
  indexers, fetches torrent files, or starts a download.
- Preserve download folders, moving, pause/resume, seeding preferences, restart
  recovery, duplicate detection, and removal that keeps downloaded files.
- Sonarr, Radarr, Jackett, Usenet, automatic episode monitoring, episode-level
  browsing, automatic release selection, and automatic installation of Prowlarr
  are outside this change.
- Keep TVmaze IDs and season IDs in this iteration. Switching TV metadata to TMDB
  can be evaluated independently later.

## Current code and required changes

| Area | Current behavior | Planned change |
| --- | --- | --- |
| `server.py`: `movies`, `movie_item`, `details` | YTS supplies metadata and torrent variants | Separate catalog metadata from release lookup; use TMDB movies |
| `server.py`: `/api/torrents`, `/api/downloads` | Movie ID plus YTS hash; TV uses a pasted magnet | Generic release search and server-owned release selection |
| `magnets.py` | Builds YTS magnets and injects YTS tracker defaults | Generic magnet validation preserving supplied parameters; remove YTS-specific builders/defaults |
| `torrent_engine.py`: `_cmd_add`, `_restore` | Parses and durably stores a magnet; falls back to it during recovery | Accept validated torrent metadata too; persist the original source before acknowledging add |
| `server.py`: selection/inbox identity | Uses kind, numeric ID, and season ID without provider in the key | Include metadata source in identity and retry checks |
| `src/main.jsx` | Movie hash dropdown; TV magnet input; YTS footer | Reusable release picker, provider-aware IDs, new attribution |
| `src/FolderOptions.jsx`, `scripts/TraySettings.cs` | Download and folder settings | Local-PC connection setup, masked credentials, test connection |
| `on_selection.py` | Prints any movie magnets embedded in saved metadata | Treat selections as metadata; remove assumptions about bundled YTS releases |

## Implementation sequence

### 1. Connection configuration and Prowlarr client

Add `prowlarr.py` with an injectable HTTP transport and typed integration errors.
Keep requests on the Python server. Support a configured HTTP(S) base URL,
including reverse-proxy path prefixes, API key, and optional selected indexer IDs.
Allow localhost and LAN hosts because Prowlarr commonly runs on the same PC or
home network. Reject embedded credentials, fragments, query strings, and invalid
base URLs; keep TLS certificate verification enabled.

Add a separate integration settings API and storage, rather than putting secrets
into `download_options()` or forwarding them to `ENGINE.update_settings()`.
Proposed environment overrides: `PROWLARR_URL`, `PROWLARR_API_KEY`, and
`TMDB_READ_ACCESS_TOKEN`. Explicit process/environment values override saved
settings; show when a setting is controlled by the environment. Local settings
use the existing SQLite store. Verify or restrict access to credentials and
durable torrent metadata, including SQLite journals/WAL and backups. The current
storage inherits filesystem permissions; do not describe that as enforced
user-only access or imply that SQLite encrypts credentials.

Use `X-Api-Key` for Prowlarr requests. Fetch system status and configured indexers
for Test connection; report invalid credentials, unreachable server, incompatible
responses, and no enabled torrent indexers separately. Return only sanitized
indexer IDs, names, capabilities, and health information to the UI. Full indexer
resources can contain tracker credentials and must never be proxied to a phone.
See the [Prowlarr API](https://prowlarr.com/docs/api/).

Integration configuration/test mutations require pairing and a loopback socket
peer, matching the existing local folder-management boundary. Return connection
status and key-present booleans rather than stored secrets. Use explicit keep,
replace, and clear actions so blank masked inputs do not erase credentials.
Phones can see readiness and search releases, but cannot change the upstream URL
or credentials. Apply the same rules to TMDB setup.

### 2. Separate metadata and migrate title identities

Add `catalog.py` / `tmdb.py` for normalized movie metadata. Keep the catalog API
shape where practical: title, year, poster, overview, genres, runtime, rating,
IMDb ID, source, and provider ID. Keep cached catalog requests separate from
short-lived release searches. Construct artwork URLs using TMDB configuration.
Use search, discover/popular, and details endpoints as appropriate; translate
sort controls honestly rather than carrying over YTS download-count semantics.
Use minimum vote/date constraints for discovery sorting, and label sorting of
loaded search results accurately where the provider cannot sort a search.

Make `(source, kind, id, seasonId)` the identity throughout React keys, request
payloads, server validation, inbox deduplication/removal, and selection request-ID
conflict checks. New movie IDs use `source: tmdb`; TV stays `source: tvmaze`.
No code may interpret an old YTS numeric ID as a TMDB ID.

Keep old inbox rows and download records readable without contacting YTS. Legacy
movies reopen their stored metadata; use a stored IMDb ID to resolve the TMDB
equivalent when requesting releases. Cache a verified mapping separately without
rewriting historical receipts or rerunning selection hooks. If there is no
reliable match, keep the entry readable and ask the user to find the title again.
TMDB documents [lookup by external ID](https://developer.themoviedb.org/docs/finding-data).
Treat missing source on historical movie/TV payloads as YTS/TVmaze respectively;
new requests must provide an allowed source. Preserve retries for existing saved
request IDs without requiring a fresh YTS lookup.

For legacy release lookup, accept a paired `receiptId` and load the snapshot on
the server. Resolve its stored IMDb ID to a verified TMDB match, then bind the
release to the original receipt and identity. Never accept a client-supplied IMDb
ID as the mapping authority. Historical entries can be removed or downloaded;
disable re-saving them in the dialog and offer finding the current catalog title
instead. Match historical selection retries by request ID and normalized stored
identity before catalog lookup, even for removed receipts or unavailable
providers. Infer omitted source only for that verified historical retry, not for
arbitrary new requests. Keep the existing transactional retry/hook guarantees.

### 3. Search and normalize Prowlarr releases

Add a paired endpoint such as
`GET /api/releases?source=tmdb&kind=movie&id=...`, with `seasonId` for TV.
Resolve title/season metadata on the server; never trust a phone-supplied title
or upstream query as proof that a release belongs to a selection.

Use Prowlarr's REST `GET /api/v1/search`, limiting searches to enabled torrent
indexers and movie/TV categories. The REST search resource exposes `query`,
`type`, `indexerIds`, `categories`, `limit`, and `offset`; external IDs and seasons
must use verified structured syntax inside `query`, not invented top-level REST
parameters. Use one bounded title/year or show/season fallback where needed.
Validate query syntax and capability handling against actual responses;
indexers differ in their support for structured searches. For the MVP, default
TV release lookup to an explicitly selected numbered season; prompt for a season
instead of implying that an arbitrary release contains every season of a show.
Keep all-seasons inbox saving available. See the
[search endpoint and parameter documentation](https://wiki.servarr.com/en/prowlarr/search).

Normalize each result into an opaque `releaseId`, release title, indexer name,
size, nullable seed/peer counts, publication date, external IDs when provided,
and conservative quality/codec/language hints. Missing values remain unknown.
Exclude Usenet and unusable results. Exclude conflicting external IDs; show full
release titles so users can inspect title-based matches before downloading.

Retain alternatives across different indexers even when hashes match, since
private announce URLs may differ. Collapse only genuinely identical results
within the same indexer. Bound response size and result count, use a short cache
and a shared in-flight request per query, and invalidate cached results when
connection settings or allowed indexers change. Do not search per poster card.

Store upstream GUIDs, URLs, magnets, and credentials server-side in an expiring,
bounded release cache. Scope release IDs to their title/season and configuration
generation. Return neither download URLs nor credential-bearing GUIDs to clients.
Expired IDs instruct the user to refresh releases. A Prowlarr restart or CouchCue
restart can require a new search; already-started downloads remain independent.

Synchronize cache/in-flight updates with the configuration generation: discard
old search completions after a settings change and recheck the generation before
adding a resolved source to the engine. Set stable error codes such as
`setup_required`, `expired_release`, `rate_limited`, and `upstream_unavailable`.

Handle timeouts, 401/403, rate limits, disabled indexers, malformed responses, and
empty results explicitly. Prowlarr's search API does not guarantee per-indexer
failure details in its result array, so do not claim a successful search of every
indexer just because the response is HTTP 200. Use available health/status data
to qualify results, and avoid uncontrolled automatic retries.

### 4. Resolve a selected release on the PC

Extend `POST /api/downloads` with a strict provider-aware title reference and
`releaseId`. Reject client-supplied upstream URLs. Look up the server-owned
release and confirm title/season binding and current configuration before use.

Follow the Prowlarr-provided download proxy route; do not reconstruct magnets
from an info hash or assume that `magnetUrl` is a literal magnet URI. Prowlarr
rewrites search links to proxy links in its
[search controller](https://github.com/Prowlarr/Prowlarr/blob/develop/src/Prowlarr.Api.V1/Search/SearchController.cs).
Do not call `POST /api/v1/search`: that action sends a release to a configured
external download client.

Accept a validated magnet redirect or bounded torrent-file bytes. The
[download controller](https://github.com/Prowlarr/Prowlarr/blob/develop/src/Prowlarr.Api.V1/Indexers/NewznabController.cs)
supports both. Validate proxy origin/path against the configured instance,
preserve reverse-proxy prefixes, and attach the API key only to that origin.
Handle HTTP redirects explicitly with a hop limit; strip Prowlarr authentication
on any cross-origin redirect. Permit only HTTP(S) retrieval or a validated magnet
terminal redirect, with protection against unrelated local-service targets.
For HTTP(S) tracker redirects, deny loopback, link-local/metadata, and private
targets by default. Deliberate LAN tracker hosts require a local-PC allowlist;
validate resolved addresses and the actual connection destination at every hop
to prevent DNS rebinding. If a reverse proxy causes Prowlarr to return a different
origin, fail with a configuration error and instructions to correct its forwarded
host/protocol setup; do not silently rebase or trust arbitrary upstream origins.
Reject HTML login pages, XML errors, NZBs, oversized data, and invalid bencoding.
Apply timeouts and body limits to every hop and sanitize errors before logging.

Coalesce concurrent adds for the same release to avoid repeated tracker grabs.
Use the engine's durable info-hash duplicate handling for repeated selections or
lost HTTP responses. Download start requires an explicit user action; release
listing never resolves download links or increments a grab intentionally.

### 5. Extend the embedded engine for torrent metadata

Keep all libtorrent object creation and handle changes on its existing worker.
Extend the internal add contract to a validated magnet or torrent bytes. Parse
torrent bytes into `torrent_info` / `add_torrent_params`, derive v1/v2 hashes from
the content, and verify an advertised hash when one is supplied.

Use an internal tagged source (`Magnet(uri)` or `TorrentBytes(bytes)`) with
optional algorithm-tagged expected hashes. Preserve the existing public
`torrentId`, but persist/index both v1 and v2 aliases for hybrid torrents and
backfill known aliases for legacy rows. Match advertised hashes against the
corresponding algorithm. A duplicate returns the existing queue item without
silently merging trackers from another indexer or replacing its chosen source.

Preserve original torrent metadata, trackers, passkeys, and private flags. Never
add the old YTS public tracker list to Prowlarr results. Preserve magnet tracker
parameters and supported v1/v2 identities; make the existing manual TV magnet
validator generic without silently changing its supported format.

Persist bounded original torrent bytes in SQLite atomically with the registry row
before native add and before success is acknowledged. Validate native metadata
on the worker before persisting; retain failed-add records and their retry
behavior. Recovery should prefer validated resume data, then
fall back to original torrent metadata or the original magnet as appropriate.
Keep existing registry rows valid. Do not depend on the expiring Prowlarr URL for
restart recovery. Check that private torrents do not gain public discovery and
that tracker/passkey data is absent from API responses and diagnostic output.
Validate resume hashes and required metadata against the stored source: a
parseable resume blob can still belong to another torrent or lack metadata.
Recheck existing files when recovering without usable resume data, preserving
saved paths, pause state, counters, and interrupted-move handling. Delete source
blobs/aliases with registry removal; late resume alerts cannot recreate them.
Sanitize native exception and alert messages before storing or exposing errors.

### 6. Catalog UI, release picker, and setup

Add local-PC settings for Prowlarr URL/API key, connection test, optional indexer
selection, and TMDB token. Provide equivalent setup in browser Settings and the
Windows tray settings window; phones show a clear setup-on-PC message.

Replace the movie-only version dropdown with a shared movie/TV release picker.
Search when requested from an opened title, show source, full release name,
quality hints, size, and seed counts, and require a deliberate choice. Refresh
on a TV season change and discard stale responses using the existing abort and
request-generation patterns. Disable download while the selection is stale,
the engine is unavailable, or an add is pending. Keep inbox saving independent.

Show distinct states for setup required, searching, no results, partial provider
health, invalid credentials, rate limiting, expired selection, and engine errors.
Update footer/About attribution using
[TMDB's requirements](https://developer.themoviedb.org/docs/faq), retaining TVmaze's
existing attribution. Never imply that appearing in the catalog guarantees an
available release.

### 7. Remove the default YTS path and verify the complete flow

Remove `MOVIE_BASE`, `YTS_API_BASE`, active YTS variant lookup, YTS-specific magnet
builders/default trackers, and the isolated `tools/yify-check` probe plus its npm
script. Keep explicit legacy source handling only where needed for saved rows.
Update `.env.example`, README setup, architecture, attribution, and hook examples.
Use small implementation commits following the stages above; keep both metadata
replacement and release retrieval complete before switching the default.

## Verification and completion criteria

The criteria below guided implementation. Recorded results and remaining live
verification are in [verification notes](prowlarr-verification.md).

- Client fixtures cover URL prefixes, API authentication, indexer selection,
  torrent-only filtering, missing fields, structured-query fallback, timeouts,
  rate limits, bad credentials, and partial health without real tracker traffic.
- HTTP tests cover loopback-only setup, credential redaction, source-aware title
  identities, legacy inbox/retry behavior, expired/tampered release IDs, title and
  season mismatches, redirect credential isolation, malformed torrent responses,
  duplicate adds, and cache invalidation after settings changes.
- Engine tests cover original-metadata persistence, advertised-hash mismatch,
  private tracker preservation, v1/v2 identity behavior, restart with missing or
  corrupt resume data, and backward-compatible magnet records. Extend the
  existing loopback-only native test with a synthetic torrent-file add followed
  by transfer, move, restart, and remove-with-files-kept.
- Browser tests cover connection setup/redaction, metadata browsing, release
  selection, stale season responses, failures/retry, explicit download start,
  and inbox saving without a release search or download. Confirm phone layout
  and keyboard/focus behavior.
- Run `npm test`, `node --test tests/launcher.test.cjs`, `npm run build`,
  `npm run test:ui`, and `git diff --check`. Compile the tray changes with the
  existing Windows compiler command after web/runtime checks; avoid triggering
  dependency installation just to compile settings UI.
- Use a local fake Prowlarr server for end-to-end tests. After implementation,
  confirm compatibility with the user's Prowlarr version using Test connection
  and an explicit search; use synthetic/local content for transfer verification.
  Record the tested version, especially because the linked source tracks `develop`.
- Done means a fresh install has no default YTS requests, movie posters/details
  come from the configured metadata provider, movie and season releases come from
  Prowlarr, and selected releases enter the existing embedded queue and survive a
  restart. Missing Prowlarr setup must not break metadata browsing or the inbox;
  missing TMDB setup must not break TV browsing or existing downloads.

## Prerequisites before live verification

The user needs a reachable Prowlarr instance with at least one enabled torrent
indexer and its API key, plus a TMDB API Read Access Token if the proposed movie
provider is adopted. These are setup inputs, not prerequisites for implementing
or testing against fixtures. Keep credential values out of this plan and Git.
