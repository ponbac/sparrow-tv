//! What this device keeps about sharing its Watch History with the owner's
//! Hub, beside the consent itself: its id there, and how far the Hub has
//! accounted for this device's records under the consent in force.
//!
//! Consent is not kept here. It is the [`SharingId`] in the Hub settings
//! record, which a Save of other settings replaces and a Remove deletes, so
//! nothing written here can turn sharing on, or keep it on for other
//! settings. A position names the consent it was made under, and one made
//! under another is no position: it is harmless, and nothing erases it.
//!
//! The file is private, mode 0600, like the Hub settings, and only the
//! Hub's owner reads and writes it (see `clippy.toml`). The records
//! themselves are never copied here: what is still to send is read from
//! Watch History.

use std::{
    fmt::{self, Debug, Formatter},
    path::Path,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    config_store::{
        ConfigurationStoreError, activate_private_file, read_private_file,
        remove_abandoned_pending, sync_private_directory,
    },
    hub_settings::Durability,
    watch_history::WatchRecordId,
};

const SYNC_FILE: &str = "hub-sync-v1.json";
const PENDING_FILE: &str = ".hub-sync-v1.pending";
const VERSION: u8 = 1;
const MAX_RECORD_BYTES: u64 = 1024;
/// The longest record: three UUIDs and the frame.
const LONGEST_RECORD: usize =
    r#"{"version":1,"deviceId":"","position":{"sharing":"","through":""}}"#.len() + 3 * 36;
const _: () = assert!(LONGEST_RECORD <= MAX_RECORD_BYTES as usize);

/// A lowercase hyphenated UUID, as each id here is written.
fn uuid(text: &str) -> bool {
    Uuid::try_parse(text).is_ok_and(|uuid| uuid.hyphenated().to_string() == text)
}

/// This installation's id on the owner's Hub, sent with each record it
/// shares: a random lowercase UUID, which is within the Hub's alphabet
/// (`A-Z a-z 0-9 . _ : -`, 1 to 64). It is made the first time it is
/// needed, when sharing is turned on or found on without one, and kept
/// after that, through a Remove and a new Hub too.
///
/// Two installations restored from one copy of the private directory share
/// one id. That is accepted: the id only tells the Hub which device sent a
/// record, and nothing this device does depends on it being unique.
///
/// It formats as `DeviceId(<private>)`.
#[derive(Clone, Eq, PartialEq)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn random() -> Self {
        Self(Uuid::new_v4().hyphenated().to_string())
    }

    fn parse(text: &str) -> Option<Self> {
        uuid(text).then(|| Self(text.to_owned()))
    }

    /// The id as a shared record carries it. Nothing else may show or log
    /// it.
    pub fn wire(&self) -> &str {
        &self.0
    }
}

impl Debug for DeviceId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("DeviceId(<private>)")
    }
}

/// The owner's consent to share this device's Watch History with the
/// saved Hub: a random id, made each time sharing is turned on and kept in
/// the Hub settings record beside the settings it was given for. Turning
/// sharing off and on again makes another, so nothing counted under the
/// first counts under the second. It formats as `SharingId(<private>)`.
#[derive(Clone, Eq, PartialEq)]
pub struct SharingId(String);

impl SharingId {
    pub fn random() -> Self {
        Self(Uuid::new_v4().hyphenated().to_string())
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        uuid(text).then(|| Self(text.to_owned()))
    }

    pub(crate) fn stored(&self) -> &str {
        &self.0
    }
}

impl Debug for SharingId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("SharingId(<private>)")
    }
}

/// How far the Hub has accounted for this device's records, in append
/// order, under one consent: the last record it accounted for. `Debug`
/// shows neither.
#[derive(Clone, Eq, PartialEq)]
pub struct HubPosition {
    sharing: SharingId,
    through: WatchRecordId,
}

impl HubPosition {
    pub const fn new(sharing: SharingId, through: WatchRecordId) -> Self {
        Self { sharing, through }
    }

    /// The last record accounted for, when this position was made under
    /// `sharing`; otherwise there is no position.
    pub fn under(&self, sharing: &SharingId) -> Option<&WatchRecordId> {
        (self.sharing == *sharing).then_some(&self.through)
    }
}

impl Debug for HubPosition {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("HubPosition(<private>)")
    }
}

