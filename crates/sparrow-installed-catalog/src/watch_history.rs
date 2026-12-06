//! Watch History: the device's private, append-only record of what the owner
//! watched, one immutable entry per viewing.
//!
//! Two private files hold it. `watch-history-v1.json` lists the closed
//! records and is rewritten only when a viewing closes. `watch-open-v1.json`
//! checkpoints the one viewing still open. Closing writes the history before
//! it removes the checkpoint, so a close interrupted between the two is
//! finished at the next load without a duplicate. The open viewing has a
//! small file of its own so that checkpointing it every few minutes never
//! rewrites a history of thousands of records. A file this build cannot
//! read as version 1 is never overwritten: recording is off for the run.

use std::{
    borrow::Cow,
    fmt::{self, Debug, Formatter},
    fs::File,
    path::Path,
    sync::{Arc, Mutex as StdMutex},
};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, IgnoredAny, MapAccess, Visitor},
};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use crate::config_store::{
    ConfigurationStoreError, activate_private_file, ensure_private_directory, read_private_file,
    remove_private_file, sync_private_directory,
};

const HISTORY_FILE: &str = "watch-history-v1.json";
const HISTORY_PENDING_FILE: &str = ".watch-history-v1.pending";
const OPEN_FILE: &str = "watch-open-v1.json";
const OPEN_PENDING_FILE: &str = ".watch-open-v1.pending";
const VERSION: u64 = 1;

/// Watch History keeps the newest records in append order.
const MAX_WATCH_RECORDS: usize = 5_000;
/// UTF-8 byte limits of the text fields: the Channel name and an Event title…
const LONG_TEXT_BYTES: usize = 300;
/// …and the Channel Group, the sides and the Service Label.
const SHORT_TEXT_BYTES: usize = 150;

/// The largest encoding of one record, with the comma that separates it from
/// the next. Control characters are removed from text, so the worst JSON
/// escape is `"` or `\`: two bytes for one. Timestamps are 24 bytes
/// (`2026-12-05T19:40:00.000Z`) and `watchedSeconds` is a `u32`.
///
/// ```text
/// {"id":"<36>"                     6 + 38  =   44
/// ,"startedAt":"<24>"             13 + 26  =   39
/// ,"endedAt":"<24>"               11 + 26  =   37
/// ,"watchedSeconds":<10>          18 + 10  =   28
/// ,"channelName":"<2×300>"        15 + 602 =  617
/// ,"group":"<2×150>"               9 + 302 =  311
/// ,"subject":{                              =   12
/// "title":"<2×300>"                8 + 602 =  610
/// ,"home":"<2×150>"                8 + 302 =  310
/// ,"away":"<2×150>"                8 + 302 =  310
/// ,"label":"<2×150>"               9 + 302 =  311
/// ,"startsAt":"<24>"              12 + 26  =   38
/// }}                                        =    2
/// ,                                         =    1
///                                    total  = 2670
/// ```
const MAX_ENCODED_RECORD_BYTES: usize = 2_670;
/// `{"version":1,"records":[` and `]}`, rounded up.
const ENVELOPE_BYTES: usize = 64;
/// 5,000 worst-case records take 13,350,064 bytes; the cap is 16 MiB.
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_OPEN_BYTES: usize = 4 * 1024;
const _: () =
    assert!(MAX_WATCH_RECORDS * MAX_ENCODED_RECORD_BYTES + ENVELOPE_BYTES <= MAX_HISTORY_BYTES);
const _: () = assert!(MAX_ENCODED_RECORD_BYTES + ENVELOPE_BYTES <= MAX_OPEN_BYTES);

/// The identity of one viewing: a lowercase UUID version 4, created at the
/// viewing's first confirmed picture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchRecordId(String);

