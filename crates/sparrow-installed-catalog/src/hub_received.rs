//! What this device received from the owner's other devices through the
//! Hub, under the consent in force: the viewings it kept, and where its
//! reading of the Hub's Watch History stands. One file holds both and is
//! replaced as a whole, so the two never disagree.
//!
//! The viewings never enter Watch History, which stays this device's own
//! record: what it uploads and what recording appends to. They are kept
//! here, beside it, in a private file (mode 0600) that only the Hub's
//! owner reads and writes (see `clippy.toml`). The file names the consent
//! it was received under; one under another consent is the owner's to
//! remove.

use std::{
    collections::HashSet,
    fmt::{self, Debug, Formatter},
    path::Path,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sparrow_core::ReceivedViewing;

use crate::{
    config_store::{
        ConfigurationStoreError, activate_private_file, open_private_directory, read_private_file,
        remove_abandoned_pending, sync_private_directory, unlink_private_file,
    },
    hub_settings::Durability,
    hub_sync::SharingId,
};

const RECEIVED_FILE: &str = "hub-received-v1.json";
const PENDING_FILE: &str = ".hub-received-v1.pending";
const VERSION: u8 = 1;
/// The largest encoding of one kept viewing, with the comma before the
/// next: the fields of a Watch History record, every text within the
/// Hub's limits and with no control character, so its worst JSON escape
/// is `"` or `\`, two bytes for one (see `watch_history.rs`).
const MAX_ENCODED_VIEWING_BYTES: usize = 2_670;
/// `{"version":1,"sharing":"<36>","after":"<64>","viewings":[` and `]}`,
/// rounded up.
const ENVELOPE_BYTES: usize = 256;
const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const _: () =
    assert!(ReceivedViewings::MAX * MAX_ENCODED_VIEWING_BYTES + ENVELOPE_BYTES <= MAX_FILE_BYTES);

/// Where reading the Hub's Watch History stands: every record at or
/// before it has been read. It is the Hub's opaque text, kept and sent
/// back as it came, never read: only its grammar is checked, as the Hub
/// checks it (`A-Z a-z 0-9 _ -`, 1 to 64). It formats as
/// `HubCursor(<private>)`.
#[derive(Clone, Eq, PartialEq)]
pub struct HubCursor(String);

impl HubCursor {
    pub fn parse(text: &str) -> Option<Self> {
        let grammar = (1..=64).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        grammar.then(|| Self(text.to_owned()))
    }

    /// The cursor as a request sends it back. Nothing else may show or
    /// log it.
    pub fn wire(&self) -> &str {
        &self.0
    }
}

impl Debug for HubCursor {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("HubCursor(<private>)")
    }
}

/// The viewings kept, in the order the Hub gave them, each id once, and
/// at most [`Self::MAX`]: the last ones received. The Hub's order, not a
/// viewing's own dates, decides which go, so a device with a wrong clock
/// cannot push out the others' viewings. Cloning shares them. `Debug`
/// shows nothing of them, not even how many.
#[derive(Clone, Default)]
pub struct ReceivedViewings {
    viewings: Arc<Vec<ReceivedViewing>>,
    ids: Arc<HashSet<String>>,
}

impl ReceivedViewings {
    pub const MAX: usize = 5_000;

    /// Keeps `received`, in order, but for the ids already kept, then lets
    /// the first ones go beyond [`Self::MAX`]. Whether any was kept.
    pub fn keep(&mut self, received: impl IntoIterator<Item = ReceivedViewing>) -> bool {
        let mut kept = false;
        for viewing in received {
            if !self.ids.contains(viewing.id()) {
                Arc::make_mut(&mut self.ids).insert(viewing.id().to_owned());
                Arc::make_mut(&mut self.viewings).push(viewing);
                kept = true;
            }
        }
        let over = self.viewings.len().saturating_sub(Self::MAX);
        if over > 0 {
            let (viewings, ids) = (
                Arc::make_mut(&mut self.viewings),
                Arc::make_mut(&mut self.ids),
            );
            for viewing in viewings.drain(..over) {
                ids.remove(viewing.id());
            }
        }
        kept
    }

    pub fn is_empty(&self) -> bool {
        self.viewings.is_empty()
    }

    /// The viewings, oldest received first, shared.
    pub const fn shared(&self) -> &Arc<Vec<ReceivedViewing>> {
        &self.viewings
    }
}

impl Debug for ReceivedViewings {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("ReceivedViewings(..)")
    }
}

/// Everything the file holds: what was received under one consent, and
/// where reading stands. `Debug` shows only whether a position is held.
#[derive(Clone)]
pub struct HubReceived {
    sharing: SharingId,
    after: Option<HubCursor>,
    viewings: ReceivedViewings,
}

impl HubReceived {
    pub const fn new(
        sharing: SharingId,
        after: Option<HubCursor>,
        viewings: ReceivedViewings,
    ) -> Self {
        Self {
            sharing,
            after,
            viewings,
        }
    }

    /// The consent it was received under.
    pub const fn sharing(&self) -> &SharingId {
        &self.sharing
    }

    pub fn into_parts(self) -> (Option<HubCursor>, ReceivedViewings) {
        (self.after, self.viewings)
    }
}