/// Everything the file holds: never a record without this device's id.
/// `Debug` shows only whether a position is present.
#[derive(Clone, Eq, PartialEq)]
pub struct HubSync {
    device: DeviceId,
    position: Option<HubPosition>,
}

impl HubSync {
    pub const fn new(device: DeviceId, position: Option<HubPosition>) -> Self {
        Self { device, position }
    }

    pub const fn device(&self) -> &DeviceId {
        &self.device
    }

    pub const fn position(&self) -> Option<&HubPosition> {
        self.position.as_ref()
    }
}

impl Debug for HubSync {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HubSync")
            .field("position", &self.position.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncRecord {
    version: u8,
    device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<PositionRecord>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PositionRecord {
    sharing: String,
    through: String,
}

/// Nothing saved reads as nothing kept (`None`), and so does a record
/// that does not hold what `save` writes, one too long to be one included:
/// what it held is lost either way, and the next write replaces it. Only a
/// file that cannot be read, for its permissions or the disk, is an error,
/// so its owner can tell a lost id from one it cannot reach. A pending
/// record a killed process left behind goes.
pub(crate) fn load(root: &Path) -> Result<Option<HubSync>, ConfigurationStoreError> {
    remove_abandoned_pending(&root.join(PENDING_FILE))?;
    match read_private_file(&root.join(SYNC_FILE), MAX_RECORD_BYTES) {
        Ok(Some(bytes)) => Ok(parse(&bytes)),
        // The read stops at the cap: past it is no record `save` writes.
        Ok(None) | Err(ConfigurationStoreError::Corrupt) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The record `save` wrote, or `None`.
fn parse(bytes: &[u8]) -> Option<HubSync> {
    let record: SyncRecord = serde_json::from_slice(bytes).ok()?;
    if record.version != VERSION {
        return None;
    }
    let device = DeviceId::parse(&record.device_id)?;
    let position = match record.position {
        Some(position) => Some(HubPosition {
            sharing: SharingId::parse(&position.sharing)?,
            through: WatchRecordId::parse(position.through.into())?,
        }),
        None => None,
    };
    Some(HubSync { device, position })
}

/// Once the record is renamed into place it is what is kept, whatever the
/// directory sync says after.
pub(crate) fn save(root: &Path, sync: &HubSync) -> Result<Durability, ConfigurationStoreError> {
    let bytes = serde_json::to_vec(&SyncRecord {
        version: VERSION,
        device_id: sync.device.0.clone(),
        position: sync.position.as_ref().map(|position| PositionRecord {
            sharing: position.sharing.0.clone(),
            through: position.through.as_str().to_owned(),
        }),
    })
    .map_err(|_| ConfigurationStoreError::Corrupt)?;
    let directory = activate_private_file(root, SYNC_FILE, PENDING_FILE, &bytes)?;
    Ok(Durability::of(sync_private_directory(&directory)))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use tempfile::TempDir;

    use super::*;

    fn root() -> TempDir {
        let directory = TempDir::new().expect("temporary directory");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
            .expect("private root");
        directory
    }

    #[test]
    fn a_device_id_is_random_and_within_the_hubs_alphabet() {
        let (one, other) = (DeviceId::random(), DeviceId::random());
        assert_ne!(one, other);
        for id in [&one, &other] {
            assert!((1..=64).contains(&id.wire().len()));
            assert!(
                id.wire()
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte)),
                "{}",
                id.wire()
            );
        }
    }

    #[test]
    fn a_position_counts_only_under_the_consent_it_was_made_under() {
        let (sharing, other) = (SharingId::random(), SharingId::random());
        assert_ne!(sharing, other);
        let through = WatchRecordId::random();
        let position = HubPosition::new(sharing.clone(), through.clone());
        assert_eq!(position.under(&sharing), Some(&through));
        assert_eq!(position.under(&other), None);
    }

    #[test]
    fn the_sync_state_round_trips_privately() {
        let directory = root();
        let root = directory.path();
        assert_eq!(load(root), Ok(None), "nothing saved");

        let sharing = SharingId::random();
        let through = WatchRecordId::random();
        let sync = HubSync::new(
            DeviceId::random(),
            Some(HubPosition::new(sharing.clone(), through.clone())),
        );
        assert_eq!(save(root, &sync), Ok(Durability::Durable));
        let loaded = load(root).expect("loads").expect("kept");
        assert_eq!(loaded, sync);
        assert_eq!(
            loaded
                .position()
                .and_then(|position| position.under(&sharing)),
            Some(&through)
        );
        let path = root.join(SYNC_FILE);
        assert_eq!(
            fs::metadata(&path).expect("file").permissions().mode() & 0o777,
            0o600
        );

        let device_alone = HubSync::new(sync.device().clone(), None);
        assert_eq!(save(root, &device_alone), Ok(Durability::Durable));
        assert_eq!(load(root), Ok(Some(device_alone)));

        // A pending record a killed process left behind goes.
        let pending = root.join(PENDING_FILE);
        fs::write(&pending, b"{}").expect("pending writes");
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).expect("private");
        assert!(load(root).is_ok());
        assert!(!pending.exists());
    }

    #[test]
    fn the_longest_sync_state_round_trips() {
        let directory = root();
        let sync = HubSync::new(
            DeviceId::random(),
            Some(HubPosition::new(
                SharingId::random(),
                WatchRecordId::random(),
            )),
        );
        assert_eq!(save(directory.path(), &sync), Ok(Durability::Durable));
        assert_eq!(load(directory.path()), Ok(Some(sync)));
        let written = fs::metadata(directory.path().join(SYNC_FILE))
            .expect("file")
            .len();
        assert_eq!(written, LONGEST_RECORD as u64, "the bound is exact");
    }

    #[test]
    fn a_record_that_does_not_hold_what_save_writes_reads_as_nothing_kept() {
        let id = "0b9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4a";
        let record = "1c9d2c4e-6f1a-4c3b-9a8d-2e7f5b1c3d4a";
        for text in [
            r#"{"version":2}"#.to_owned(),
            // No id: `save` never writes a record without one.
            r#"{"version":1}"#.to_owned(),
            format!(r#"{{"version":1,"position":{{"sharing":"{id}","through":"{record}"}}}}"#),
            // Readable, but longer than any record `save` writes.
            format!(r#"{{"version":1,"deviceId":"{id}"}}{}"#, " ".repeat(1025)),
            r#"{"version":1,"other":1}"#.to_owned(),
            r#"{"version":1,"deviceId":"Device 1"}"#.to_owned(),
            format!(r#"{{"version":1,"deviceId":"{}"}}"#, id.to_uppercase()),
            format!(r#"{{"version":1,"position":{{"sharing":"{id}"}}}}"#),
            format!(r#"{{"version":1,"position":{{"sharing":"x","through":"{record}"}}}}"#),
            format!(r#"{{"version":1,"position":{{"sharing":"{id}","through":"x"}}}}"#),
            // Consent is never read from here.
            format!(r#"{{"version":1,"sharing":"{id}"}}"#),
            "not json".to_owned(),
        ] {
            let directory = root();
            let path = directory.path().join(SYNC_FILE);
            fs::write(&path, &text).expect("fixture writes");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("private");
            assert_eq!(load(directory.path()), Ok(None), "{text}");
        }
    }

    /// A file that cannot be read is no record read as nothing kept: its
    /// owner must not make another id and write over it.
    #[test]
    fn a_file_that_cannot_be_read_is_an_error() {
        let directory = root();
        let path = directory.path().join(SYNC_FILE);
        let device = HubSync::new(DeviceId::random(), None);
        assert_eq!(save(directory.path(), &device), Ok(Durability::Durable));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("fixture");
        assert!(load(directory.path()).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("fixture");
        assert_eq!(load(directory.path()), Ok(Some(device)));
    }

    #[test]
    fn formatting_shows_neither_an_id_nor_a_record() {
        let device = DeviceId::random();
        let sharing = SharingId::random();
        let through = WatchRecordId::random();
        let position = HubPosition::new(sharing.clone(), through.clone());
        let sync = HubSync::new(device.clone(), Some(position.clone()));
        let shown = format!(
            "{sync:?} {device:?} {sharing:?} {position:?} {:?} {:?}",
            sync.position(),
            position.under(&sharing),
        );
        for private in [device.wire(), sharing.stored(), through.as_str()] {
            assert!(!shown.contains(private), "{shown}");
        }
        assert!(shown.contains("DeviceId(<private>)"), "{shown}");
        assert!(shown.contains("WatchRecordId(<private>)"), "{shown}");
    }
}
