use super::*;
use crate::server::{AppBackend, RunningServer, ServerOptions};
use sha1::{Digest, Sha1};
use std::{fs, path::Path};
use tokio::{
    io::AsyncWriteExt,
    time::{sleep, timeout},
};

const FAIL_UPDATE: &str = "CREATE TRIGGER fail_update BEFORE UPDATE ON torrents
    BEGIN SELECT RAISE(ABORT, 'update failed'); END;";

fn source(name: &[u8]) -> ResolvedTorrentSource {
    let mut bytes = format!("d4:infod6:lengthi4e4:name{}:", name.len()).into_bytes();
    bytes.extend(name);
    bytes.extend(b"12:piece lengthi16384e6:pieces20:");
    bytes.extend(Sha1::digest(b"data"));
    bytes.extend(b"ee");
    ResolvedTorrentSource {
        torrent_bytes: Some(bytes),
        magnet_uri: None,
        hash: None,
        expected_hashes: HashMap::new(),
        title: None,
        poster: None,
    }
}

async fn isolated(root: &Path, mode: &str) -> Arc<TorrentEngine> {
    let settings = DownloadOptions {
        download_folder: root.join("downloads").to_string_lossy().into_owned(),
        seeding_mode: mode.into(),
        ..Default::default()
    };
    TorrentEngine::start_with_config(root, settings, EngineConfig::isolated())
        .await
        .unwrap()
}

