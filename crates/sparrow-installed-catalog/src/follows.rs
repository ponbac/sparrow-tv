//! Follows on this device: one private file, `follows-v1.json`, replaced
//! whole on every edit.
//!
//! The file is the owner's own input, so it is read strictly and whole: a
//! file this build cannot take as it is, in any part, is left untouched and
//! Follows are off for the run. Nothing in it is dropped or repaired, as
//! Watch History drops a record it cannot read, because a Follow dropped
//! here would be a choice the owner made, lost without a word.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sparrow_core::{
    Follow, FollowEditError, FollowGroup, FollowStamp, FollowState, FollowTarget, FollowText,
    Follows, HubAcknowledged, HubCounts, HubFollow, HubMark, Offer, ReplyMismatch, Revision,
    SportId,
};
use tokio::sync::{Mutex, watch};

use crate::{
    config_store::{
        ConfigurationStoreError, activate_private_file, ensure_private_directory,
        open_private_directory, read_private_file, sync_private_directory,
    },
    hub_settings::{Durability, SyncDirectory},
};

const FOLLOWS_FILE: &str = "follows-v1.json";
const PENDING_FILE: &str = ".follows-v1.pending";
const VERSION: u64 = 1;

/// The largest encoding of one record, with the comma that separates it
/// from the next. The outbound screen removes control characters from the
/// text, so the worst JSON escape is `"` or `\`: two bytes for one. A value
/// is at most 300 bytes and a group 150; a revision is at most 16 digits.
///
/// ```text
/// {"kind":"channel"                 =   17
/// ,"group":"<2×150>"       10 + 301 =  311
/// ,"value":"<2×300>"       10 + 601 =  611
/// ,"state":"removed"                =   18
/// ,"revision":<16>         12 + 16  =   28
/// ,"updatedAt":"<24>"      14 + 25  =   39
/// ,"hub":"pending"                  =   16
/// }                                 =    1
/// ,                                 =    1
///                            total  = 1042
/// ```
const MAX_ENCODED_RECORD_BYTES: usize = 1_042;
/// `{"version":1,"follows":[` and `]}`, rounded up.
const ENVELOPE_BYTES: usize = 64;
/// The largest file a write makes: a larger one is not this build's.
const MAX_FOLLOWS_BYTES: usize = Follows::MAX * MAX_ENCODED_RECORD_BYTES + ENVELOPE_BYTES;

/// Whether Follows can be read and changed in this run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum FollowsState {
    /// Not read yet.
    #[default]
    Loading,
    Ready(Arc<Follows>),
    /// The file could not be read as this build writes it, and is left as
    /// it is: Follows are off for the run.
    Off,
}

/// Follows as the store publishes them, and how many of the viewer's edits
/// made them, in one value so a reader never sees one without the other.
/// A ready publication that counts no more edits than one seen before it
/// came from the Hub's writes alone.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PublishedFollows {
    pub state: FollowsState,
    /// The edits [`InstalledCatalog::set_follow`] made in this run that
    /// changed Follows. The writes of what the Hub answers never count.
    ///
    /// [`InstalledCatalog::set_follow`]: crate::InstalledCatalog::set_follow
    pub edits: u64,
}

/// A safe failure: no path and no Follow's text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FollowsError {
    #[error("Follows are off for this run")]
    Off,
    #[error("the Follows list is full")]
    Full,
    #[error("the Follow cannot be changed again")]
    CannotAdvance,
    #[error("Follows storage is unavailable")]
    Unavailable,
    #[error("Follows are stored in a form this build cannot read")]
    Unreadable,
}

impl From<ConfigurationStoreError> for FollowsError {
    fn from(error: ConfigurationStoreError) -> Self {
        match error {
            // The only corrupt read is a file over its size cap.
            ConfigurationStoreError::Corrupt => Self::Unreadable,
            ConfigurationStoreError::Unavailable
            | ConfigurationStoreError::Capacity
            | ConfigurationStoreError::UnsafeLayout => Self::Unavailable,
        }
    }
}