impl WatchRecordId {
    pub fn random() -> Self {
        Self(Uuid::new_v4().hyphenated().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn parse(value: Cow<'_, str>) -> Option<Self> {
        let uuid = Uuid::try_parse(&value).ok()?;
        (uuid.get_version_num() == 4
            && uuid.get_variant() == uuid::Variant::RFC4122
            && uuid.hyphenated().to_string() == value)
            .then(|| Self(value.into_owned()))
    }
}

/// The Event text of a viewing on an Event Channel, before it is made safe.
#[derive(Clone, Copy)]
pub struct SubjectText<'a> {
    pub title: &'a str,
    pub sides: Option<(&'a str, &'a str)>,
    pub label: Option<&'a str>,
    pub starts_at: DateTime<Utc>,
}

/// The Event a viewing watched: its title, its sides when it has them, the
/// Carrier's Service Label when known, and the Event's start.
#[derive(Clone, Eq, PartialEq)]
pub struct WatchSubject {
    title: String,
    sides: Option<(String, String)>,
    label: Option<String>,
    starts_at: DateTime<Utc>,
}

impl WatchSubject {
    /// Any field holding `://` means no subject; an empty title too.
    fn project(text: SubjectText<'_>) -> Option<Self> {
        let title = project_text(text.title, LONG_TEXT_BYTES).filter(|title| !title.is_empty())?;
        let sides = match text.sides {
            Some((home, away)) => {
                let home = project_text(home, SHORT_TEXT_BYTES)?;
                let away = project_text(away, SHORT_TEXT_BYTES)?;
                (!home.is_empty() && !away.is_empty()).then_some((home, away))
            }
            None => None,
        };
        let label = match text.label {
            Some(label) => Some(project_text(label, SHORT_TEXT_BYTES)?).filter(|l| !l.is_empty()),
            None => None,
        };
        Some(Self {
            title,
            sides,
            label,
            starts_at: to_millis(text.starts_at),
        })
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn home(&self) -> Option<&str> {
        self.sides.as_ref().map(|(home, _)| home.as_str())
    }

    pub fn away(&self) -> Option<&str> {
        self.sides.as_ref().map(|(_, away)| away.as_str())
    }

    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    fn text(&self) -> SubjectText<'_> {
        SubjectText {
            title: &self.title,
            sides: self
                .sides
                .as_ref()
                .map(|(home, away)| (home.as_str(), away.as_str())),
            label: self.label.as_deref(),
            starts_at: self.starts_at,
        }
    }
}

impl Debug for WatchSubject {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("WatchSubject(..)")
    }
}

/// What a viewing watched, made safe for upload when it is created.
#[derive(Clone, Eq, PartialEq)]
pub struct WatchedChannel {
    name: String,
    group: String,
    subject: Option<WatchSubject>,
}

impl WatchedChannel {
    /// Projects Channel and Event text: control characters are removed,
    /// the text is cut on a character boundary to its byte limit, and
    /// surrounding whitespace is trimmed. A name or group holding `://`, or an
    /// empty name, makes no record; a subject field holding `://` makes no
    /// subject.
    pub fn new(name: &str, group: &str, subject: Option<SubjectText<'_>>) -> Option<Self> {
        Some(Self {
            name: project_text(name, LONG_TEXT_BYTES).filter(|name| !name.is_empty())?,
            group: project_text(group, SHORT_TEXT_BYTES)?,
            subject: subject.and_then(WatchSubject::project),
        })
    }

    /// The Channel's display base name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The exact Channel Group, empty when the Channel has none.
    pub fn group(&self) -> &str {
        &self.group
    }

    pub const fn subject(&self) -> Option<&WatchSubject> {
        self.subject.as_ref()
    }

    /// Whether projecting this text again changes nothing, as for every
    /// value [`Self::new`] made.
    fn is_projected(&self) -> bool {
        Self::new(
            &self.name,
            &self.group,
            self.subject.as_ref().map(WatchSubject::text),
        )
        .as_ref()
            == Some(self)
    }
}

impl Debug for WatchedChannel {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WatchedChannel")
            .field("subject", &self.subject.is_some())
            .finish_non_exhaustive()
    }
}

/// One viewing: a stretch in which the viewer watched one Channel, in any of
/// its Quality Variants. Also the checkpoint of the viewing still open.
#[derive(Clone, Eq, PartialEq)]
pub struct WatchRecord {
    id: WatchRecordId,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    watched_seconds: u32,
    channel: WatchedChannel,
}

