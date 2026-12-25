use std::sync::Arc;

use chrono::{DateTime, Utc};

use super::{
    ChannelId, ChannelQuery, ChannelSummary, CoreError, InputField, InputReason, SharedText,
};

/// One source-derived Programme associated with a Channel in this catalog generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgrammeSummary {
    channel_id: ChannelId,
    title: SharedText,
    description: Option<SharedText>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

impl ProgrammeSummary {
    pub(crate) fn new(
        channel_id: ChannelId,
        title: SharedText,
        description: Option<SharedText>,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    ) -> Self {
        Self {
            channel_id,
            title,
            description,
            starts_at,
            ends_at,
        }
    }

    /// Returns the opaque Channel Identifier associated with this Programme.
    pub fn channel_id(&self) -> &ChannelId {
        &self.channel_id
    }

    /// Returns the normalized Programme title supplied by the EPG Source.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    /// Returns the optional normalized Programme description.
    pub fn description(&self) -> Option<&str> {
        self.description.as_ref().map(SharedText::as_str)
    }

    /// Returns the Programme start instant normalized to UTC.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// Returns the Programme end instant normalized to UTC.
    pub const fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }
}

const MAX_COMPACT_PROGRAMME_TITLE_BYTES: usize = 256;

/// One compact Programme search match paired with its owning Channel.
///
/// Search hits deliberately omit the source description so the bounded result
/// lane cannot retain or serialize arbitrarily large XMLTV fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgrammeSearchHit {
    channel: ChannelSummary,
    title: SharedText,
    title_truncated: bool,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

impl ProgrammeSearchHit {
    /// The largest normalized Programme title included in a search response.
    pub const MAX_TITLE_BYTES: usize = MAX_COMPACT_PROGRAMME_TITLE_BYTES;

    pub(crate) fn from_bounded(
        channel: ChannelSummary,
        title: SharedText,
        title_truncated: bool,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    ) -> Self {
        debug_assert!(title.as_str().len() <= MAX_COMPACT_PROGRAMME_TITLE_BYTES);
        Self {
            channel,
            title,
            title_truncated,
            starts_at,
            ends_at,
        }
    }

    /// Returns the browser-safe Channel that owns this Programme.
    pub const fn channel(&self) -> &ChannelSummary {
        &self.channel
    }

    /// Returns the bounded normalized Programme title supplied by the EPG Source.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    /// Reports whether the source title exceeded the search projection bound.
    pub const fn title_truncated(&self) -> bool {
        self.title_truncated
    }

    /// Returns the Programme start instant normalized to UTC.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// Returns the Programme end instant normalized to UTC.
    pub const fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }
}

/// Bounded Programme metadata projected specifically for one guide row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuideProgramme {
    title: SharedText,
    title_truncated: bool,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

impl GuideProgramme {
    /// The largest normalized Programme title included in a guide response.
    pub const MAX_TITLE_BYTES: usize = MAX_COMPACT_PROGRAMME_TITLE_BYTES;

    pub(crate) fn from_bounded(
        title: SharedText,
        title_truncated: bool,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    ) -> Self {
        debug_assert!(title.as_str().len() <= MAX_COMPACT_PROGRAMME_TITLE_BYTES);
        Self {
            title,
            title_truncated,
            starts_at,
            ends_at,
        }
    }

    /// Returns the bounded normalized title supplied by the EPG Source.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    /// Reports whether the source title exceeded the guide projection bound.
    pub const fn title_truncated(&self) -> bool {
        self.title_truncated
    }

    /// Returns the Programme start instant normalized to UTC.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// Returns the Programme end instant normalized to UTC.
    pub const fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }
}

/// One Channel and its Programmes overlapping a bounded guide window.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuideWindowChannel {
    channel: ChannelSummary,
    programmes: Arc<[GuideProgramme]>,
    programmes_truncated: bool,
}

impl GuideWindowChannel {
    /// The largest number of overlapping Programmes returned for one Channel.
    pub const MAX_PROGRAMMES: usize = 100;

    pub(crate) fn new(channel: ChannelSummary, mut programmes: Vec<GuideProgramme>) -> Self {
        let programmes_truncated = programmes.len() > Self::MAX_PROGRAMMES;
        programmes.truncate(Self::MAX_PROGRAMMES);
        Self {
            channel,
            programmes: Arc::from(programmes),
            programmes_truncated,
        }
    }

    /// Returns the Channel represented by this guide row.
    pub const fn channel(&self) -> &ChannelSummary {
        &self.channel
    }

    /// Returns the start-ordered Programmes that overlap the requested window.
    pub fn programmes(&self) -> &[GuideProgramme] {
        &self.programmes
    }

    /// Reports whether additional overlapping Programmes exceeded the row cap.
    pub const fn programmes_truncated(&self) -> bool {
        self.programmes_truncated
    }
}

/// The Channel Groups a viewer has hidden. Equal sets compare equal and scope a
/// page cursor alike, whatever order they were collected in.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExcludedGroups(Arc<[String]>);