impl From<FollowEditError> for FollowsError {
    fn from(error: FollowEditError) -> Self {
        match error {
            FollowEditError::Full => Self::Full,
            FollowEditError::CannotAdvance => Self::CannotAdvance,
        }
    }
}

/// What merging the Hub's list did. The records to post exist only when
/// the Follows they were taken from are known to survive a crash: posting
/// one that a crash could undo would let an unfollow made after the crash
/// find the record never offered and delete it outright, while the Hub
/// still holds it.
#[derive(Debug)]
pub enum PreparedFollows {
    /// The caller's check said the request no longer holds its place, so
    /// nothing was written or published.
    Withdrawn,
    /// Merged and published, but not known to survive a crash: nothing may
    /// be posted from it. The next `prepare` syncs again.
    Uncertain(HubCounts),
    Durable(FollowsToSend),
}

/// What to post after a durable `prepare`, exactly as written, and what
/// that merge did not take in. Only the store makes one. `Debug` shows
/// kinds and counts, never text. Not `Clone`: what one `prepare` gave is
/// batched once.
#[derive(Debug)]
pub struct FollowsToSend {
    records: Vec<Follow>,
    counts: HubCounts,
}

impl FollowsToSend {
    #[cfg(test)]
    pub(crate) fn records(&self) -> &[Follow] {
        &self.records
    }

    pub const fn counts(&self) -> HubCounts {
        self.counts
    }

    /// The records in order, packed into batches of at most `items`
    /// records whose items, as [`Follow::hub_item`] writes them and joined
    /// by commas, take at most `bytes`. A batch's first record always
    /// fits. Nothing to post is no batch.
    pub fn into_batches(self, items: usize, bytes: usize) -> Vec<FollowsBatch> {
        let mut batches: Vec<FollowsBatch> = Vec::new();
        let mut used = 0;
        for record in self.records {
            let item = record.hub_item();
            let fits = batches
                .last()
                .is_some_and(|batch| batch.records.len() < items && used + 1 + item.len() <= bytes);
            if fits && let Some(batch) = batches.last_mut() {
                used += 1 + item.len();
                batch.records.push(record);
                batch.items.push(item);
            } else {
                used = item.len();
                batches.push(FollowsBatch {
                    records: vec![record],
                    items: vec![item],
                });
            }
        }
        batches
    }
}

/// Records posted together, taken from one durable `prepare`: only
/// [`FollowsToSend::into_batches`] makes one, so a reply is only ever
/// taken in against what was written before it was sent. `Debug` shows
/// how many, never text.
pub struct FollowsBatch {
    records: Vec<Follow>,
    items: Vec<String>,
}

impl FollowsBatch {
    /// Each record as an item of the POST, in order.
    pub fn items(&self) -> &[String] {
        &self.items
    }
}

impl std::fmt::Debug for FollowsBatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "FollowsBatch({} records)", self.records.len())
    }
}

/// What taking in a POST's reply did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcknowledgedFollows {
    /// The caller's check said the request no longer holds its place, so
    /// nothing was written or published.
    Withdrawn,
    Done {
        /// A refused reply changed nothing.
        reply: Result<HubAcknowledged, ReplyMismatch>,
        /// Whether the Follows now on disk, written or not, are known to
        /// survive a crash.
        durability: Durability,
    },
}

/// Who made a write: the viewer, or the Hub's answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Written {
    Edit,
    Hub,
}

pub(crate) struct FollowsStore {
    state: watch::Sender<PublishedFollows>,
    /// Serializes the load and the edits; each runs on the blocking pool.
    pub(crate) mutation: Arc<Mutex<()>>,
    /// Whether the file on disk may not survive a crash: from the load,
    /// since an earlier run may have stopped between replacing the file
    /// and syncing its directory, until a directory sync succeeds in this
    /// run, and again after any write whose sync failed. Changed only
    /// under `mutation`.
    uncertain: AtomicBool,
}