impl WatchRecord {
    /// Instants keep millisecond precision. `watched_seconds` must fit in
    /// the span from `started_at` to `ended_at`.
    pub fn new(
        id: WatchRecordId,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
        watched_seconds: u32,
        channel: WatchedChannel,
    ) -> Self {
        let record = Self {
            id,
            started_at: to_millis(started_at),
            ended_at: to_millis(ended_at),
            watched_seconds,
            channel,
        };
        debug_assert!(record.is_consistent());
        record
    }

    pub const fn id(&self) -> &WatchRecordId {
        &self.id
    }

    /// The wall-clock instant of the viewing's first confirmed picture.
    pub const fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    /// The last moment the picture was confirmed playing.
    pub const fn ended_at(&self) -> DateTime<Utc> {
        self.ended_at
    }

    /// Whole seconds of confirmed playing.
    pub const fn watched_seconds(&self) -> u32 {
        self.watched_seconds
    }

    pub const fn channel(&self) -> &WatchedChannel {
        &self.channel
    }

    fn is_consistent(&self) -> bool {
        self.started_at <= self.ended_at
            && i64::from(self.watched_seconds)
                <= self
                    .ended_at
                    .signed_duration_since(self.started_at)
                    .num_seconds()
    }
}

impl Debug for WatchRecord {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WatchRecord")
            .field("watched_seconds", &self.watched_seconds)
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

/// The closed records, oldest first in the order they closed.
#[derive(Default, Eq, PartialEq)]
pub struct WatchHistory {
    records: Vec<WatchRecord>,
}

impl WatchHistory {
    pub fn records(&self) -> &[WatchRecord] {
        &self.records
    }
}

impl Debug for WatchHistory {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WatchHistory")
            .field("records", &self.records.len())
            .finish()
    }
}

/// Whether Watch History can be read and changed in this run.
#[derive(Clone, Debug)]
pub enum WatchHistoryState {
    /// Not read yet.
    Loading,
    /// Read as version 1, with any leftover checkpoint settled.
    Ready(Arc<WatchHistory>),
    /// This build cannot read the files, or they could not be read safely:
    /// recording is off for the run. A write that fails later leaves the
    /// state as it is, so a history that loaded stays clearable.
    Off,
}

/// A safe failure that holds neither a path nor Channel text. Any of them
/// turns recording off for the run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WatchHistoryError {
    #[error("Watch History storage is unavailable")]
    Unavailable,
    #[error("Watch History storage has insufficient capacity")]
    Capacity,
    #[error("Watch History storage is not private")]
    UnsafeLayout,
    #[error("Watch History is stored in a form this build cannot read")]
    Unreadable,
}

impl From<ConfigurationStoreError> for WatchHistoryError {
    fn from(error: ConfigurationStoreError) -> Self {
        match error {
            ConfigurationStoreError::Unavailable => Self::Unavailable,
            ConfigurationStoreError::Capacity => Self::Capacity,
            ConfigurationStoreError::UnsafeLayout => Self::UnsafeLayout,
            // The only corrupt read is a file over its size cap, whose
            // version cannot be established.
            ConfigurationStoreError::Corrupt => Self::Unreadable,
        }
    }
}

pub(crate) struct WatchHistoryStore {
    active: StdMutex<Arc<WatchHistory>>,
    loaded: StdMutex<Option<Result<(), WatchHistoryError>>>,
    /// Follows `active` once the load has settled.
    state: watch::Sender<WatchHistoryState>,
    /// Serializes loads and writes; each runs on the blocking pool.
    pub(crate) mutation: Arc<Mutex<()>>,
}

