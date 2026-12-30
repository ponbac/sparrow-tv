//! Durable preferences shared by the installed Guide's Activities.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Write},
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use sparrow_core::{ChannelQuality, Interest, SearchTerm};
use sparrow_language::Language;
use tokio::sync::{Mutex, watch};

use crate::{
    config_store::{
        ConfigurationStoreError, activate_private_file, ensure_private_directory,
        open_private_directory, read_private_file, sync_private_directory,
    },
    taste::HomeTaste,
};

const PREFERENCES_FILE: &str = "guide-preferences.json";
const PENDING_FILE: &str = ".guide-preferences.pending";
const APPEARANCE_FILE: &str = "appearance-v1.json";
const GROUP_ORDER_FILE: &str = "group-order-v1.json";
const SEARCHES_FILE: &str = "recent-searches-v1.json";
const HOME_FILE: &str = "home-v1.json";
const UPDATES_FILE: &str = "updates-v1.json";
const MAX_HOME_BYTES: usize = 256 * 1024;
const MAX_SEARCHES: usize = 8;
const MAX_SEARCHES_BYTES: usize = 16 * 1024;
const VERSION: u8 = 1;
const MAX_GROUP_BYTES: usize = 1024;
const MAX_FAMILY_UTF16: usize = 4096;
const MAX_RECORD_ITEMS: usize = 10_000;
const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// Device-wide appearance of the Shield Guide.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuideBackdrop {
    Flat,
    ChannelTint,
    AuroraDrift,
    #[default]
    #[serde(other)]
    NordicGradient,
}

/// A Guide preference snapshot. Names, family keys and searches stay out of
/// diagnostics.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct GuidePreferences {
    appearance: AppearanceRecord,
    excluded_groups: HashSet<String>,
    group_order: Vec<String>,
    variant_preferences: HashMap<String, ChannelQuality>,
    recent_searches: Arc<[String]>,
    home: HomeTaste,
    updates: UpdatesRecord,
}

impl GuidePreferences {
    pub const fn backdrop(&self) -> GuideBackdrop {
        self.appearance.backdrop
    }

    pub fn ambient_light(&self) -> bool {
        !self.appearance.ambient_disabled
    }

    pub const fn language(&self) -> Language {
        self.appearance.language
    }

    pub const fn automatic_updates(&self) -> bool {
        self.updates.automatic
    }

    pub fn excluded_groups(&self) -> &HashSet<String> {
        &self.excluded_groups
    }

    /// Exact group names, first to last. Empty follows the catalog.
    pub fn group_order(&self) -> &[String] {
        &self.group_order
    }

    /// Keys are the v1 WebView strings produced by JSON.stringify([group, foldedTitle]).
    pub fn variant_preferences(&self) -> &HashMap<String, ChannelQuality> {
        &self.variant_preferences
    }