impl FromIterator<String> for ExcludedGroups {
    fn from_iter<I: IntoIterator<Item = String>>(names: I) -> Self {
        let mut names: Vec<_> = names.into_iter().collect();
        names.sort_unstable();
        names.dedup();
        Self(names.into())
    }
}

impl ExcludedGroups {
    /// Reports whether this exact source-derived group name is hidden.
    pub fn contains(&self, group: &str) -> bool {
        self.0
            .binary_search_by(|name| name.as_str().cmp(group))
            .is_ok()
    }

    /// Reports whether no Channel Group is hidden.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the hidden names in their canonical order.
    pub(crate) fn names(&self) -> &[String] {
        &self.0
    }
}

/// Selects a bounded page of Channels and their Programmes in one UTC window.
///
/// The page is the first or a continuing one of its Channel selection, or the
/// one placed around a chosen Channel in Channel Catalog order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuideWindowQuery {
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    channels: ChannelQuery,
    excluded_groups: ExcludedGroups,
    around: Option<ChannelId>,
}

impl GuideWindowQuery {
    /// The largest time span accepted by one guide query.
    pub const MAX_HOURS: i64 = 24;
    /// The largest encoded RFC 3339 instant accepted at a public boundary.
    pub const MAX_INSTANT_BYTES: usize = 64;

    /// Parses two untrusted RFC 3339 instants and validates one guide window.
    pub fn parse(
        starts_at: String,
        ends_at: String,
        channels: ChannelQuery,
    ) -> Result<Self, CoreError> {
        let starts_at = parse_instant(starts_at, InputField::GuideWindowStartsAt)?;
        let ends_at = parse_instant(ends_at, InputField::GuideWindowEndsAt)?;
        Self::new(starts_at, ends_at, channels)
    }

    /// Creates a guide query after enforcing a non-empty, bounded UTC interval.
    pub fn new(
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        channels: ChannelQuery,
    ) -> Result<Self, CoreError> {
        if ends_at <= starts_at
            || ends_at.signed_duration_since(starts_at) > chrono::Duration::hours(Self::MAX_HOURS)
        {
            return Err(CoreError::InvalidInput {
                field: InputField::GuideWindowEndsAt,
                reason: InputReason::OutOfRange,
            });
        }
        Ok(Self {
            starts_at,
            ends_at,
            channels,
            excluded_groups: ExcludedGroups::default(),
            around: None,
        })
    }

    /// Leaves whole Channel Groups out of the page and its continuations.
    ///
    /// Naming one group already chooses what to show, so exclusions then change
    /// nothing. A page placed around a Channel cannot leave groups out.
    pub fn excluding(mut self, groups: ExcludedGroups) -> Result<Self, CoreError> {
        if self.around.is_some() && !groups.is_empty() {
            return Err(CoreError::InvalidInput {
                field: InputField::ChannelGroup,
                reason: InputReason::OutOfRange,
            });
        }
        if self.channels.group().is_none() {
            self.excluded_groups = groups;
        }
        Ok(self)
    }

    /// Places the page around one Channel instead of at the start of the
    /// Channel Catalog: the Channel sits half a page in when enough Channels
    /// precede it.
    ///
    /// Only a first page across every Channel Group can be placed. Its
    /// continuation is the ordinary all-Channels cursor, so a query that
    /// already has a group, excluded groups or a cursor is rejected.
    pub fn around(mut self, channel: ChannelId) -> Result<Self, CoreError> {
        if self.channels.group().is_some() || !self.excluded_groups.is_empty() {
            return Err(CoreError::InvalidInput {
                field: InputField::ChannelGroup,
                reason: InputReason::OutOfRange,
            });
        }
        if self.channels.page().cursor().is_some() {
            return Err(CoreError::InvalidInput {
                field: InputField::PageCursor,
                reason: InputReason::CursorQueryMismatch,
            });
        }
        self.around = Some(channel);
        Ok(self)
    }

    /// Returns the inclusive start of the half-open guide interval.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// Returns the exclusive end of the half-open guide interval.
    pub const fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }

    /// Returns the Channel selection and page request for this window.
    pub const fn channels(&self) -> &ChannelQuery {
        &self.channels
    }

    /// Returns the Channel Groups this window leaves out.
    pub const fn excluded_groups(&self) -> &ExcludedGroups {
        &self.excluded_groups
    }

    /// Returns the Channel the page is placed around, when one was chosen.
    pub const fn around_channel(&self) -> Option<&ChannelId> {
        self.around.as_ref()
    }
}

/// Parses one bounded untrusted RFC 3339 instant and normalizes it to UTC.
pub(super) fn parse_instant(value: String, field: InputField) -> Result<DateTime<Utc>, CoreError> {
    if value.len() > GuideWindowQuery::MAX_INSTANT_BYTES {
        return Err(CoreError::InvalidInput {
            field,
            reason: InputReason::TooLong {
                max_bytes: GuideWindowQuery::MAX_INSTANT_BYTES,
            },
        });
    }
    DateTime::parse_from_rfc3339(&value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| CoreError::InvalidInput {
            field,
            reason: InputReason::InvalidFormat,
        })
}
