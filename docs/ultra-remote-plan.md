# CouchCue on Ultra.cc

Proposed design for a server-only desktop setup. No changes have been deployed.

## What the user sees

1. Install CouchCue once on Ultra.cc. The installer reports the HTTPS address and provides a way to authorize a desktop over SSH.
2. Choose **Connect to a server** on Windows, paste the address and a one-time code, and verify the server name. CouchCue remembers that server. Subsequent launches open **Downloads** directly.
3. See the queue, progress, speeds, ratios, peers, and errors. Pause, resume, remove while keeping files, move, or recover a download. File deletion requires a separate confirmation naming the server and item.
4. In **Settings**, browse Linux folders for Downloads, Movies, and TV. Configure and test Prowlarr and TMDB. Set concurrency, transfer limits, and seeding preferences.
5. **Open CouchCue** opens the server's web catalog for discovery, the inbox, and starting downloads. A phone can use the same URL independently of the PC, with a separate pairing flow.
6. Quitting the desktop or turning off the PC leaves the server running. If disconnected, show the last update time, disable commands, and reconnect. Never fall back to local downloads or automatically replay a command whose result is unknown.

The server owns the files, queue, settings, catalog connections, and inbox. Windows stores a server address, identity, and protected device credential. No library sync, shared database, combined queue, or local engine is needed in this setup. Existing local-only installations can keep their current behavior. Selecting remote setup on an existing install must explain that local transfers will stop and the old files and queue will stay on the PC.

## First milestone — prove the deployment works

Use the existing Linux `couch-server` with its embedded web UI and `librqbit` engine. This preserves queue recovery, staging, moves, and seeding. Verify the following on a real slot before committing to the full desktop UI.

- Build the Linux binary off the seedbox. Check CPU and runtime compatibility. Install under the account home directory with private, persistent application data outside the media folders. Run it as a user-level systemd service with graceful SIGTERM shutdown. Verify it survives SSH logout and restarts. Ultra documents this as an [unsupported custom installation](https://docs.ultra.cc/unofficial-application-installers/generic-software-installation).
- Choose free ports from the [assigned range](https://docs.ultra.cc/unofficial-ssh-utilities/assigned-ports-command) using `app-ports free`. Configure one loopback HTTP listener and a separate fixed peer port. Start with TCP peers, UPnP and local discovery off. Enable uTP or DHT only after checking UDP availability and explicitly allocating any additional listener ports. DHT-free operation can limit trackerless magnets. Verify actual listeners, peer reachability, and restart behavior. Fail clearly on a port conflict.
- Start with one concurrent transfer and stop at completion during validation. Set a seeding policy appropriate to the user's trackers and [Ultra's upload allowance and shared resources](https://docs.ultra.cc/getting-started/faq) before regular use.
- Use Ultra's Nginx custom location for `https://<username>.<hostname>.usbx.me/couchcue/`. Strip the prefix once at the proxy, preserve the external Host, and configure the external URL explicitly on CouchCue. Test browser origin checks, relative API calls, posters, static assets, and trailing slash handling. Keep the direct HTTP listener private. Test the proxy with a harmless probe before enabling authenticated operations.
- Verify a controlled test download, completion move, restart, and queue restoration. If the embedded engine cannot meet the slot's networking or tracker requirements, evaluate [Ultra's hosted qBittorrent](https://docs.ultra.cc/torrent-clients/electorrent) as an alternative engine behind CouchCue. That involves separate queue, move, and seeding integration work. Do not run both engines against the same files.

## Access and administration

The current server grants management access based on the TCP peer being loopback. Nginx on the same machine can make every proxied request appear local. **Fix this before exposing the API.**

- Add an explicit hosted mode. Require authenticated permissions on each endpoint, including for loopback requests. Keep existing local mode separate. Apply [HTTPS and endpoint authorization](https://cheatsheetseries.owasp.org/cheatsheets/REST_Security_Cheat_Sheet.html) to the remote connection.
- Issue a short-lived, single-use administrator enrollment code through an SSH command. Exchange it for a revocable per-device credential over verified HTTPS. Store only its digest on Ultra and protect the desktop secret using Windows Credential Manager. Provide SSH commands to revoke or replace a lost device. Never print persistent credentials to service logs or put them in links or QR codes.
- Give the desktop administrator access to queue operations, settings, folder selection, moves, recovery, and integration tests. Give paired browsers separate queue permissions. Deny folder administration, integration changes, and file deletion to ordinary paired browsers. Check the delete flag on the remove endpoint. Keep desktop credentials out of the browser.
- Extend authenticated status with a stable server ID, API version, and permitted actions. Distinguish an unavailable engine from an unreachable server or expired credentials. Require reauthorization if the server identity changes.

## Desktop and server changes

| Area | Work |
| --- | --- |
| [Startup](../desktop/src/main.rs) and [backend](../desktop/src/backend.rs) | Resolve setup before starting the embedded server. A saved remote configuration skips the local server, local port binding, and phone pairing events. Quit closes only the client session. |
| [Desktop HTTP client](../desktop/src/api.rs) | Keep strict local validation. Add a separate HTTPS client supporting a configured base path, certificate verification, allowlisted requests, and no redirects. Use it for JSON and posters. |
| [State](../desktop/src/state.rs) and [views](../desktop/src/view.rs) | Reuse download polling and settings forms. Show server identity, connection state, retry, and reauthorization. Discard stale responses after reconnect or re-pairing. Replace PC-specific copy, QR behavior, and native folder dialogs in remote mode. |
| [Server API](../crates/couch-core/src/server.rs) | Enforce permissions, including on settings writes, recovery, and deletion. Restrict the existing folder browser to configured media roots. Validate actual destinations on the server for every operation, including symlinks, parent traversal, staging, and restored paths. Exclude private configuration and credential directories. |
| [Torrent engine](../crates/couch-core/src/torrent_engine.rs) and [CLI](../crates/couch-core/src/bin/couch_server.rs) | Add hosted listener configuration, allowed media roots, public URL, enrollment, revocation, and startup diagnostics. Keep the existing local defaults separate. |
| [Web UI](../src/main.jsx) | Resolve API calls below the configured URL prefix. Replace same-Wi-Fi instructions in hosted mode. Pair separately from the desktop and respect server permissions. |

Use the [Prowlarr URL from Ultra](https://docs.ultra.cc/applications/prowlarr), including its `/prowlarr` prefix. Run tests and searches on Linux. Keep API keys there after entry, return only masked status, and retain replace/clear controls. Restrict connection targets to approved services and keep redirect protections. Leave Plex/Jellyfin auto-discovery hidden unless it works within the authorized media roots.

## Release checks

1. Validate the slot and engine first. Record assigned ports, path behavior, and connectivity without secrets.
2. Test hosted authorization through a loopback proxy. Check invalid, expired, reused, and revoked credentials, denied browser actions, path escapes, and log redaction.
3. Connect Windows, save Linux paths, test integrations, queue a permitted test transfer from the web catalog, and observe it on the desktop. Confirm no local engine starts or media files appear on Windows.
4. Close Windows mid-transfer. Verify completion and seeding policy from a second client. Restart the service and reconnect the desktop. Check that progress, destinations, settings, and the queue survive.
5. Verify interrupted requests, full storage, a missing folder, and an unavailable provider produce actionable errors. Run existing Linux core, Windows desktop, and browser tests alongside the hosted scenarios.