    /// Projects canonical v1 keys as exact group names and already folded titles.
    pub fn variant_choices(&self) -> impl Iterator<Item = (String, String, ChannelQuality)> + '_ {
        self.variant_preferences
            .iter()
            .filter_map(|(family, quality)| {
                let [group, title] = serde_json::from_str::<[String; 2]>(family).ok()?;
                let canonical = serde_json::to_string(&[&group, &title]).ok()?;
                (canonical == *family).then_some((group, title, *quality))
            })
    }

    /// What the viewer searched for on this device, newest first.
    pub fn recent_searches(&self) -> &Arc<[String]> {
        &self.recent_searches
    }

    pub fn home(&self) -> &HomeTaste {
        &self.home
    }

    fn remember_search(&mut self, search: &str) -> Result<(), GuidePreferenceError> {
        let search = search.trim();
        let term = SearchTerm::parse(search).map_err(|_| GuidePreferenceError::Invalid)?;
        let earlier = self
            .recent_searches
            .iter()
            .filter(|earlier| SearchTerm::parse(earlier.as_str()).ok().as_ref() != Some(&term));
        self.recent_searches = std::iter::once(&search.to_owned())
            .chain(earlier)
            .take(MAX_SEARCHES)
            .cloned()
            .collect();
        Ok(())
    }

    fn apply(&mut self, change: GuidePreferenceChange) -> Result<(), GuidePreferenceError> {
        match change {
            GuidePreferenceChange::SetGroupVisibility { name, hidden } => {
                if !valid_group(&name) {
                    return Err(GuidePreferenceError::Invalid);
                }
                if hidden {
                    self.excluded_groups.insert(name);
                    if self.excluded_groups.len() > MAX_RECORD_ITEMS {
                        return Err(GuidePreferenceError::Invalid);
                    }
                } else {
                    self.excluded_groups.remove(&name);
                }
            }
            GuidePreferenceChange::ShowAllGroups => self.excluded_groups.clear(),
            GuidePreferenceChange::PreferVariant {
                group,
                normalized_title,
                quality,
            } => {
                if !valid_group(&group)
                    || normalized_title
                        .encode_utf16()
                        .take(MAX_FAMILY_UTF16 + 1)
                        .count()
                        > MAX_FAMILY_UTF16
                {
                    return Err(GuidePreferenceError::Invalid);
                }
                let family = serde_json::to_string(&[group, normalized_title])
                    .map_err(|_| GuidePreferenceError::Unavailable)?;
                if !valid_family(&family)
                    || (self.variant_preferences.len() >= MAX_RECORD_ITEMS
                        && !self.variant_preferences.contains_key(&family))
                {
                    return Err(GuidePreferenceError::Invalid);
                }
                self.variant_preferences.insert(family, quality);
            }
        }
        Ok(())
    }
}

/// Changes are applied in order to the latest active snapshot in one write.
pub enum GuidePreferenceChange {
    SetGroupVisibility {
        name: String,
        hidden: bool,
    },
    ShowAllGroups,
    PreferVariant {
        group: String,
        /// The title already folded according to the Guide's v1 key rules.
        normalized_title: String,
        quality: ChannelQuality,
    },
}

/// A safe failure that contains neither a file path nor preference data.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GuidePreferenceError {
    #[error("Guide preferences could not be accessed")]
    Unavailable,
    #[error("Guide preference storage has insufficient capacity")]
    Capacity,
    #[error("Guide preference storage is not private")]
    UnsafeLayout,
    #[error("Guide preferences exceed the supported limits")]
    Invalid,
}

impl From<ConfigurationStoreError> for GuidePreferenceError {
    fn from(error: ConfigurationStoreError) -> Self {
        match error {
            ConfigurationStoreError::Unavailable => Self::Unavailable,
            ConfigurationStoreError::Capacity => Self::Capacity,
            ConfigurationStoreError::UnsafeLayout => Self::UnsafeLayout,
            ConfigurationStoreError::Corrupt => Self::Invalid,
        }
    }
}

/// Each operation replaces one private record atomically. Earlier Guide builds
/// reject unknown fields in their record, so everything newer has its own file.
pub enum GuidePreferenceWrite {
    Guide(Vec<GuidePreferenceChange>),
    SetGroupOrder(Vec<String>),
    /// Puts a search first among the recent ones.
    RememberSearch(String),
    ClearSearches,
    /// Follows a team, or stops following it.
    FollowTeam {
        team: String,
        follow: bool,
    },
    /// What to show on Home of the sport or league with this key.
    SetInterest {
        key: String,
        interest: Option<Interest>,
    },
    /// Adds viewing time to each of the keys. `day` counts from 1970.
    Watched {
        keys: Vec<String>,
        minutes: u32,
        day: u32,
    },
    SetBackdrop(GuideBackdrop),
    SetAmbientLight {
        enabled: bool,
    },
    SetLanguage(Language),
    SetAutomaticUpdates(bool),
}

impl From<Vec<GuidePreferenceChange>> for GuidePreferenceWrite {
    fn from(changes: Vec<GuidePreferenceChange>) -> Self {
        Self::Guide(changes)
    }
}

pub(crate) struct GuidePreferenceStore {
    active: watch::Sender<Arc<GuidePreferences>>,
    loaded: OnceLock<()>,
    directory_sync_pending: AtomicBool,
    pub(crate) mutation: Arc<Mutex<()>>,
}