impl FollowsStore {
    pub(crate) fn new() -> Self {
        Self {
            state: watch::channel(PublishedFollows::default()).0,
            mutation: Arc::new(Mutex::new(())),
            uncertain: AtomicBool::new(true),
        }
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<PublishedFollows> {
        self.state.subscribe()
    }

    pub(crate) fn state(&self) -> FollowsState {
        self.state.borrow().state.clone()
    }

    pub(crate) fn published(&self) -> PublishedFollows {
        self.state.borrow().clone()
    }

    /// Reads the file once and publishes what it holds, or that Follows
    /// are off. A missing file is an empty list. Later calls change
    /// nothing.
    pub(crate) fn load(&self, root: &Path) -> Result<(), FollowsError> {
        match self.state() {
            FollowsState::Loading => {}
            FollowsState::Ready(_) => return Ok(()),
            FollowsState::Off => return Err(FollowsError::Off),
        }
        let read = read(root);
        self.state.send_modify(|published| {
            published.state = match &read {
                Ok(follows) => FollowsState::Ready(Arc::new(follows.clone())),
                Err(_) => FollowsState::Off,
            };
        });
        read.map(drop)
    }

    /// Makes the Follow with `target`'s identity `want`, as of `now`, and
    /// replaces the file. On `Err` the file and the published Follows are
    /// as they were. On `Ok` the new Follows are in place and published,
    /// durably or not; an edit that changes nothing writes nothing, and
    /// says whether the file as it stands is durable.
    pub(crate) fn set(
        &self,
        root: &Path,
        target: &FollowTarget,
        want: FollowState,
        now: DateTime<Utc>,
    ) -> Result<Durability, FollowsError> {
        self.set_with_directory_sync(root, target, want, now, sync_private_directory)
    }

    fn set_with_directory_sync(
        &self,
        root: &Path,
        target: &FollowTarget,
        want: FollowState,
        now: DateTime<Utc>,
        sync: SyncDirectory,
    ) -> Result<Durability, FollowsError> {
        let FollowsState::Ready(current) = self.state() else {
            return Err(FollowsError::Off);
        };
        let mut follows = Follows::clone(&current);
        if !follows.set(target, want, now)? {
            return Ok(self.confirm(root, sync));
        }
        self.write(root, follows, Written::Edit, sync)
    }

    /// Merges the Hub's list into the Follows as they are now, and writes
    /// them when that changed them. Before anything is written it asks
    /// `still` once, under the lock; false withdraws the write. A write
    /// admitted by `still` finishes, even if the caller's place is lost
    /// meanwhile: the caller checks again before it sends or publishes
    /// anything.
    pub(crate) fn prepare(
        &self,
        root: &Path,
        list: &[HubFollow],
        still: impl FnOnce() -> bool,
    ) -> Result<PreparedFollows, FollowsError> {
        self.prepare_with_directory_sync(root, list, still, sync_private_directory)
    }

    fn prepare_with_directory_sync(
        &self,
        root: &Path,
        list: &[HubFollow],
        still: impl FnOnce() -> bool,
        sync: SyncDirectory,
    ) -> Result<PreparedFollows, FollowsError> {
        let done = self.for_hub(root, still, sync, |follows| {
            #[expect(
                clippy::disallowed_methods,
                reason = "the store's own merge, under its lock and with its durability check"
            )]
            let merge = follows.merge_hub(list);
            (merge.changed, merge)
        })?;
        Ok(match done {
            None => PreparedFollows::Withdrawn,
            Some((merge, Durability::Uncertain)) => PreparedFollows::Uncertain(merge.counts),
            Some((merge, Durability::Durable)) => PreparedFollows::Durable(FollowsToSend {
                records: merge.send,
                counts: merge.counts,
            }),
        })
    }

    /// Takes in the Hub's reply to a POST of `sent`, against the Follows as
    /// they are now, and writes them when that changed them. `still` is
    /// asked as for [`Self::prepare`].
    pub(crate) fn acknowledge(
        &self,
        root: &Path,
        sent: &FollowsBatch,
        stored: &[HubFollow],
        still: impl FnOnce() -> bool,
    ) -> Result<AcknowledgedFollows, FollowsError> {
        self.acknowledge_with_directory_sync(root, sent, stored, still, sync_private_directory)
    }

    fn acknowledge_with_directory_sync(
        &self,
        root: &Path,
        sent: &FollowsBatch,
        stored: &[HubFollow],
        still: impl FnOnce() -> bool,
        sync: SyncDirectory,
    ) -> Result<AcknowledgedFollows, FollowsError> {
        let done = self.for_hub(root, still, sync, |follows| {
            #[expect(
                clippy::disallowed_methods,
                reason = "the store's own reply, under its lock and with its durability check"
            )]
            let reply = follows.acknowledge(&sent.records, stored);
            (reply.is_ok_and(|reply| reply.changed), reply)
        })?;
        Ok(match done {
            None => AcknowledgedFollows::Withdrawn,
            Some((reply, durability)) => AcknowledgedFollows::Done { reply, durability },
        })
    }

    /// Runs `apply` on the Follows as they are now, writing them when it
    /// says they changed; `None` when `still` withdrew it.
    fn for_hub<T>(
        &self,
        root: &Path,
        still: impl FnOnce() -> bool,
        sync: SyncDirectory,
        apply: impl FnOnce(&mut Follows) -> (bool, T),
    ) -> Result<Option<(T, Durability)>, FollowsError> {
        if !still() {
            return Ok(None);
        }
        let FollowsState::Ready(current) = self.state() else {
            return Err(FollowsError::Off);
        };
        let mut follows = Follows::clone(&current);
        let (changed, outcome) = apply(&mut follows);
        let durability = if changed {
            self.write(root, follows, Written::Hub, sync)?
        } else {
            self.confirm(root, sync)
        };
        Ok(Some((outcome, durability)))
    }

    /// Replaces the file with `follows` and publishes them, counted as an
    /// edit when `written` is one. On `Err` the file and the published
    /// Follows are as they were.
    fn write(
        &self,
        root: &Path,
        follows: Follows,
        written: Written,
        sync: SyncDirectory,
    ) -> Result<Durability, FollowsError> {
        let bytes = encode(&follows)?;
        let directory = activate_private_file(root, FOLLOWS_FILE, PENDING_FILE, &bytes)?;
        // The new file is in place even if its durability is uncertain.
        self.state.send_modify(|published| {
            published.state = FollowsState::Ready(Arc::new(follows));
            published.edits += u64::from(written == Written::Edit);
        });
        Ok(self.synced(sync(&directory)))
    }

    /// Whether the file as it stands is durable, syncing its directory
    /// first when that is not known.
    fn confirm(&self, root: &Path, sync: SyncDirectory) -> Durability {
        if !self.uncertain.load(Ordering::Relaxed) {
            return Durability::Durable;
        }
        self.synced(open_private_directory(root).and_then(|directory| sync(&directory)))
    }

    fn synced(&self, synced: Result<(), ConfigurationStoreError>) -> Durability {
        let durability = Durability::of(synced);
        self.uncertain
            .store(durability == Durability::Uncertain, Ordering::Relaxed);
        durability
    }
}