impl Debug for HubReceived {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HubReceived")
            .field("after", &self.after.is_some())
            .finish_non_exhaustive()
    }
}

/// What [`load`] found where the file is kept.
#[derive(Debug)]
pub enum ReceivedFile {
    /// No file.
    Absent,
    /// What a save wrote.
    Kept(HubReceived),
    /// A file that does not hold what a save writes: damaged, of another
    /// version, or holding a viewing this build would not keep. It stays
    /// until it is removed or replaced.
    Unusable,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Encoded<V> {
    version: u8,
    sharing: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<String>,
    viewings: Vec<V>,
}

/// A file that does not hold what `save` writes, one too long to be one
/// included, or one with any viewing in it this build would not keep, is
/// [`ReceivedFile::Unusable`]: reading again from the start brings back
/// what it held. Only a file that cannot be read, for its permissions or
/// the disk, is an error. A pending file a killed process left behind
/// goes.
pub(crate) fn load(root: &Path) -> Result<ReceivedFile, ConfigurationStoreError> {
    remove_abandoned_pending(&root.join(PENDING_FILE))?;
    match read_private_file(&root.join(RECEIVED_FILE), MAX_FILE_BYTES as u64) {
        Ok(Some(bytes)) => Ok(parse(&bytes).map_or(ReceivedFile::Unusable, ReceivedFile::Kept)),
        Ok(None) => Ok(ReceivedFile::Absent),
        Err(ConfigurationStoreError::Corrupt) => Ok(ReceivedFile::Unusable),
        Err(error) => Err(error),
    }
}

/// The envelope is read with each viewing left as its text, which
/// [`ReceivedViewing::from_kept`] reads once.
fn parse(bytes: &[u8]) -> Option<HubReceived> {
    let file: Encoded<&RawValue> = serde_json::from_slice(bytes).ok()?;
    if file.version != VERSION || file.viewings.len() > ReceivedViewings::MAX {
        return None;
    }
    let after = match file.after {
        Some(after) => Some(HubCursor::parse(&after)?),
        None => None,
    };
    let count = file.viewings.len();
    let read = file
        .viewings
        .iter()
        .map(|viewing| ReceivedViewing::from_kept(viewing.get()))
        .collect::<Option<Vec<_>>>()?;
    let mut viewings = ReceivedViewings::default();
    viewings.keep(read);
    // `save` never writes an id twice.
    (viewings.shared().len() == count).then_some(HubReceived {
        sharing: SharingId::parse(&file.sharing)?,
        after,
        viewings,
    })
}

/// Once the file is renamed into place it is what is kept, whatever the
/// directory sync says after.
pub(crate) fn save(
    root: &Path,
    received: &HubReceived,
) -> Result<Durability, ConfigurationStoreError> {
    let bytes = serde_json::to_vec(&Encoded {
        version: VERSION,
        sharing: received.sharing.stored().to_owned(),
        after: received.after.as_ref().map(|after| after.0.clone()),
        viewings: received.viewings.shared().iter().collect(),
    })
    .map_err(|_| ConfigurationStoreError::Corrupt)?;
    let directory = activate_private_file(root, RECEIVED_FILE, PENDING_FILE, &bytes)?;
    Ok(Durability::of(sync_private_directory(&directory)))
}

/// Deletes the file and any pending one, each whatever became of the
/// other, and syncs what was deleted. Fails if either is left. Removing
/// none succeeds, and syncs the directory again: an earlier removal whose
/// sync failed may not be durable yet.
pub(crate) fn remove(root: &Path) -> Result<Durability, ConfigurationStoreError> {
    let pending = unlink_private_file(root, PENDING_FILE);
    let active = unlink_private_file(root, RECEIVED_FILE);
    let (mut removed, mut left) = (None, None);
    for unlinked in [active, pending] {
        match unlinked {
            Ok(directory) => removed = removed.or(directory),
            Err(error) => left = left.or(Some(error)),
        }
    }
    let directory = match (removed, left) {
        (Some(directory), left) => {
            let synced = sync_private_directory(&directory);
            return left.map_or(Ok(Durability::of(synced)), Err);
        }
        (None, Some(error)) => return Err(error),
        (None, None) => match open_private_directory(root) {
            Ok(directory) => directory,
            Err(_) if !root.exists() => return Ok(Durability::Durable),
            Err(error) => return Err(error),
        },
    };
    Ok(Durability::of(sync_private_directory(&directory)))
}

/// Forgets the viewings the file holds and keeps its consent and where
/// reading stands, so they are not read again: the file holds none, durably,
/// or is absent, durably, as a removal leaves it: an earlier removal, or the
/// load's of a pending file, may not be synced yet. One that is not what
/// `save` writes is removed. Only a file that cannot be read, or written,
/// is an error.
pub(crate) fn forget_viewings(root: &Path) -> Result<Durability, ConfigurationStoreError> {
    match load(root)? {
        ReceivedFile::Absent | ReceivedFile::Unusable => remove(root),
        ReceivedFile::Kept(file) => save(
            root,
            &HubReceived {
                viewings: ReceivedViewings::default(),
                ..file
            },
        ),
    }
}

#[cfg(test)]
#[path = "hub_received/tests.rs"]
mod tests;