impl GuidePreferenceStore {
    pub(crate) fn new() -> Self {
        Self {
            active: watch::channel(Arc::new(GuidePreferences::default())).0,
            loaded: OnceLock::new(),
            directory_sync_pending: AtomicBool::new(false),
            mutation: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<GuidePreferences> {
        self.active.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<GuidePreferences>> {
        self.active.subscribe()
    }

    pub(crate) fn loaded_snapshot(&self) -> Option<Arc<GuidePreferences>> {
        self.loaded.get().map(|()| self.snapshot())
    }

    /// Initial reads and mutations hold the same owned mutation guard.
    pub(crate) fn load(&self, root: &Path) -> Result<Arc<GuidePreferences>, GuidePreferenceError> {
        if let Some(loaded) = self.loaded_snapshot() {
            return Ok(loaded);
        }
        ensure_private_directory(root)?;
        let record = match read_private_file(&root.join(PREFERENCES_FILE), MAX_RECORD_BYTES as u64)
        {
            Ok(record) => record,
            Err(ConfigurationStoreError::Corrupt) => None,
            Err(error) => return Err(error.into()),
        };
        let mut recovered = record
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<PreferenceRecord<'_>>(bytes).ok())
            .and_then(PreferenceRecord::into_preferences)
            .unwrap_or_default();
        recovered.appearance = AppearanceRecord::read(root)?;
        // An unreadable order must not cost the viewer their hidden groups.
        recovered.group_order =
            read_private_file(&root.join(GROUP_ORDER_FILE), MAX_RECORD_BYTES as u64)
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice::<GroupOrderRecord>(&bytes).ok())
                .map(|record| record.groups.into_owned())
                .filter(|order| valid_order(order))
                .unwrap_or_default();
        let searches: Vec<String> =
            read_private_file(&root.join(SEARCHES_FILE), MAX_SEARCHES_BYTES as u64)
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
        for search in searches.iter().rev() {
            // Skips a damaged entry and keeps the others.
            recovered.remember_search(search).ok();
        }
        recovered.home = read_private_file(&root.join(HOME_FILE), MAX_HOME_BYTES as u64)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        recovered.updates = read_private_file(&root.join(UPDATES_FILE), 4096)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if recovered != GuidePreferences::default() {
            self.active.send_replace(Arc::new(recovered));
        }
        self.loaded.set(()).ok();
        Ok(self.snapshot())
    }

    pub(crate) fn update(
        &self,
        root: &Path,
        changes: GuidePreferenceWrite,
    ) -> Result<Arc<GuidePreferences>, GuidePreferenceError> {
        self.update_with_directory_sync(root, changes, sync_private_directory)
    }

    fn update_with_directory_sync(
        &self,
        root: &Path,
        changes: GuidePreferenceWrite,
        sync_directory: impl FnOnce(&File) -> Result<(), ConfigurationStoreError>,
    ) -> Result<Arc<GuidePreferences>, GuidePreferenceError> {
        let previous = self.load(root)?;
        let mut next = (*previous).clone();
        let record = match changes {
            GuidePreferenceWrite::Guide(changes) => {
                for change in changes {
                    next.apply(change)?;
                }
                Record::Guide
            }
            GuidePreferenceWrite::SetGroupOrder(order) => {
                if !valid_order(&order) {
                    return Err(GuidePreferenceError::Invalid);
                }
                next.group_order = order;
                Record::GroupOrder
            }
            GuidePreferenceWrite::RememberSearch(search) => {
                next.remember_search(&search)?;
                Record::Searches
            }
            GuidePreferenceWrite::ClearSearches => {
                next.recent_searches = Arc::default();
                Record::Searches
            }
            GuidePreferenceWrite::FollowTeam { team, follow } => {
                next.home.follow(team, follow);
                Record::Home
            }
            GuidePreferenceWrite::SetInterest { key, interest } => {
                next.home.set_interest(key, interest);
                Record::Home
            }
            GuidePreferenceWrite::Watched { keys, minutes, day } => {
                next.home.watched(keys, minutes, day);
                Record::Home
            }
            GuidePreferenceWrite::SetBackdrop(value) => {
                next.appearance.backdrop = value;
                Record::Appearance
            }
            GuidePreferenceWrite::SetAmbientLight { enabled } => {
                next.appearance.ambient_disabled = !enabled;
                Record::Appearance
            }
            GuidePreferenceWrite::SetLanguage(language) => {
                next.appearance.language = language;
                Record::Appearance
            }
            GuidePreferenceWrite::SetAutomaticUpdates(automatic) => {
                next.updates.automatic = automatic;
                Record::Updates
            }
        };
        let (next, synced) = if next == *previous {
            if !self.directory_sync_pending.load(Ordering::Relaxed) {
                return Ok(previous);
            }
            ensure_private_directory(root)?;
            let directory = open_private_directory(root)?;
            (previous, sync_directory(&directory))
        } else {
            let (filename, bytes) = record.encode(&next)?;
            let directory = activate_private_file(root, filename, PENDING_FILE, &bytes)?;
            let synced = sync_directory(&directory);
            let next = Arc::new(next);
            // The new record is already active even if its durability is uncertain.
            self.active.send_replace(Arc::clone(&next));
            (next, synced)
        };
        self.directory_sync_pending
            .store(synced.is_err(), Ordering::Relaxed);
        synced?;
        Ok(next)
    }
}

/// The private file that holds a preference.
enum Record {
    Guide,
    GroupOrder,
    Appearance,
    Searches,
    Home,
    Updates,
}

impl Record {
    fn encode(
        self,
        preferences: &GuidePreferences,
    ) -> Result<(&'static str, Vec<u8>), GuidePreferenceError> {
        Ok(match self {
            Self::Guide => (
                PREFERENCES_FILE,
                encode_record(&PreferenceRecord::from(preferences), MAX_RECORD_BYTES)?,
            ),
            Self::GroupOrder => {
                let groups = Cow::Borrowed(preferences.group_order());
                let bytes = encode_record(&GroupOrderRecord { groups }, MAX_RECORD_BYTES)?;
                (GROUP_ORDER_FILE, bytes)
            }
            Self::Appearance => (
                APPEARANCE_FILE,
                encode_record(&preferences.appearance, MAX_RECORD_BYTES)?,
            ),
            Self::Searches => (
                SEARCHES_FILE,
                encode_record(&preferences.recent_searches, MAX_SEARCHES_BYTES)?,
            ),
            Self::Home => (HOME_FILE, encode_record(&preferences.home, MAX_HOME_BYTES)?),
            Self::Updates => (
                UPDATES_FILE,
                encode_record(&preferences.updates, MAX_RECORD_BYTES)?,
            ),
        })
    }
}

fn encode_record(
    record: &impl Serialize,
    maximum_bytes: usize,
) -> Result<Vec<u8>, GuidePreferenceError> {
    let mut output = RecordBuffer {
        bytes: Vec::new(),
        maximum_bytes,
    };
    serde_json::to_writer(&mut output, record).map_err(|error| {
        if error.io_error_kind() == Some(io::ErrorKind::InvalidData) {
            GuidePreferenceError::Invalid
        } else {
            GuidePreferenceError::Unavailable
        }
    })?;
    Ok(output.bytes)
}

fn valid_group(name: &str) -> bool {
    name.len() <= MAX_GROUP_BYTES && !name.chars().any(char::is_control)
}

fn valid_order(order: &[String]) -> bool {
    order.len() <= MAX_RECORD_ITEMS && order.iter().all(|name| valid_group(name))
}

fn valid_family(family: &str) -> bool {
    family.encode_utf16().count() <= MAX_FAMILY_UTF16
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
struct AppearanceRecord {
    backdrop: GuideBackdrop,
    ambient_disabled: bool,
    language: Language,
}

impl AppearanceRecord {
    fn read(root: &Path) -> Result<Self, ConfigurationStoreError> {
        match read_private_file(&root.join(APPEARANCE_FILE), 4096) {
            Ok(bytes) => Ok(bytes
                .as_deref()
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or_default()),
            Err(ConfigurationStoreError::Corrupt) => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }
}

/// The saved language, for what an app says before the catalog is open.
pub(crate) fn saved_language(root: &Path) -> Language {
    AppearanceRecord::read(root).unwrap_or_default().language
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
struct UpdatesRecord {
    automatic: bool,
}

#[derive(Deserialize, Serialize)]
struct GroupOrderRecord<'a> {
    groups: Cow<'a, [String]>,
}

// The v1 WebView keys and each value's field names are kept for a future importer.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PreferenceRecord<'a> {
    version: u8,
    #[serde(rename = "sparrow.board-group-exclusions:v1")]
    groups: GroupRecord<'a>,
    #[serde(rename = "sparrow.variant-preferences:v1")]
    variants: VariantRecord<'a>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GroupRecord<'a> {
    excluded: Vec<Cow<'a, str>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VariantRecord<'a> {
    preferences: Vec<VariantRecordEntry<'a>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VariantRecordEntry<'a> {
    family: Cow<'a, str>,
    #[serde(with = "StoredQuality")]
    quality: ChannelQuality,
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "ChannelQuality", rename_all = "lowercase")]
enum StoredQuality {
    Sd,
    Hd,
    Fhd,
    Uhd,
}

impl PreferenceRecord<'_> {
    fn into_preferences(self) -> Option<GuidePreferences> {
        if self.version != VERSION
            || self.groups.excluded.len() > MAX_RECORD_ITEMS
            || !self.groups.excluded.iter().all(|name| valid_group(name))
            || self.variants.preferences.len() > MAX_RECORD_ITEMS
            || !self
                .variants
                .preferences
                .iter()
                .all(|entry| valid_family(&entry.family))
        {
            return None;
        }
        Some(GuidePreferences {
            appearance: AppearanceRecord::default(),
            group_order: Vec::new(),
            updates: UpdatesRecord::default(),
            excluded_groups: self
                .groups
                .excluded
                .into_iter()
                .map(Cow::into_owned)
                .collect(),
            variant_preferences: self
                .variants
                .preferences
                .into_iter()
                .map(|entry| (entry.family.into_owned(), entry.quality))
                .collect(),
            recent_searches: Arc::default(),
            home: HomeTaste::default(),
        })
    }
}

impl<'a> From<&'a GuidePreferences> for PreferenceRecord<'a> {
    fn from(preferences: &'a GuidePreferences) -> Self {
        let mut excluded: Vec<_> = preferences
            .excluded_groups
            .iter()
            .map(|name| Cow::Borrowed(name.as_str()))
            .collect();
        excluded.sort_unstable();
        let mut variants: Vec<_> = preferences
            .variant_preferences
            .iter()
            .map(|(family, quality)| VariantRecordEntry {
                family: Cow::Borrowed(family.as_str()),
                quality: *quality,
            })
            .collect();
        variants.sort_unstable_by(|left, right| left.family.cmp(&right.family));
        Self {
            version: VERSION,
            groups: GroupRecord { excluded },
            variants: VariantRecord {
                preferences: variants,
            },
        }
    }
}

// Bound encoded bytes as well as individual entries, including JSON escaping.
struct RecordBuffer {
    bytes: Vec<u8>,
    maximum_bytes: usize,
}

impl Write for RecordBuffer {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        if chunk.len() > self.maximum_bytes - self.bytes.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.bytes.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_survives_reopen_without_changing_the_legacy_record() {
        let root = tempfile::tempdir().unwrap();
        let store = GuidePreferenceStore::new();
        store
            .update(
                root.path(),
                vec![GuidePreferenceChange::SetGroupVisibility {
                    name: "News".into(),
                    hidden: true,
                }]
                .into(),
            )
            .unwrap();
        let legacy = root.path().join(PREFERENCES_FILE);
        let bytes = std::fs::read(&legacy).unwrap();
        assert!(
            GuidePreferenceStore::new()
                .load(root.path())
                .unwrap()
                .ambient_light()
        );
        store
            .update(
                root.path(),
                GuidePreferenceWrite::SetBackdrop(GuideBackdrop::Flat),
            )
            .unwrap();
        // The backdrop layer predates the ambient field.
        std::fs::write(root.path().join(APPEARANCE_FILE), br#"{"backdrop":"flat"}"#).unwrap();
        let store = GuidePreferenceStore::new();
        let appearance = store.load(root.path()).unwrap();
        assert_eq!(appearance.backdrop(), GuideBackdrop::Flat);
        assert!(appearance.ambient_light());
        for _ in 0..2 {
            store
                .update(
                    root.path(),
                    GuidePreferenceWrite::SetAmbientLight { enabled: false },
                )
                .unwrap();
        }
        assert_eq!(std::fs::read(legacy).unwrap(), bytes);
        let reopened = GuidePreferenceStore::new().load(root.path()).unwrap();
        assert_eq!(reopened.backdrop(), GuideBackdrop::Flat);
        assert!(!reopened.ambient_light());
        assert!(reopened.excluded_groups().contains("News"));
    }

    #[test]
    fn the_language_survives_reopen_beside_the_rest_of_the_appearance() {
        let root = tempfile::tempdir().unwrap();
        let reopen = || GuidePreferenceStore::new().load(root.path()).unwrap();
        assert_eq!(saved_language(root.path()), Language::English);
        for write in [
            GuidePreferenceWrite::SetBackdrop(GuideBackdrop::Flat),
            GuidePreferenceWrite::SetLanguage(Language::Swedish),
        ] {
            GuidePreferenceStore::new()
                .update(root.path(), write)
                .unwrap();
        }
        assert_eq!(saved_language(root.path()), Language::Swedish);
        assert_eq!(reopen().language(), Language::Swedish);
        assert_eq!(reopen().backdrop(), GuideBackdrop::Flat);

        // Written by an earlier version, and by a later one with more languages.
        for record in [
            r#"{"backdrop":"flat","ambient_disabled":true}"#,
            r#"{"backdrop":"flat","ambient_disabled":true,"language":"fi"}"#,
        ] {
            std::fs::write(root.path().join(APPEARANCE_FILE), record).unwrap();
            assert_eq!(reopen().language(), Language::English);
            assert_eq!(reopen().backdrop(), GuideBackdrop::Flat);
            assert!(!reopen().ambient_light());
        }
    }

    #[test]
    fn automatic_updates_are_off_until_enabled_and_survive_reopen() {
        let root = tempfile::tempdir().unwrap();
        let reopen = || GuidePreferenceStore::new().load(root.path()).unwrap();
        assert!(!reopen().automatic_updates());
        for enabled in [true, false] {
            GuidePreferenceStore::new()
                .update(
                    root.path(),
                    GuidePreferenceWrite::SetAutomaticUpdates(enabled),
                )
                .unwrap();
            assert_eq!(reopen().automatic_updates(), enabled);
        }
    }

    #[test]
    fn recent_searches_are_bounded_and_leave_the_other_records_alone() {
        let root = tempfile::tempdir().unwrap();
        let store = GuidePreferenceStore::new();
        let remember = |search: &str| {
            store
                .update(
                    root.path(),
                    GuidePreferenceWrite::RememberSearch(search.into()),
                )
                .map(|preferences| preferences.recent_searches().to_vec())
        };
        assert_eq!(remember("harbor kings").unwrap(), ["harbor kings"]);
        remember("snooker").unwrap();
        assert_eq!(
            remember("  Harbor  Kings ").unwrap(),
            ["Harbor  Kings", "snooker"],
            "the same search moves to the top"
        );
        assert_eq!(
            remember(&"x".repeat(257)),
            Err(GuidePreferenceError::Invalid)
        );
        for n in 0..MAX_SEARCHES {
            remember(&format!("search {n}")).unwrap();
        }
        let kept = GuidePreferenceStore::new().load(root.path()).unwrap();
        assert_eq!(kept.recent_searches().len(), MAX_SEARCHES);
        assert_eq!(kept.recent_searches()[0], "search 7");
        assert!(!root.path().join(PREFERENCES_FILE).exists());
        assert!(!root.path().join(APPEARANCE_FILE).exists());

        store
            .update(root.path(), GuidePreferenceWrite::ClearSearches)
            .unwrap();
        let cleared = GuidePreferenceStore::new().load(root.path()).unwrap();
        assert!(cleared.recent_searches().is_empty());
        for (damaged, kept) in [
            ("not a list", vec![]),
            (r#"["", " ", "Gym", "gym", "court"]"#, vec!["Gym", "court"]),
        ] {
            std::fs::write(root.path().join(SEARCHES_FILE), damaged).unwrap();
            let recovered = GuidePreferenceStore::new().load(root.path()).unwrap();
            assert_eq!(recovered.recent_searches()[..], kept);
        }
    }

    #[test]
    fn followed_teams_and_habits_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let store = GuidePreferenceStore::new();
        let save = |write| store.update(root.path(), write).map(drop);
        let follow = |team: &str, follow| GuidePreferenceWrite::FollowTeam {
            team: team.into(),
            follow,
        };
        save(follow("Harbour United", true)).unwrap();
        save(follow("Rovers", true)).unwrap();
        save(follow("Rovers", false)).unwrap();
        let interest = |key: &str, interest| GuidePreferenceWrite::SetInterest {
            key: key.into(),
            interest,
        };
        save(interest("sport/Golf", Some(Interest::Hide))).unwrap();
        save(interest("sport/Darts", Some(Interest::Follow))).unwrap();
        save(interest("sport/Darts", None)).unwrap();
        save(GuidePreferenceWrite::Watched {
            keys: vec!["channel/1".into()],
            minutes: 5,
            day: 1000,
        })
        .unwrap();

        let reopened = GuidePreferenceStore::new().load(root.path()).unwrap();
        let home = reopened.home();
        assert_eq!(home.teams().collect::<Vec<_>>(), ["Harbour United"]);
        assert_eq!(home.habits(1000).collect::<Vec<_>>(), [("channel/1", 5.)]);
        let interests: Vec<_> = home.interests().collect();
        assert_eq!(interests, [("sport/Golf", Interest::Hide)]);

        std::fs::write(root.path().join(HOME_FILE), "damaged").unwrap();
        let recovered = GuidePreferenceStore::new().load(root.path()).unwrap();
        assert_eq!(recovered.home().teams().count(), 0);
    }

    #[test]
    fn a_post_rename_sync_failure_publishes_the_active_record_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        let store = GuidePreferenceStore::new();
        let mut changes = store.subscribe();
        let hide = || GuidePreferenceChange::SetGroupVisibility {
            name: "News".to_owned(),
            hidden: true,
        };

        let failed = store.update_with_directory_sync(root.path(), vec![hide()].into(), |_| {
            Err(ConfigurationStoreError::Capacity)
        });
        assert_eq!(failed.err(), Some(GuidePreferenceError::Capacity));
        assert!(changes.has_changed().unwrap());
        let active = changes.borrow_and_update().clone();
        assert!(active.excluded_groups().contains("News"));
        let reopened = GuidePreferenceStore::new().load(root.path()).unwrap();
        assert!(active.as_ref() == reopened.as_ref());

        let mut retried = false;
        let saved = store
            .update_with_directory_sync(root.path(), vec![hide()].into(), |directory| {
                retried = true;
                sync_private_directory(directory)
            })
            .unwrap();
        assert!(retried);
        assert!(Arc::ptr_eq(&active, &saved));
        assert!(!changes.has_changed().unwrap());
    }

    #[test]
    fn an_encoding_limit_reports_invalid_input() {
        let preferences = GuidePreferences::default();
        let preferences = PreferenceRecord::from(&preferences);
        let bytes = encode_record(&preferences, MAX_RECORD_BYTES).unwrap();
        assert_eq!(
            encode_record(&preferences, bytes.len() - 1),
            Err(GuidePreferenceError::Invalid)
        );
        assert_eq!(encode_record(&preferences, bytes.len()).unwrap(), bytes);
    }
}