fn read(root: &Path) -> Result<Follows, FollowsError> {
    ensure_private_directory(root)?;
    let Some(bytes) = read_private_file(&root.join(FOLLOWS_FILE), MAX_FOLLOWS_BYTES as u64)? else {
        return Ok(Follows::default());
    };
    // The typed read refuses what only it can see: a field twice, and a
    // field it does not know.
    let file: FileJson = serde_json::from_slice(&bytes).map_err(|_| FollowsError::Unreadable)?;
    if file.version != VERSION {
        return Err(FollowsError::Unreadable);
    }
    let records = (file.follows.into_iter())
        .map(RecordJson::into_follow)
        .collect::<Option<Vec<_>>>()
        .ok_or(FollowsError::Unreadable)?;
    let follows = Follows::new(records).ok_or(FollowsError::Unreadable)?;
    // A file is taken only as this build would write what it read: the
    // same JSON value, whatever its spacing, key order and escapes. Any
    // other form serde would also accept, as an array for an object or a
    // one-key object for a name, is refused, so no edit overwrites it.
    let held: Value = serde_json::from_slice(&bytes).map_err(|_| FollowsError::Unreadable)?;
    let written =
        serde_json::to_value(file_json(&follows)).map_err(|_| FollowsError::Unreadable)?;
    if held != written {
        return Err(FollowsError::Unreadable);
    }
    Ok(follows)
}

