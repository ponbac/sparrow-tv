use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sparrow_core::{RetryPolicyStore, SnapshotSource, SourceKind, SourceRetryState, StoreError};
use tokio::sync::Mutex;

use crate::config_store::{activate_private_file, read_private_file, sync_private_directory};

const RETRY_VERSION: u8 = 1;
const RETRY_FILE: &str = "refresh-retry-v1.json";
const RETRY_PENDING_FILE: &str = ".refresh-retry-v1.pending";
const MAX_RETRY_BYTES: u64 = 16 * 1024;
const MAX_RETRY_ENTRIES: usize = 8;

/// Crash-safe, private on-disk persistence for per-source retry deadlines and
/// consecutive failure counts. Keys are privacy-safe `SnapshotSource` hashes
/// (never storing source URLs, tokens, or credentials).
pub(crate) struct InstalledRetryPolicyStore {
    root: PathBuf,
    io_lock: Arc<Mutex<()>>,
}

impl InstalledRetryPolicyStore {
    pub(crate) fn new(private_root: PathBuf) -> Self {
        Self {
            root: private_root,
            io_lock: Arc::new(Mutex::new(())),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RetryFileDocument {
    version: u8,
    entries: Vec<RetryEntryRecord>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RetryEntryRecord {
    kind: String,
    source_key_hex: String,
    consecutive_failures: usize,
    next_attempt_at: Option<String>,
    #[serde(default)]
    explicit_retry_after: bool,
}

fn kind_tag(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::M3u => "m3u",
        SourceKind::Epg => "epg",
    }
}

fn source_key_hex(source: SnapshotSource) -> String {
    let mut out = String::with_capacity(64);
    for byte in source.key().as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn load_document(root: &Path) -> Vec<RetryEntryRecord> {
    let Ok(Some(bytes)) = read_private_file(&root.join(RETRY_FILE), MAX_RETRY_BYTES) else {
        return Vec::new();
    };
    let Ok(document) = serde_json::from_slice::<RetryFileDocument>(&bytes) else {
        return Vec::new();
    };
    if document.version != RETRY_VERSION || document.entries.len() > MAX_RETRY_ENTRIES {
        return Vec::new();
    }
    document.entries
}

fn save_document(root: &Path, entries: Vec<RetryEntryRecord>) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec(&RetryFileDocument {
        version: RETRY_VERSION,
        entries,
    })
    .map_err(|_| StoreError::Corrupt)?;
    if bytes.len() as u64 > MAX_RETRY_BYTES {
        return Err(StoreError::Corrupt);
    }
    let directory = activate_private_file(root, RETRY_FILE, RETRY_PENDING_FILE, &bytes)
        .map_err(|_| StoreError::Unavailable)?;
    sync_private_directory(&directory).map_err(|_| StoreError::Unavailable)
}

#[async_trait]
impl RetryPolicyStore for InstalledRetryPolicyStore {
    async fn load(&self, source: SnapshotSource) -> Result<Option<SourceRetryState>, StoreError> {
        let _guard = self.io_lock.lock().await;
        let root = self.root.clone();
        let kind = kind_tag(source.kind());
        let key_hex = source_key_hex(source);
        tokio::task::spawn_blocking(move || {
            let entries = load_document(&root);
            for entry in entries {
                if entry.kind == kind && entry.source_key_hex == key_hex {
                    let next_attempt_at = entry
                        .next_attempt_at
                        .as_deref()
                        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                        .map(|dt| dt.with_timezone(&Utc));
                    return Ok(Some(SourceRetryState {
                        consecutive_failures: entry.consecutive_failures,
                        next_attempt_at,
                        explicit_retry_after: entry.explicit_retry_after,
                    }));
                }
            }
            Ok(None)
        })
        .await
        .map_err(|_| StoreError::Unavailable)?
    }

    async fn save(
        &self,
        source: SnapshotSource,
        state: Option<SourceRetryState>,
    ) -> Result<(), StoreError> {
        let _guard = self.io_lock.lock().await;
        let root = self.root.clone();
        let kind = kind_tag(source.kind());
        let key_hex = source_key_hex(source);
        tokio::task::spawn_blocking(move || {
            let mut entries = load_document(&root);
            let before_len = entries.len();
            // Keep at most one active M3U and one active EPG record per
            // installed configuration, pruning any unrecognized entries.
            let mut seen_other = false;
            entries.retain(|entry| {
                if !matches!(entry.kind.as_str(), "m3u" | "epg") || entry.kind == kind {
                    return false;
                }
                if seen_other {
                    return false;
                }
                seen_other = true;
                true
            });
            let Some(state) = state else {
                if entries.len() == before_len {
                    return Ok(());
                }
                return save_document(&root, entries);
            };
            entries.push(RetryEntryRecord {
                kind: kind.to_owned(),
                source_key_hex: key_hex,
                consecutive_failures: state.consecutive_failures,
                next_attempt_at: state.next_attempt_at.map(|dt| dt.to_rfc3339()),
                explicit_retry_after: state.explicit_retry_after,
            });
            save_document(&root, entries)
        })
        .await
        .map_err(|_| StoreError::Unavailable)?
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use chrono::{TimeZone, Utc};
    use tempfile::TempDir;

    use super::*;

    #[tokio::test]
    async fn corrupt_retry_file_recovers_to_empty_and_saves_privately() {
        let dir = TempDir::new().unwrap();
        let private = dir.path().join("private-v1");
        crate::ensure_private_directory(&private).unwrap();
        fs::write(private.join(RETRY_FILE), b"not json").unwrap();
        fs::set_permissions(private.join(RETRY_FILE), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_document(&private).is_empty());

        let entries = vec![RetryEntryRecord {
            kind: "epg".to_owned(),
            source_key_hex: "aa".repeat(32),
            consecutive_failures: 2,
            next_attempt_at: Some(
                Utc.with_ymd_and_hms(2026, 8, 29, 19, 50, 0)
                    .unwrap()
                    .to_rfc3339(),
            ),
            explicit_retry_after: true,
        }];
        save_document(&private, entries).unwrap();
        let mode = fs::metadata(private.join(RETRY_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let reloaded = load_document(&private);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].kind, "epg");
        assert_eq!(reloaded[0].consecutive_failures, 2);
    }
}
