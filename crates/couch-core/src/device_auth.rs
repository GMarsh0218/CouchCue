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

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    pub device_id: String,
    pub label: String,
    pub created_at: String,
    pub last_seen_at: String,
}

struct Entry {
    record: DeviceRecord,
    hash: [u8; 32],
    last_write: Instant,
}

pub struct DeviceAuthStore {
    db: Mutex<Connection>,
    entries: Mutex<HashMap<String, Entry>>,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn valid_id(id: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(id)
        .is_ok_and(|bytes| bytes.len() == 16)
}

impl DeviceAuthStore {
    pub fn open(dir: &Path, digest: &[u8; 32]) -> rusqlite::Result<Self> {
        let mut db = Connection::open(dir.join("devices.sqlite3"))?;
        db.execute_batch("PRAGMA busy_timeout=5000;
            PRAGMA journal_mode=WAL;
            PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS device_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS paired_devices(device_id TEXT PRIMARY KEY,label TEXT NOT NULL,
                token_hash BLOB NOT NULL UNIQUE,created_at TEXT NOT NULL,last_seen_at TEXT NOT NULL);")?;
        let tx = db.transaction()?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT value FROM device_meta WHERE key='pairing_code_digest'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let digest = hex::encode(digest);
        if prior.as_ref() != Some(&digest) {
            tx.execute("DELETE FROM paired_devices", [])?;
            tx.execute(
                "INSERT OR REPLACE INTO device_meta VALUES ('pairing_code_digest',?1)",
                [digest],
            )?;
        }
        let entries = tx
            .prepare(
                "SELECT device_id,label,token_hash,created_at,last_seen_at FROM paired_devices",
            )?
            .query_map([], |r| {
                let record = DeviceRecord {
                    device_id: r.get(0)?,
                    label: r.get(1)?,
                    created_at: r.get(3)?,
                    last_seen_at: r.get(4)?,
                };
                Ok((
                    record.device_id.clone(),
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

    pub fn list(&self) -> Vec<DeviceRecord> {
        let mut items: Vec<_> = self
            .entries
            .lock()
            .values()
            .map(|e| e.record.clone())
            .collect();
        items.sort_by(|a, b| b.last_seen_at.cmp(&a.last_seen_at));
        items
    }

    pub fn pair(&self, label: &str) -> Result<(DeviceRecord, String), String> {
        // Serialize mutations with the DB lock. Authentication never waits on disk.
        let db = self.db.lock();
        if self.entries.lock().len() >= 50 {
            return Err(
                "Revoke a paired device in Settings on the computer before adding another.".into(),
            );
        }
        let cleaned: String = label.chars().filter(|c| !c.is_control()).collect();
        let label: String = cleaned.trim().chars().take(60).collect();
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let created_at = now();
        let record = DeviceRecord {
            device_id: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>()),
            label: if label.is_empty() {
                "Paired device".into()
            } else {
                label.trim_end().into()
            },
            last_seen_at: created_at.clone(),
            created_at,
        };
        db.execute(
            "INSERT INTO paired_devices VALUES (?1,?2,?3,?4,?4)",
            params![record.device_id, record.label, hash, record.created_at],
        )
        .map_err(|_| "Could not remember this device.")?;
        self.entries.lock().insert(
            record.device_id.clone(),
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
        db.execute("DELETE FROM paired_devices WHERE device_id=?1", [id])?;
        self.entries.lock().remove(id);
        Ok(())
    }

    pub fn verify(self: &Arc<Self>, token: &[u8]) -> Option<DeviceRecord> {
        let hash: [u8; 32] = Sha256::digest(token).into();
        let mut entries = self.entries.lock();
        let entry = entries
            .values_mut()
            .find(|e| bool::from(e.hash.ct_eq(&hash)))?;
        entry.record.last_seen_at = now();
        if entry.last_write.elapsed() >= Duration::from_secs(60) {
            entry.last_write = Instant::now();
            let store = self.clone();
            let record = entry.record.clone();
            tokio::task::spawn_blocking(move || {
                let _ = store.db.lock().execute(
                    "UPDATE paired_devices SET last_seen_at=max(last_seen_at,?1) WHERE device_id=?2",
                    params![record.last_seen_at, record.device_id],
                );
            });
        }
        Some(entry.record.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_devices_and_sanitizes_labels() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceAuthStore::open(dir.path(), &[0; 32]).unwrap();
        let (first, _) = store.pair("  \n ").unwrap();
        assert_eq!(first.label, "Paired device");
        for _ in 1..50 {
            let (record, _) = store.pair(&"猫".repeat(61)).unwrap();
            assert_eq!(record.label.chars().count(), 60);
            assert!(valid_id(&record.device_id));
        }
        assert!(store.pair("Overflow").is_err());
        store.revoke(&first.device_id).unwrap();
        assert!(store.pair("Replacement").is_ok());
    }
}