fn file_json(follows: &Follows) -> FileJson {
    FileJson {
        version: VERSION,
        follows: follows.records().iter().map(RecordJson::from).collect(),
    }
}

fn encode(follows: &Follows) -> Result<Vec<u8>, FollowsError> {
    serde_json::to_vec(&file_json(follows)).map_err(|_| FollowsError::Unavailable)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileJson {
    version: u64,
    follows: Vec<RecordJson>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordJson {
    kind: KindJson,
    /// A Channel's, and only a Channel's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    value: String,
    state: StateJson,
    revision: u64,
    updated_at: String,
    hub: MarkJson,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum KindJson {
    Team,
    Phrase,
    Sport,
    Channel,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum StateJson {
    Active,
    Removed,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum MarkJson {
    Never,
    Pending,
    Held,
}

impl From<&Follow> for RecordJson {
    fn from(follow: &Follow) -> Self {
        let (kind, group, value) = match follow.target() {
            FollowTarget::Team(text) => (KindJson::Team, None, text.as_str()),
            FollowTarget::Phrase(text) => (KindJson::Phrase, None, text.as_str()),
            FollowTarget::Sport(id) => (KindJson::Sport, None, id.as_str()),
            FollowTarget::Channel { group, name } => (
                KindJson::Channel,
                Some(group.as_str().to_owned()),
                name.as_str(),
            ),
        };
        Self {
            kind,
            group,
            value: value.to_owned(),
            state: match follow.state() {
                FollowState::Active => StateJson::Active,
                FollowState::Removed => StateJson::Removed,
            },
            revision: follow.revision().get(),
            updated_at: follow.updated_at().as_str().to_owned(),
            hub: match follow.offer().map(|offer| offer.mark) {
                None => MarkJson::Never,
                Some(HubMark::Pending) => MarkJson::Pending,
                Some(HubMark::Held) => MarkJson::Held,
            },
        }
    }
}

impl RecordJson {
    /// Only what this build could have written: a group on a Channel and
    /// nowhere else, a record never offered to a Hub active at revision 1,
    /// and every field in the form its type keeps.
    fn into_follow(self) -> Option<Follow> {
        let target = match (self.kind, self.group) {
            (KindJson::Team, None) => FollowTarget::Team(FollowText::stored(&self.value)?),
            (KindJson::Phrase, None) => FollowTarget::Phrase(FollowText::stored(&self.value)?),
            (KindJson::Sport, None) => FollowTarget::Sport(SportId::new(&self.value)?),
            (KindJson::Channel, Some(group)) => FollowTarget::Channel {
                group: FollowGroup::stored(&group)?,
                name: FollowText::stored(&self.value)?,
            },
            _ => return None,
        };
        let updated_at = FollowStamp::stored(&self.updated_at)?;
        let mark = match self.hub {
            MarkJson::Never => {
                let first = Revision::FIRST.get();
                return (matches!(self.state, StateJson::Active) && self.revision == first)
                    .then(|| Follow::never_offered(target, updated_at));
            }
            MarkJson::Pending => HubMark::Pending,
            MarkJson::Held => HubMark::Held,
        };
        let offer = Offer {
            state: match self.state {
                StateJson::Active => FollowState::Active,
                StateJson::Removed => FollowState::Removed,
            },
            revision: Revision::new(self.revision)?,
            mark,
        };
        Some(Follow::offered(target, offer, updated_at))
    }
}

#[cfg(test)]
#[path = "follows/tests.rs"]
mod tests;