async fn completed(engine: &Arc<TorrentEngine>, root: &Path) -> (String, PathBuf) {
    let src = source(b"done.bin");
    let meta = parse_torrent_bytes(src.torrent_bytes.as_ref().unwrap()).unwrap();
    let id = &meta.hashes["v1"];
    let dir = root.join("downloads/.couchcue-staging").join(id);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("done.bin");
    fs::write(&file, b"data").unwrap();
    engine.add(src, "movie").await.unwrap();
    timeout(Duration::from_secs(5), async {
        while !engine.list_torrents(1, 0).unwrap().items[0].is_finished {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("could not verify local payload");
    (id.clone(), file)
}

async fn initialized(engine: &TorrentEngine) -> bool {
    let handle = engine.session().with_torrents(|it| {
        let handle = it.next().unwrap().1.clone();
        assert!(it.next().is_none());
        handle
    });
    timeout(Duration::from_secs(5), handle.wait_until_initialized())
        .await
        .unwrap()
        .unwrap();
    handle.stats().finished
}

#[tokio::test]
async fn restart_uses_verified_pieces_but_recovery_and_readd_recheck() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = isolated(root, "unlimited").await;
    let (id, file) = completed(&engine, root).await;
    engine.pause(&id).await.unwrap();
    engine.close().await;
    let db = Connection::open(root.join("torrents.sqlite3")).unwrap();
    // Simulate a conservative checkpoint taken before the last piece arrived.
    // Only a full check can discover the valid unclaimed piece on disk.
    assert_eq!(
        db.execute(
            "UPDATE torrents SET record=json_set(record, '$.fastresume.pieces', '00')
             WHERE json_extract(record, '$.fastresume.pieces')='80'",
            [],
        )
        .unwrap(),
        1
    );
    let restarted = isolated(root, "unlimited").await;
    assert!(!initialized(&restarted).await);
    assert_eq!(fs::read(&file).unwrap(), b"data");
    restarted.close().await;

    db.execute(
        "UPDATE torrents SET record=json_set(record, '$.recovery_recheck', json('true'))",
        [],
    )
    .unwrap();
    let recovered = isolated(root, "unlimited").await;
    assert!(initialized(&recovered).await);
    let dest = root.join("moved");
    fs::create_dir(&dest).unwrap();
    recovered
        .relocate(&id, dest.to_str().unwrap())
        .await
        .unwrap();
    let dest = resolve_clean_path(&dest).unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let row = recovered.list_torrents(1, 0).unwrap().items.remove(0);
            if row.is_finished && !row.moving && Path::new(&row.download_location) == dest {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(!file.exists());
    let file = dest.join("done.bin");
    // Inspect the move checkpoint before shutdown replaces it.
    let cached: String = db
        .query_row(
            "SELECT json_extract(record, '$.fastresume.path') FROM torrents",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(Path::new(&cached), dest);
    recovered.remove(&id, false).await.unwrap();
    assert_eq!(recovered.session().with_torrents(|it| it.count()), 0);
    // Tamper with the kept payload (same length) and leave a stale complete bitmap
    // to prove re-adding invalidates session bitmaps and rechecks disk.
    fs::write(&file, b"xxxx").unwrap();
    let bitv = recovered.session_dir().join(format!("{id}.bitv"));
    fs::write(&bitv, [0x80]).unwrap();
    recovered.add(source(b"done.bin"), "movie").await.unwrap();
    assert!(!initialized(&recovered).await);

    // Restoring valid bytes with a stale empty bitmap must also recheck disk.
    recovered.remove(&id, false).await.unwrap();
    assert_eq!(recovered.session().with_torrents(|it| it.count()), 0);
    fs::write(&file, b"data").unwrap();
    fs::write(&bitv, [0x00]).unwrap();
    recovered.add(source(b"done.bin"), "movie").await.unwrap();
    assert!(initialized(&recovered).await);
    recovered.remove(&id, true).await.unwrap();
    recovered.close().await;
    let empty = isolated(root, "unlimited").await;
    assert_eq!(empty.session().with_torrents(|it| it.count()), 0);
    assert!(!file.exists());
    empty.close().await;
}

#[tokio::test]
async fn changed_folder_and_malformed_snapshot_fall_back_to_disk() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = isolated(root, "unlimited").await;
    let (id, file) = completed(&engine, root).await;
    engine.pause(&id).await.unwrap();
    engine.close().await;

    // Rename preserves size and mtime, so only the path distinguishes this copy.
    let dest = root.join("elsewhere");
    fs::create_dir(&dest).unwrap();
    fs::rename(file, dest.join("done.bin")).unwrap();
    let db = Connection::open(root.join("torrents.sqlite3")).unwrap();
    db.execute(
        "UPDATE torrents SET record=json_set(record, '$.path', ?1, '$.destination', ?1,
         '$.fastresume.pieces', '00')",
        [dest.to_str().unwrap()],
    )
    .unwrap();
    let moved = isolated(root, "unlimited").await;
    assert!(initialized(&moved).await);
    moved.close().await;

    db.execute(
        "UPDATE torrents SET record=json_set(record, '$.fastresume', 'invalid')",
        [],
    )
    .unwrap();
    let restarted = isolated(root, "unlimited").await;
    assert!(initialized(&restarted).await);
    assert_eq!(
        restarted.list_torrents(1, 0).unwrap().items[0].torrent_id,
        id
    );
    restarted.close().await;
}

#[tokio::test]
async fn interrupted_move_preserves_both_copies_until_folder_selection() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = isolated(root, "unlimited").await;
    let (id, source) = completed(&engine, root).await;
    engine.close().await;
    drop(engine);

    // The manifest expects four bytes. Opening the source would truncate it.
    let destination = root.join("movies");
    fs::create_dir(&destination).unwrap();
    let target = destination.join("done.bin");
    fs::write(&source, b"ORIGINAL").unwrap();
    fs::write(&target, b"data").unwrap();
    {
        let db = Connection::open(root.join("torrents.sqlite3")).unwrap();
        db.execute(
            "UPDATE torrents SET record=json_set(record, '$.moving_to', ?1, '$.destination', ?1)
             WHERE id=?2",
            rusqlite::params![destination.to_str().unwrap(), id],
        )
        .unwrap();
    }

    // Cover both the interrupted move and the saved conflict on the next launch.
    for launch in 1..=2 {
        let engine = isolated(root, "unlimited").await;
        let row = engine.list_torrents(1, 0).unwrap().items.remove(0);
        assert_eq!(row.pause_reason, "storage_error");
        assert!(engine.resume(&id).await.is_err());
        assert_eq!(engine.session().with_torrents(|it| it.count()), 0);
        assert_eq!(fs::read(&source).unwrap(), b"ORIGINAL");
        assert_eq!(fs::read(&target).unwrap(), b"data");
        if launch == 2 {
            engine.recover_storage(&id, "destination").await.unwrap();
            let handle = engine
                .session()
                .with_torrents(|it| it.next().unwrap().1.clone());
            timeout(Duration::from_secs(5), handle.wait_until_initialized())
                .await
                .unwrap()
                .unwrap();
            let row = engine.list_torrents(1, 0).unwrap().items.remove(0);
            assert_eq!(PathBuf::from(row.download_location), destination);
            assert_eq!(row.pause_reason, "manual");
            assert!(row.is_finished);
            assert_eq!(fs::read(&source).unwrap(), b"ORIGINAL");
            assert_eq!(fs::read(&target).unwrap(), b"data");
        }
        engine.close().await;
    }
}

#[tokio::test]
async fn stop_sharing_survives_sqlite_write_failure() {
    let tmp = TempDir::new().unwrap();
    let engine = isolated(tmp.path(), "stop").await;
    let db = Connection::open(tmp.path().join("torrents.sqlite3")).unwrap();
    db.execute_batch(FAIL_UPDATE).unwrap();
    let (id, _) = completed(&engine, tmp.path()).await;

    timeout(Duration::from_secs(5), async {
        while !engine
            .session()
            .with_torrents(|it| it.next().unwrap().1.is_paused())
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the native session must stop even when SQLite rejects the pause");
    let row = engine.list_torrents(1, 0).unwrap().items.remove(0);
    assert_eq!(row.pause_reason, "seeding_stopped");
    db.execute_batch("DROP TRIGGER fail_update").unwrap();
    engine.close().await;
    let saved: String = db
        .query_row("SELECT record FROM torrents WHERE id=?1", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&saved).unwrap()["pause_reason"],
        "seeding_stopped"
    );
}

#[tokio::test]
async fn rejected_settings_leave_native_limits_pauses_and_destination_unchanged() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let original = root.join("downloads");
    let rejected = root.join("other");
    fs::create_dir_all(&original).unwrap();
    fs::create_dir_all(&rejected).unwrap();
    let inbox = Connection::open(root.join("inbox.sqlite3")).unwrap();
    inbox
        .execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
        INSERT INTO settings VALUES ('seedingMode', 'stop');",
        )
        .unwrap();
    inbox
        .execute(
            "INSERT INTO settings VALUES ('downloadFolder', ?1)",
            [original.to_str().unwrap()],
        )
        .unwrap();
    drop(inbox);
    let app = AppBackend::initialize(&ServerOptions {
        data_dir: Some(root.to_path_buf()),
        pairing_code: Some("test".into()),
        isolated_torrent_engine: true,
        ..ServerOptions::for_root(root.to_path_buf())
    })
    .await
    .unwrap();
    let engine = app.require_engine().unwrap();
    completed(engine, root).await;
    timeout(Duration::from_secs(5), async {
        while engine.list_torrents(1, 0).unwrap().items[0].pause_reason != "seeding_stopped" {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let db = Connection::open(root.join("torrents.sqlite3")).unwrap();
    db.execute_batch(FAIL_UPDATE).unwrap();
    let old_options = app.download_options();
    let old_limits = engine.session().ratelimits.get_config();
    let changes = json!({
        "downloadFolder": rejected, "downloadLimitKiB": 500, "uploadLimitKiB": 100,
        "seedingMode": "unlimited", "maxDownloads": 1
    });
    assert!(
        app.save_options(changes.as_object().unwrap())
            .await
            .is_err()
    );
    db.execute_batch("DROP TRIGGER fail_update").unwrap();
    assert_eq!(app.download_options(), old_options);
    let inbox = Connection::open(&app.inbox_db_path).unwrap();
    let folder: String = inbox
        .query_row(
            "SELECT value FROM settings WHERE key='downloadFolder'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(folder, old_options.download_folder);
    assert_eq!(engine.session().ratelimits.get_config(), old_limits);
    assert!(
        engine
            .session()
            .with_torrents(|it| it.next().unwrap().1.is_paused())
    );

    let ack = engine.add(source(b"next.bin"), "movie").await.unwrap();
    let rows = engine.list_torrents(10, 0).unwrap().items;
    let added = rows
        .iter()
        .find(|r| r.torrent_id == ack.torrent_id)
        .unwrap();
    let expected_root = resolve_clean_path(&original).unwrap();
    assert!(Path::new(&added.download_location).starts_with(&expected_root));
    app.save_options(changes.as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(
        engine.session().ratelimits.get_upload_bps().unwrap().get(),
        100 * 1024
    );
    assert!(
        engine.list_torrents(1, 0).unwrap().items[0]
            .pause_reason
            .is_empty()
    );
    app.shutdown().await;
}

#[tokio::test]
async fn legacy_filenames_match_storage_for_move_and_delete() {
    let tmp = TempDir::new().unwrap();
    let engine = isolated(tmp.path(), "unlimited").await;
    let src = source(b"caf\xe9.bin");
    let meta = parse_torrent_bytes(src.torrent_bytes.as_ref().unwrap()).unwrap();
    let dir = tmp
        .path()
        .join("downloads/.couchcue-staging")
        .join(&meta.hashes["v1"]);
    fs::create_dir_all(&dir).unwrap();
    let name = "caf\u{e9}.bin";
    let unrelated = dir.join("caf\u{fffd}.bin");
    fs::write(&unrelated, b"other").unwrap();
    fs::write(dir.join(name), b"data").unwrap();
    let id = engine.add(src, "movie").await.unwrap().torrent_id;
    let dest = tmp.path().join("movies");
    fs::create_dir(&dest).unwrap();
    engine.relocate(&id, dest.to_str().unwrap()).await.unwrap();
    let dest = resolve_clean_path(&dest).unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let row = engine.list_torrents(1, 0).unwrap().items.remove(0);
            if row.is_finished && !row.moving && Path::new(&row.download_location) == dest {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fs::read(dest.join(name)).unwrap(), b"data");
    engine.remove(&id, true).await.unwrap();
    assert!(!dest.join(name).exists());
    assert_eq!(fs::read(unrelated).unwrap(), b"other");
    engine.close().await;

    let multi = b"d4:infod5:filesld6:lengthi4e4:pathl8:caf\xe9.bineee4:name4:show12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    assert_eq!(
        parse_torrent_bytes(multi).unwrap().relative_files,
        [PathBuf::from("show").join(name)]
    );
}

#[tokio::test]
async fn unresolved_magnet_does_not_forget_kept_data_on_delete() {
    let tmp = TempDir::new().unwrap();
    let engine = isolated(tmp.path(), "unlimited").await;
    let (id, file) = completed(&engine, tmp.path()).await;
    engine.remove(&id, false).await.unwrap();
    let magnet = ResolvedTorrentSource {
        torrent_bytes: None,
        magnet_uri: Some(format!("magnet:?xt=urn:btih:{id}")),
        hash: None,
        expected_hashes: HashMap::new(),
        title: None,
        poster: None,
    };
    engine.add(magnet, "movie").await.unwrap();
    engine.pause(&id).await.unwrap();
    let err = engine.remove(&id, true).await.unwrap_err();
    assert!(err.0.contains("metadata"));
    assert_eq!(engine.list_torrents(1, 0).unwrap().total, 1);
    assert_eq!(fs::read(&file).unwrap(), b"data");
    engine.remove(&id, false).await.unwrap();
    engine.add(source(b"done.bin"), "movie").await.unwrap();
    engine.remove(&id, true).await.unwrap();
    assert!(!file.exists());
    engine.close().await;
}

#[tokio::test]
async fn failed_registry_delete_does_not_recreate_files_on_restart() {
    let tmp = TempDir::new().unwrap();
    let engine = isolated(tmp.path(), "unlimited").await;
    let (id, file) = completed(&engine, tmp.path()).await;
    let db = Connection::open(tmp.path().join("torrents.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_delete BEFORE DELETE ON torrents
        BEGIN SELECT RAISE(ABORT, 'delete failed'); END;",
    )
    .unwrap();
    assert!(engine.remove(&id, true).await.is_err());
    assert!(!file.exists());
    db.execute_batch("DROP TRIGGER fail_delete").unwrap();
    engine.close().await;

    let restarted = isolated(tmp.path(), "unlimited").await;
    assert_eq!(restarted.session().with_torrents(|it| it.count()), 0);
    assert!(!file.exists());
    assert_eq!(
        restarted.list_torrents(1, 0).unwrap().items[0].state,
        "Error"
    );
    restarted.remove(&id, true).await.unwrap();
    assert_eq!(restarted.list_torrents(1, 0).unwrap().total, 0);
    restarted.close().await;
}

#[tokio::test]
async fn failed_retry_preserves_error_and_retry_action() {
    let tmp = TempDir::new().unwrap();
    // Simulate an invalid source persisted by an earlier version.
    let db = Connection::open(tmp.path().join("torrents.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE torrents (id TEXT PRIMARY KEY, record TEXT NOT NULL, source BLOB)",
    )
    .unwrap();
    let id = "a".repeat(40);
    let bytes = b"d4:infod6:lengthi4e4:name7:bad.binee";
    db.execute(
        "INSERT INTO torrents VALUES (?1, ?2, ?3)",
        rusqlite::params![id, r#"{"error":"Add failed"}"#, bytes.as_slice()],
    )
    .unwrap();
    let engine = isolated(tmp.path(), "unlimited").await;
    for _ in 0..2 {
        assert!(engine.resume(&id).await.is_err());
        let row = engine.list_torrents(1, 0).unwrap().items.remove(0);
        assert_eq!(row.state, "Error");
        assert_eq!(row.action.as_deref(), Some("retry"));
        assert!(!row.error.is_empty());
        let saved: String = db
            .query_row("SELECT record FROM torrents WHERE id=?1", [&id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&saved).unwrap()["error"],
            row.error
        );
        assert_eq!(engine.session().with_torrents(|it| it.count()), 0);
    }
    engine.close().await;
}

#[tokio::test]
async fn restart_clears_an_error_once_the_torrent_is_restored() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = isolated(root, "unlimited").await;
    let (id, file) = completed(&engine, root).await;
    engine.close().await;
    let db = Connection::open(root.join("torrents.sqlite3")).unwrap();
    let set_path = |path: &Path| {
        db.execute(
            "UPDATE torrents SET record=json_set(record, '$.path', ?1)",
            [path.to_str().unwrap()],
        )
        .unwrap();
    };
    let saved: String = db
        .query_row(
            "SELECT json_extract(record, '$.path') FROM torrents",
            [],
            |r| r.get(0),
        )
        .unwrap();

    // Stands in for a drive that was not connected at startup.
    let blocker = root.join("not-a-folder");
    fs::write(&blocker, b"").unwrap();
    set_path(&blocker.join("missing"));
    let offline = isolated(root, "unlimited").await;
    let row = offline.list_torrents(1, 0).unwrap().items.remove(0);
    assert_eq!(row.state, "Error");
    assert!(row.error.starts_with("Recovery failed:"), "{}", row.error);
    offline.close().await;

    set_path(Path::new(&saved));
    let online = isolated(root, "unlimited").await;
    assert!(initialized(&online).await);
    let row = online.list_torrents(1, 0).unwrap().items.remove(0);
    assert_eq!((row.state.as_str(), row.error.as_str()), ("Seeding", ""));
    online.close().await;

    // A failed deletion still needs the user's decision after any number of restarts.
    db.execute(
        "UPDATE torrents SET record=json_set(record, '$.deletion_pending', json('true'))",
        [],
    )
    .unwrap();
    for _ in 0..2 {
        let engine = isolated(root, "unlimited").await;
        let row = engine.list_torrents(1, 0).unwrap().items.remove(0);
        assert_eq!(row.torrent_id, id);
        assert!(row.error.starts_with("Deletion was interrupted."));
        engine.close().await;
    }
    assert!(file.exists());
}

/// Sends a download action, then closes the connection while its first database write is blocked.
async fn disconnect_during(
    server: &RunningServer,
    db: &Connection,
    path: &str,
    body: Value,
    started: impl Fn() -> bool,
) {
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut client = tokio::net::TcpStream::connect(("127.0.0.1", server.port))
        .await
        .unwrap();
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
         X-Pairing-Code: Leave123\r\nContent-Length: {}\r\n\r\n{body}",
        server.port,
        body.len()
    );
    client.write_all(request.as_bytes()).await.unwrap();
    timeout(Duration::from_secs(3), async {
        while !started() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("action did not start");
    drop(client);
    // Let the server notice the closed connection before the write can finish.
    sleep(Duration::from_millis(200)).await;
    db.execute_batch("ROLLBACK").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn client_disconnect_does_not_strand_a_move_or_deletion() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let server = RunningServer::start(ServerOptions {
        root: root.to_path_buf(),
        data_dir: Some(root.to_path_buf()),
        dist_dir: None,
        bind_host: "127.0.0.1".into(),
        port: 0,
        pairing_code: Some("Leave123".into()),
        phone_host: None,
        phone_host_detector: None,
        start_torrent_engine: true,
        isolated_torrent_engine: true,
        discover_media_libraries: false,
    })
    .await
    .unwrap();
    let engine = Arc::clone(server.backend.engine.as_ref().unwrap());
    engine
        .update_settings(DownloadOptions {
            download_folder: root.join("downloads").to_string_lossy().into_owned(),
            seeding_mode: "unlimited".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let (id, file) = completed(&engine, root).await;
    let dest = root.join("moved");
    fs::create_dir(&dest).unwrap();
    let db = Connection::open(root.join("torrents.sqlite3")).unwrap();
    let list = || engine.list_torrents(1, 0).unwrap().items;

    disconnect_during(
        &server,
        &db,
        "/api/downloads/move",
        json!({"torrentId": id, "folder": "custom", "destination": dest}),
        || list()[0].moving,
    )
    .await;
    timeout(Duration::from_secs(5), async {
        while list()[0].moving || !list()[0].is_finished {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("move was stranded");
    assert!(!file.exists() && dest.join("done.bin").exists());

    disconnect_during(
        &server,
        &db,
        "/api/downloads/remove",
        json!({"torrentId": id, "deleteFiles": true}),
        || list()[0].deletion_pending,
    )
    .await;
    timeout(Duration::from_secs(5), async {
        while !list().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("deletion was stranded");
    assert!(!dest.join("done.bin").exists());
    drop(db);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_list_responds_while_move_destination_is_checked() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = isolated(root, "unlimited").await;
    let (id, file) = completed(&engine, root).await;
    let dest = root.join("moved");
    fs::create_dir(&dest).unwrap();

    // Stands in for a slow drive: the checks do not finish until released.
    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    engine.on_next_move_check(move || {
        let _ = entered_tx.send(());
        // Bounded, so a regression fails this test instead of hanging it.
        let _ = released.recv_timeout(Duration::from_secs(10));
    });
    let relocate = tokio::spawn({
        let (engine, id, dest) = (Arc::clone(&engine), id.clone(), dest.clone());
        async move { engine.relocate(&id, dest.to_str().unwrap()).await }
    });
    timeout(Duration::from_secs(5), entered)
        .await
        .expect("destination checks did not start")
        .unwrap();

    let list = tokio::task::spawn_blocking({
        let engine = Arc::clone(&engine);
        move || engine.list_torrents(1, 0).unwrap()
    });
    let row = timeout(Duration::from_secs(5), list)
        .await
        .expect("list_torrents waited for the destination checks")
        .unwrap()
        .items
        .remove(0);
    assert!(!row.moving && !relocate.is_finished());

    release.send(()).unwrap();
    relocate.await.unwrap().unwrap();
    timeout(Duration::from_secs(5), async {
        while engine.list_torrents(1, 0).unwrap().items[0].moving {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("move did not finish");
    assert!(!file.exists() && dest.join("done.bin").exists());
    engine.close().await;
}