impl WatchHistoryStore {
    pub(crate) fn new() -> Self {
        Self {
            active: StdMutex::default(),
            loaded: StdMutex::default(),
            state: watch::channel(WatchHistoryState::Loading).0,
            mutation: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<WatchHistory> {
        Arc::clone(&self.active.lock().unwrap())
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<WatchHistoryState> {
        self.state.subscribe()
    }

    /// Makes `records` the history and tells subscribers, once the load has
    /// settled.
    fn publish(&self, records: Vec<WatchRecord>) {
        let history = Arc::new(WatchHistory { records });
        *self.active.lock().unwrap() = Arc::clone(&history);
        self.state.send_if_modified(|state| match state {
            WatchHistoryState::Ready(_) => {
                *state = WatchHistoryState::Ready(history);
                true
            }
            WatchHistoryState::Loading | WatchHistoryState::Off => false,
        });
    }

    /// Reads both files once. A leftover checkpoint becomes a record as it
    /// is, unless the history already holds its id; otherwise it is only
    /// removed. The outcome is kept for the run, and subscribers see it only
    /// once the checkpoint is settled.
    pub(crate) fn load(&self, root: &Path) -> Result<Arc<WatchHistory>, WatchHistoryError> {
        let mut loaded = self.loaded.lock().unwrap();
        let outcome = *loaded.get_or_insert_with(|| {
            let outcome = self.read_and_settle(root);
            self.state.send_replace(match outcome {
                Ok(()) => WatchHistoryState::Ready(self.snapshot()),
                Err(_) => WatchHistoryState::Off,
            });
            outcome
        });
        drop(loaded);
        outcome.map(|()| self.snapshot())
    }

    fn read_and_settle(&self, root: &Path) -> Result<(), WatchHistoryError> {
        ensure_private_directory(root)?;
        // Read both before writing either: if one cannot be read as version
        // 1, neither file is touched.
        let history =
            read_version_1::<HistoryFile<'static>>(root, HISTORY_FILE, MAX_HISTORY_BYTES)?;
        let open = read_version_1::<OpenFile<'static>>(root, OPEN_FILE, MAX_OPEN_BYTES)?;
        self.publish(match history {
            Stored::Parsed(file) => file.into_records(),
            Stored::Missing | Stored::Broken => Vec::new(),
        });
        match open {
            Stored::Missing => Ok(()),
            Stored::Parsed(open) => match open.viewing.into_record() {
                Some(viewing) => self.append(root, viewing),
                None => remove_checkpoint(root),
            },
            Stored::Broken => remove_checkpoint(root),
        }
    }

    pub(crate) fn checkpoint(
        &self,
        root: &Path,
        viewing: &WatchRecord,
    ) -> Result<(), WatchHistoryError> {
        self.ready()?;
        let bytes = serde_json::to_vec(&OpenFile {
            version: VERSION,
            viewing: RecordJson::from(viewing),
        })
        .map_err(|_| WatchHistoryError::Unavailable)?;
        let directory = activate_private_file(root, OPEN_FILE, OPEN_PENDING_FILE, &bytes)?;
        sync_private_directory(&directory)?;
        Ok(())
    }

    /// Safe to repeat: a record whose id the history holds is not added again.
    pub(crate) fn close(&self, root: &Path, record: WatchRecord) -> Result<(), WatchHistoryError> {
        self.ready()?;
        self.append(root, record)
    }

    /// Empties the history. Refused, with every file untouched, unless it
    /// loaded as version 1. The checkpoint goes first: a stop before the
    /// history is emptied leaves a clear that can be repeated, never a
    /// checkpoint the next load turns back into a record.
    pub(crate) fn clear(&self, root: &Path) -> Result<(), WatchHistoryError> {
        self.clear_with_directory_sync(root, sync_private_directory)
    }

    fn clear_with_directory_sync(
        &self,
        root: &Path,
        sync_directory: impl FnOnce(&File) -> Result<(), ConfigurationStoreError>,
    ) -> Result<(), WatchHistoryError> {
        self.ready()?;
        remove_checkpoint(root)?;
        // A write interrupted by a crash can leave either pending file, and
        // both hold viewing data. Activating the history removes its own.
        remove_private_file(root, OPEN_PENDING_FILE)?;
        let bytes = serde_json::to_vec(&HistoryFile {
            version: VERSION,
            records: Vec::new(),
        })
        .map_err(|_| WatchHistoryError::Unavailable)?;
        let directory = activate_private_file(root, HISTORY_FILE, HISTORY_PENDING_FILE, &bytes)?;
        let synced = sync_directory(&directory);
        // The empty history is active even if its durability is uncertain,
        // so a later close cannot bring back what it replaced.
        self.publish(Vec::new());
        Ok(synced?)
    }

    fn ready(&self) -> Result<(), WatchHistoryError> {
        self.loaded
            .lock()
            .unwrap()
            .unwrap_or(Err(WatchHistoryError::Unavailable))
    }

    /// Writes and syncs the history first; only then removes the checkpoint.
    fn append(&self, root: &Path, record: WatchRecord) -> Result<(), WatchHistoryError> {
        let current = self.snapshot();
        if !current.records.iter().any(|stored| stored.id == record.id) {
            let mut records = Vec::with_capacity(current.records.len() + 1);
            let keep_from = (current.records.len() + 1).saturating_sub(MAX_WATCH_RECORDS);
            records.extend(current.records[keep_from..].iter().cloned());
            records.push(record);
            let bytes = serde_json::to_vec(&HistoryFile {
                version: VERSION,
                records: records.iter().map(RecordJson::from).collect(),
            })
            .map_err(|_| WatchHistoryError::Unavailable)?;
            let directory =
                activate_private_file(root, HISTORY_FILE, HISTORY_PENDING_FILE, &bytes)?;
            // The new history is active even if its durability is uncertain.
            self.publish(records);
            sync_private_directory(&directory)?;
        }
        remove_checkpoint(root)
    }
}

fn remove_checkpoint(root: &Path) -> Result<(), WatchHistoryError> {
    Ok(remove_private_file(root, OPEN_FILE)?)
}

/// The one text projection every Watch History field passes through when a
/// record is created. Records are uploaded as they are, and one field an
/// upload refuses would fail its whole batch, so text is made safe once,
/// here. `None` refuses text holding `://`. Whitespace and the
/// byte order mark, which JavaScript's `trim()` also removes, are trimmed
/// after the cut, so projecting the result again changes nothing.
fn project_text(text: &str, max_bytes: usize) -> Option<String> {
    let visible: String = text.chars().filter(|c| !c.is_control()).collect();
    if visible.contains("://") {
        return None;
    }
    let mut end = visible.len().min(max_bytes);
    while !visible.is_char_boundary(end) {
        end -= 1;
    }
    let trimmed = visible[..end].trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    Some(trimmed.to_owned())
}

fn to_millis(instant: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(instant.timestamp_millis()).unwrap_or(instant)
}

enum Stored<T> {
    Missing,
    /// Version 1 that fails the strict parse as a whole: an empty history,
    /// replaced by the next write, or a checkpoint that is removed.
    Broken,
    Parsed(T),
}

/// Establishes the version before anything else, without rejecting unknown
/// fields. Anything but version 1, or a version that cannot be established,
/// is unreadable and must be left untouched: it may be a newer build's
/// history, which running an older build must not destroy.
fn read_version_1<T: DeserializeOwned>(
    root: &Path,
    name: &str,
    max_bytes: usize,
) -> Result<Stored<T>, WatchHistoryError> {
    let Some(bytes) = read_private_file(&root.join(name), max_bytes as u64)? else {
        return Ok(Stored::Missing);
    };
    let VersionProbe(version) =
        serde_json::from_slice(&bytes).map_err(|_| WatchHistoryError::Unreadable)?;
    if version != VERSION {
        return Err(WatchHistoryError::Unreadable);
    }
    Ok(serde_json::from_slice(&bytes).map_or(Stored::Broken, Stored::Parsed))
}

/// The `version` of a JSON object that states one. Unlike a derived struct,
/// it never reads an array such as `[1]` positionally.
struct VersionProbe(u64);

impl<'de> Deserialize<'de> for VersionProbe {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = VersionProbe;

            fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object with a version")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<VersionProbe, A::Error> {
                let mut version = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key != "version" {
                        map.next_value::<IgnoredAny>()?;
                    } else if version.replace(map.next_value()?).is_some() {
                        return Err(de::Error::duplicate_field("version"));
                    }
                }
                version
                    .map(VersionProbe)
                    .ok_or_else(|| de::Error::missing_field("version"))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HistoryFile<'a> {
    version: u64,
    records: Vec<RecordJson<'a>>,
}

impl HistoryFile<'_> {
    /// Drops only the records this build could not have written, and keeps
    /// the newest [`MAX_WATCH_RECORDS`] of the rest. Each record is checked
    /// on its own, so one bad record costs only itself.
    fn into_records(self) -> Vec<WatchRecord> {
        let mut records: Vec<WatchRecord> = self
            .records
            .into_iter()
            .filter_map(RecordJson::into_record)
            .collect();
        records.drain(..records.len().saturating_sub(MAX_WATCH_RECORDS));
        records
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OpenFile<'a> {
    version: u64,
    viewing: RecordJson<'a>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordJson<'a> {
    id: Cow<'a, str>,
    started_at: Stamp,
    ended_at: Stamp,
    watched_seconds: u32,
    channel_name: Cow<'a, str>,
    group: Cow<'a, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<SubjectJson<'a>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubjectJson<'a> {
    title: Cow<'a, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    home: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    away: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<Cow<'a, str>>,
    starts_at: Stamp,
}

impl<'a> From<&'a WatchRecord> for RecordJson<'a> {
    fn from(record: &'a WatchRecord) -> Self {
        Self {
            id: Cow::Borrowed(record.id.as_str()),
            started_at: record.started_at.into(),
            ended_at: record.ended_at.into(),
            watched_seconds: record.watched_seconds,
            channel_name: Cow::Borrowed(&record.channel.name),
            group: Cow::Borrowed(&record.channel.group),
            subject: record.channel.subject.as_ref().map(|subject| SubjectJson {
                title: Cow::Borrowed(&subject.title),
                home: subject.home().map(Cow::Borrowed),
                away: subject.away().map(Cow::Borrowed),
                label: subject.label().map(Cow::Borrowed),
                starts_at: subject.starts_at.into(),
            }),
        }
    }
}

impl RecordJson<'_> {
    /// Accepts only what this build could have written.
    fn into_record(self) -> Option<WatchRecord> {
        let subject = match self.subject {
            Some(subject) => Some(WatchSubject {
                title: subject.title.into_owned(),
                sides: match (subject.home, subject.away) {
                    (Some(home), Some(away)) => Some((home.into_owned(), away.into_owned())),
                    (None, None) => None,
                    _ => return None,
                },
                label: subject.label.map(Cow::into_owned),
                starts_at: subject.starts_at.instant()?,
            }),
            None => None,
        };
        let record = WatchRecord {
            id: WatchRecordId::parse(self.id)?,
            started_at: self.started_at.instant()?,
            ended_at: self.ended_at.instant()?,
            watched_seconds: self.watched_seconds,
            channel: WatchedChannel {
                name: self.channel_name.into_owned(),
                group: self.group.into_owned(),
                subject,
            },
        };
        (record.is_consistent() && record.channel.is_projected()).then_some(record)
    }
}

/// A UTC instant as written: RFC 3339 with `Z` and exactly three fractional
/// digits. It is checked per record, so one bad instant drops only its
/// record.
#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct Stamp(String);

impl From<DateTime<Utc>> for Stamp {
    fn from(instant: DateTime<Utc>) -> Self {
        Self(instant.to_rfc3339_opts(SecondsFormat::Millis, true))
    }
}

impl Stamp {
    /// The instant, only when this text is exactly what the writer makes of
    /// it: a leap second, an offset or another precision is refused.
    fn instant(&self) -> Option<DateTime<Utc>> {
        let instant = to_millis(DateTime::parse_from_rfc3339(&self.0).ok()?.to_utc());
        (Self::from(instant).0 == self.0).then_some(instant)
    }
}

#[cfg(test)]
#[path = "watch_history/tests.rs"]
mod tests;
