use std::{
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use chrono::{DateTime, Utc};

use super::{
    CoreError, GuideWindowChannel, InputField, InputReason, programmes::check_guide_window,
};

/// The most UTF-8 bytes Watch History stores of a Channel's base name.
pub const WATCH_HISTORY_NAME_BYTES: usize = 300;
/// The most UTF-8 bytes Watch History stores of a Channel Group.
pub const WATCH_HISTORY_GROUP_BYTES: usize = 150;

/// A Channel's base name as Watch History stores it (see
/// [`watch_history_text`]), or `None` when Watch History refuses to record
/// it: it holds `://`, or nothing is left. The recorder stores a name
/// through this, and the lookup compares catalog base names through it: a
/// Channel matches a [`WatchedChannelKey`] exactly when recording it would
/// store that key.
pub fn watch_history_name(name: &str) -> Option<String> {
    watch_history_text(name, WATCH_HISTORY_NAME_BYTES).filter(|name| !name.is_empty())
}

/// A Channel Group as Watch History stores it, or `None` when it holds
/// `://`, as [`watch_history_name`] stores a name. An empty group is the
/// group of a Channel without one.
pub fn watch_history_group(group: &str) -> Option<String> {
    watch_history_text(group, WATCH_HISTORY_GROUP_BYTES)
}

/// Text as Watch History stores it: control characters removed, cut on a
/// character boundary to at most `max_bytes`, and whitespace and the byte
/// order mark, which JavaScript's `trim()` also removes, trimmed at the
/// edges; or `None` for text holding `://` once control characters are
/// removed, before any cut. Records are uploaded as they are, and a link
/// an upload refuses would fail its whole batch. A Channel's name and
/// group go through [`watch_history_name`] and [`watch_history_group`],
/// which hold their limits; this is for the record's other text.
/// Projecting the result again changes nothing.
pub fn watch_history_text(text: &str, max_bytes: usize) -> Option<String> {
    let visible: String = text.chars().filter(|c| !c.is_control()).collect();
    if visible.contains("://") {
        return None;
    }
    let mut end = visible.len().min(max_bytes);
    while !visible.is_char_boundary(end) {
        end -= 1;
    }
    Some(
        visible[..end]
            .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .to_owned(),
    )
}

/// A Channel as Watch History names it: its Channel Group and its base
/// name, the name without a picture-quality token, as
/// [`watch_history_group`] and [`watch_history_name`] store them. Catalog
/// groups and base names are compared through the same two, so every
/// Channel that recording would store as the key matches it, however its
/// text differs in what the recorder removes or cuts.
///
/// The text is the owner's viewing, so `Debug` never prints it.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct WatchedChannelKey {
    group: String,
    name: String,
}

impl WatchedChannelKey {
    pub fn new(group: &str, name: &str) -> Self {
        Self {
            group: group.to_owned(),
            name: name.to_owned(),
        }
    }

    /// The Channel Group as Watch History stores it, empty for a Channel
    /// without one.
    pub fn group(&self) -> &str {
        &self.group
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Debug for WatchedChannelKey {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("WatchedChannelKey(..)")
    }
}

/// Watched Channels to find, best-ranked first, the most families to
/// answer, and the one bounded UTC window to read their Programmes in.
#[derive(Clone, Eq, PartialEq)]
pub struct WatchedFamilyQuery {
    keys: Vec<WatchedChannelKey>,
    limit: usize,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

impl WatchedFamilyQuery {
    /// The most keys one query takes: Watch History keeps 5,000 records, so
    /// it names no more Channels than that. A query walks each named
    /// Channel Group once, so its time is bounded by the catalog's size.
    pub const MAX_KEYS: usize = 5_000;

    /// Rejects more than [`Self::MAX_KEYS`] keys, and a window that is
    /// empty or longer than a guide window may be.
    pub fn new(
        keys: Vec<WatchedChannelKey>,
        limit: usize,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    ) -> Result<Self, CoreError> {
        if keys.len() > Self::MAX_KEYS {
            return Err(CoreError::InvalidInput {
                field: InputField::WatchedChannels,
                reason: InputReason::OutOfRange,
            });
        }
        check_guide_window(starts_at, ends_at)?;
        Ok(Self {
            keys,
            limit,
            starts_at,
            ends_at,
        })
    }

    /// The keys, best-ranked first.
    pub fn keys(&self) -> &[WatchedChannelKey] {
        &self.keys
    }

    /// The most families the query answers.
    pub const fn limit(&self) -> usize {
        self.limit
    }

    /// The inclusive start of the half-open window.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// The exclusive end of the half-open window.
    pub const fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }
}

impl Debug for WatchedFamilyQuery {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WatchedFamilyQuery")
            .field("keys", &self.keys.len())
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

/// The one ordinary Channel family some [`WatchedChannelKey`]s name: every
/// Quality Variant of it, in Channel Catalog order, with its Programmes in
/// the query's window, and every key that names it.
#[derive(Clone, Eq, PartialEq)]
pub struct WatchedFamily {
    channels: Arc<[GuideWindowChannel]>,
    keys: Vec<WatchedChannelKey>,
}

impl WatchedFamily {
    pub(crate) fn new(channels: Arc<[GuideWindowChannel]>, keys: Vec<WatchedChannelKey>) -> Self {
        debug_assert!(!channels.is_empty() && !keys.is_empty());
        Self { channels, keys }
    }

    pub fn number(&self) -> u32 {
        self.channels[0].channel().number()
    }

    pub fn channels(&self) -> &[GuideWindowChannel] {
        &self.channels
    }

    /// Every key that names the family, once each, best-ranked first. Two
    /// can: one Channel recorded before and after its provider changed the
    /// name's case or spacing.
    pub fn keys(&self) -> &[WatchedChannelKey] {
        &self.keys
    }
}

impl Debug for WatchedFamily {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WatchedFamily")
            .field("channels", &self.channels.len())
            .field("keys", &self.keys.len())
            .finish_non_exhaustive()
    }
}
