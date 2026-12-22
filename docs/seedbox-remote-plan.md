# Couch Cue on a seedbox

Proposed design for running Couch Cue on a seedbox and controlling it from the
desktop app. Nothing here is built or deployed. This replaces the earlier
Ultra.cc-only plan, which connected the desktop over public HTTPS.

## Decisions

- **Any provider.** Setup detects what the server supports. Provider-specific
  knowledge only improves defaults and is never required.
- **Everything runs on the seedbox.** That covers the torrent engine, queue,
  inbox, settings, Prowlarr connection, TMDB credential and media folders.
- **Watch from the seedbox.** Finished files land in the Plex or Jellyfin
  library folders there. Nothing copies back to the PC.
- **The desktop connects over SSH.** It needs no public address, web proxy or
  second permission system.
- **One place at a time.** The desktop uses this computer or one server. It
  never falls back to local downloads when the server is unreachable.

## What the user sees

1. In Settings, choose **Run downloads on: This computer / My server**.
2. Enter the host, SSH port, username and password, then confirm the server's
   fingerprint. An existing SSH key also works.
3. Couch Cue checks the server, installs itself and shows what it found:
   Prowlarr, Plex or Jellyfin folders, free space and ports. Confirm or edit.
4. Downloads, Settings and the web catalog then work as they do locally. Later
   launches reconnect without a password or connect code.
5. Quitting the desktop or turning off the PC leaves the server running.

When switching from local use, explain that the PC's queue and seeding pause
and its files stay put. Switching back resumes them. The queues never merge.

## Server requirements

- Linux on x86-64 or ARM64, with SSH access that can run custom programs
- A writable home directory that allows executables
- At least one port the provider allows for incoming torrent traffic

Root is not required. Hosts that offer only a web panel are not supported; say
so during the server check, before installing anything.

## How it connects

The desktop opens one SSH connection and a listener on `127.0.0.1` on the PC.
Requests to that listener travel over SSH to `couch-server`, which listens only
on the seedbox itself.

This fits the current code. The [desktop client](../desktop/src/api.rs) accepts
only `http://127.0.0.1:<port>`, and the [server](../crates/couch-core/src/server.rs)
grants management access to loopback connections. Use a different PC port from
local mode so browser sessions do not mix.

Providers can disable SSH port forwarding. Try these in order:

1. Forward to the server's private port or socket.
2. Run a small `couch-server` bridge command over SSH and relay requests through
   its input and output. This needs only the ability to run a command. Reuse
   bridge sessions, since SSH servers limit how many can be open at once.

Use an SSH library inside the app, with [russh](https://github.com/Eugeny/russh)
as the first candidate. One connection can then handle sign-in, upload, setup
and forwarding without a console window. Confirm its Windows behavior first.

### Security

- Use the password once to install a key made for this PC, then discard it.
  Protect the private key with Windows user-scoped encryption.
- Pin the server fingerprint. If it changes, stop and ask.
- Other customers on a shared host may be able to reach loopback ports. Prefer a
  Unix socket readable only by the account. If TCP is needed, generate a long
  random code. The default six-digit code is too weak here, and a neighbor's
  failed attempts would share the desktop's loopback rate limit.
- Read the connect code over SSH on each connection. Keep it, API keys and the
  password out of logs and command lines.

## Provider differences

| Need | Detect | Otherwise |
| --- | --- | --- |
| Program | Processor type; upload a self-contained build that does not depend on the server's C library | Stop with a clear message |
| Keep it running | User-level systemd service | `@reboot` cron entry plus a detached process; start it on connect if it is down |
| Ports | A known provider command, such as Ultra.cc's [`app-ports free`](https://docs.ultra.cc/unofficial-ssh-utilities/assigned-ports-command) | Ask for an allowed port or range. Never guess, since some providers prohibit ports outside it |
| Folders | Plex and Jellyfin libraries | Browse server folders, or create Movies and TV under home |
| Prowlarr | Its `config.xml` in the usual data folders | Enter the URL and API key |

### Torrent networking

The [engine](../crates/couch-core/src/torrent_engine.rs) uses a random port,
router port mapping and local peer discovery. On a server:

- Use one fixed port for TCP and uTP peers.
- Turn off router port mapping and local peer discovery.
- Give DHT its own allowed port, or turn it off. Without DHT, magnets that list
  no trackers may not start.
- Fail with a clear message if a port is taken.

## Integrations on the server

- **Prowlarr:** read the port, URL base and API key from its
  [data folder](https://wiki.servarr.com/prowlarr/appdata-directory), then test
  the connection from the seedbox. Ask before saving. Environment variables and
  containers can override that file, so keep manual entry. A Prowlarr on the
  PC is not moved; its indexers must be set up on the seedbox.
- **TMDB:** offer to copy the credential saved on the PC, or enter a new one.
- **Plex and Jellyfin:** [detection](../crates/couch-core/src/media_libraries.rs)
  already checks standard Linux locations. Add ones found during provider tests.
  Confirm the media server can read finished files and notices new ones.

## Build order

### 1. Prove it on a server

- Add fixed peer and DHT ports and server networking defaults to the engine and
  [CLI](../crates/couch-core/src/bin/couch_server.rs).
- Produce self-contained x86-64 and ARM64 Linux builds in CI.
- Connect with a manual SSH tunnel. Check search, download, automatic move,
  playback, restart and queue recovery.

**Done when** a title chosen on the PC plays from the seedbox after the PC has
been turned off mid-download.

### 2. Connect the desktop

- Choose local or server mode in [startup](../desktop/src/main.rs) and
  [backend](../desktop/src/backend.rs) before starting the local engine.
- Add the SSH connection, bridge fallback, reconnect and server identity.
- Add a server folder browser. The native picker shows only PC folders, and the
  earlier web folder browser has been removed.
- Update "this PC" wording in the desktop, web UI and server messages. Hide the
  phone QR code until stage 4.
- While disconnected, show the last update time and disable actions. Never
  automatically repeat a command whose result is unknown.

### 3. One-step setup

- Add the server check, install, detection and confirmation flow.
- Update the server when the desktop is newer. Keep the previous program and a
  data backup so a failed update can roll back.
- Uninstall removes the program and service, and asks separately about settings.
  It never deletes media.

### 4. Phone access

- Add a second listener for phones that never grants management access. Proxies
  on the seedbox make every request look local, so the main listener must not be
  exposed.
- Put HTTPS in front using the provider's proxy or the user's own domain. Support
  a path prefix, since the web UI currently expects to live at `/`.
- Limit failed sign-ins per phone rather than per proxy.

This stage does not depend on stage 3 and can come first.

## Release checks

1. Test a shared seedbox with user services, one without them, and a plain VPS.
   Include one that blocks SSH forwarding.
2. Confirm server mode starts no local engine and writes no media to the PC.
3. Test a wrong password, changed fingerprint, revoked key, taken port, full
   disk, missing folder, stopped Prowlarr and dropped connection.
4. Confirm only the chosen torrent ports are reachable from outside.
5. Run the existing Rust, desktop and browser tests. Local mode must not change.

## Still open

- Whether phone access moves ahead of one-step setup
- Which providers to test first
