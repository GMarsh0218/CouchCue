use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{SecondsFormat, Utc};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestInviteRecord {
    pub invite_id: String,
    pub label: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
}

struct Entry {
    record: GuestInviteRecord,
    hash: [u8; 32],
    last_write: Instant,
}

pub struct GuestInviteStore {
    db: Mutex<Connection>,
    entries: Mutex<HashMap<String, Entry>>,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub use crate::device_auth::valid_id;

impl GuestInviteStore {
    pub fn open(dir: &Path, digest: &[u8; 32]) -> rusqlite::Result<Self> {
        let mut db = Connection::open(dir.join("devices.sqlite3"))?;
        db.execute_batch(
            "PRAGMA busy_timeout=5000;
            PRAGMA journal_mode=WAL;
            PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS device_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS guest_invites(invite_id TEXT PRIMARY KEY,label TEXT NOT NULL,
                token_hash BLOB NOT NULL UNIQUE,created_at TEXT NOT NULL,last_seen_at TEXT);",
        )?;
        // Reserve the write lock before reading the digest. A last-seen update from
        // a previous server instance may still be finishing during a restart.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.query_row(
            "SELECT `notnull` FROM pragma_table_info('guest_invites') WHERE name='last_seen_at'",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            tx.execute_batch(
                "ALTER TABLE guest_invites RENAME TO old_guest_invites;
                CREATE TABLE guest_invites(invite_id TEXT PRIMARY KEY,label TEXT NOT NULL,
                    token_hash BLOB NOT NULL UNIQUE,created_at TEXT NOT NULL,last_seen_at TEXT);
                INSERT INTO guest_invites SELECT invite_id,label,token_hash,created_at,
                    NULLIF(last_seen_at,created_at) FROM old_guest_invites;
                DROP TABLE old_guest_invites;",
            )?;
        }
        let prior: Option<String> = tx
            .query_row(
                "SELECT value FROM device_meta WHERE key='guest_pairing_code_digest'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let digest = hex::encode(digest);
        if prior.as_ref() != Some(&digest) {
            if prior.is_some() {
                tx.execute("DELETE FROM guest_invites", [])?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO device_meta VALUES ('guest_pairing_code_digest',?1)",
                [digest],
            )?;
        }
        let entries = tx
            .prepare(
                "SELECT invite_id,label,token_hash,created_at,last_seen_at FROM guest_invites",
            )?
            .query_map([], |r| {
                let record = GuestInviteRecord {
                    invite_id: r.get(0)?,
                    label: r.get(1)?,
                    created_at: r.get(3)?,
                    last_seen_at: r.get(4)?,
                };
                Ok((
                    record.invite_id.clone(),
                    Entry {
                        record,
                        hash: r.get(2)?,
                        last_write: Instant::now() - Duration::from_secs(60),
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(Self {
            db: Mutex::new(db),
            entries: Mutex::new(entries),
        })
    }

    pub fn list(&self) -> Vec<GuestInviteRecord> {
        let mut items: Vec<_> = self
            .entries
            .lock()
            .values()
            .map(|e| e.record.clone())
            .collect();
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        items
    }

    pub fn create(&self, label: &str) -> Result<(GuestInviteRecord, String), String> {
        // Serialize mutations with the DB lock. Release the entries lock before writing last-seen timestamps.
        let db = self.db.lock();
        if self.entries.lock().len() >= 50 {
            return Err(
                "Revoke a suggestion link in Settings on the computer before adding another."
                    .into(),
            );
        }
        let cleaned: String = label.chars().filter(|c| !c.is_control()).collect();
        let label: String = cleaned.trim().chars().take(60).collect();
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let created_at = now();
        let record = GuestInviteRecord {
            invite_id: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>()),
            label: if label.is_empty() {
                "Guest link".into()
            } else {
                label.trim_end().into()
            },
            last_seen_at: None,
            created_at,
        };
        db.execute(
            "INSERT INTO guest_invites VALUES (?1,?2,?3,?4,NULL)",
            params![record.invite_id, record.label, hash, record.created_at],
        )
        .map_err(|_| "Could not create the suggestion link.")?;
        self.entries.lock().insert(
            record.invite_id.clone(),
            Entry {
                record: record.clone(),
                hash,
                last_write: Instant::now(),
            },
        );
        Ok((record, token))
    }

    pub fn revoke(&self, id: &str) -> rusqlite::Result<()> {
        let db = self.db.lock();
        db.execute("DELETE FROM guest_invites WHERE invite_id=?1", [id])?;
        self.entries.lock().remove(id);
        Ok(())
    }

    pub fn verify(self: &Arc<Self>, token: &[u8]) -> Option<GuestInviteRecord> {
        self.verify_inner(token).0
    }

    fn verify_inner(
        self: &Arc<Self>,
        token: &[u8],
    ) -> (
        Option<GuestInviteRecord>,
        Option<tokio::task::JoinHandle<()>>,
    ) {
        let hash: [u8; 32] = Sha256::digest(token).into();
        let mut entries = self.entries.lock();
        let Some(entry) = entries
            .values_mut()
            .find(|e| bool::from(e.hash.ct_eq(&hash)))
        else {
            return (None, None);
        };
        let first = entry.record.last_seen_at.is_none();
        entry.record.last_seen_at = Some(now());
        let record = entry.record.clone();
        let handle = if first || entry.last_write.elapsed() >= Duration::from_secs(60) {
            entry.last_write = Instant::now();
            drop(entries);
            let store = self.clone();
            let update = record.clone();
            Some(tokio::task::spawn_blocking(move || {
                let _ = store.db.lock().execute(
                    "UPDATE guest_invites SET last_seen_at=?1 WHERE invite_id=?2
                     AND (last_seen_at IS NULL OR last_seen_at < ?1)",
                    params![update.last_seen_at, update.invite_id],
                );
            }))
        } else {
            None
        };
        (Some(record), handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_required_last_seen_without_losing_invites() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("devices.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE guest_invites(invite_id TEXT PRIMARY KEY,label TEXT NOT NULL,
            token_hash BLOB NOT NULL UNIQUE,created_at TEXT NOT NULL,last_seen_at TEXT NOT NULL);
            INSERT INTO guest_invites VALUES ('a','Unused',zeroblob(32),'start','start'),
                ('b','Used',randomblob(32),'start','later');",
        )
        .unwrap();
        drop(db);
        let store = GuestInviteStore::open(dir.path(), &[0; 32]).unwrap();
        let entries = store.entries.lock();
        assert_eq!(entries["a"].record.last_seen_at, None);
        assert_eq!(entries["b"].record.last_seen_at.as_deref(), Some("later"));
        drop(entries);
        assert!(store.create("New").unwrap().0.last_seen_at.is_none());
    }

    #[test]
    fn caps_active_links_and_sanitizes_labels() {
        let dir = tempfile::tempdir().unwrap();
        let store = GuestInviteStore::open(dir.path(), &[0; 32]).unwrap();
        let (first, token) = store.create(" \n\t ").unwrap();
        assert_eq!(first.label, "Guest link");
        assert!(valid_id(&first.invite_id));
        assert!(!valid_id(&token));
        assert!(!valid_id("bad-id"));
        assert_eq!(URL_SAFE_NO_PAD.decode(token).unwrap().len(), 32);
        let label = format!("  A\nB{} X", "\u{732b}".repeat(57));
        for _ in 1..50 {
            let (record, _) = store.create(&label).unwrap();
            assert_eq!(record.label, format!("AB{}", "\u{732b}".repeat(57)));
        }
        assert_eq!(
            store.create("Overflow").unwrap_err(),
            "Revoke a suggestion link in Settings on the computer before adding another."
        );
        store.revoke(&first.invite_id).unwrap();
        store.create("Replacement").unwrap();
        assert_eq!(store.list().len(), 50);
    }

    #[tokio::test]
    async fn verifies_persisted_hashes_and_invalidates_revoked_and_rotated_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let open = |digest| Arc::new(GuestInviteStore::open(dir.path(), &[digest; 32]).unwrap());
        let store = open(1);
        let (link, token) = store.create("Family").unwrap();
        assert_eq!(
            serde_json::to_value(&link).unwrap()["lastSeenAt"],
            serde_json::Value::Null
        );
        let hash: Vec<u8> = store
            .db
            .lock()
            .query_row("SELECT token_hash FROM guest_invites", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hash, Sha256::digest(token.as_bytes()).as_slice());
        assert!(store.verify(b"invalid").is_none());
        // A first migration without guest metadata must preserve existing links.
        store
            .db
            .lock()
            .execute(
                "DELETE FROM device_meta WHERE key='guest_pairing_code_digest'",
                [],
            )
            .unwrap();
        drop(store);
        let store = open(1);
        let (verified, persisted) = store.verify_inner(token.as_bytes());
        assert_eq!(verified.unwrap().invite_id, link.invite_id);
        persisted.unwrap().await.unwrap();
        assert!(open(1).list()[0].last_seen_at.is_some());
        store.revoke(&link.invite_id).unwrap();
        assert!(store.verify(token.as_bytes()).is_none());
        let (_, other) = store.create("Another").unwrap();
        drop(store);
        let store = open(1);
        assert!(store.verify(token.as_bytes()).is_none());
        assert!(store.verify(other.as_bytes()).is_some());
        drop(store);
        let rotated = open(2);
        assert!(rotated.list().is_empty());
        assert!(rotated.verify(other.as_bytes()).is_none());
        assert!(open(1).list().is_empty());
    }
}
