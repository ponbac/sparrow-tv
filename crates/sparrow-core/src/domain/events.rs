use std::{
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use chrono::{DateTime, TimeDelta, Utc};

use super::{ChannelSummary, PageRequest, SharedText};

const EVENT_KEY_PREFIX: &str = "ev1_";

/// The opaque key of one Event within one device's Channel Catalog.
///
/// Each Event in a catalog has its own key. The key is a function of the
/// Event's normalized match text (its sides or title) and its Carriers'
/// earliest start, not the Event's own, and of nothing else: a refresh keeps
/// it while both are unchanged, a Carrier with an earlier start moves it, a
/// later one does not, and other Events coming and going never move it. It
/// identifies text and a start, not a Contest. Listing order never matters.
/// A key identifies an Event on this device only: it promises nothing about
/// another device's catalog, and it holds no source data.
/// Sharing or comparing Events across devices would need a key scoped beyond
/// one catalog.
#[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EventKey(SharedText);

impl EventKey {
    pub(crate) fn from_digest(digest: &[u8; 32]) -> Self {
        let hex = blake3::Hash::from_bytes(*digest).to_hex();
        Self(SharedText::from_owned(format!(
            "{EVENT_KEY_PREFIX}{}",
            hex.as_str()
        )))
    }

    /// Returns the opaque value for an explicit transport projection.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Debug for EventKey {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("EventKey(<opaque>)")
    }
}

/// The two sides an Event's name states, home first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventSides {
    home: SharedText,
    away: SharedText,
}

impl EventSides {
    pub(crate) fn new(home: SharedText, away: SharedText) -> Self {
        Self { home, away }
    }

    pub fn home(&self) -> &str {
        self.home.as_str()
    }

    /// The away side. Competition words a Listing writes after it remain;
    /// only a Service Label, an edge of its Channel Group's name, is split off.
    pub fn away(&self) -> &str {
        self.away.as_str()
    }
}

/// One Carrier of an Event: a Channel, with what its own Listing says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventCarrier {
    channel: ChannelSummary,
    service: Option<SharedText>,
    starts_at: DateTime<Utc>,
}

impl EventCarrier {
    pub(crate) fn new(
        channel: ChannelSummary,
        service: Option<SharedText>,
        starts_at: DateTime<Utc>,
    ) -> Self {
        Self {
            channel,
            service,
            starts_at,
        }
    }

    /// The Channel to tune for this Event, as catalogued. Its name is the
    /// whole name the provider wrote, so it may still hold a status word such
    /// as `LIVE`; the Event's own fields never do.
    pub const fn channel(&self) -> &ChannelSummary {
        &self.channel
    }

    /// The Service Label that ends the Listing: its longest trailing run of
    /// words that its Channel Group's name holds in order, starting at the
    /// head of the name or of a `|` segment, or ending at its tail.
    pub fn service(&self) -> Option<&str> {
        self.service.as_ref().map(SharedText::as_str)
    }

    /// The start this Channel's Listing publishes. Services that open with a
    /// pre-show publish an earlier start than others, so it can be before the
    /// Event's.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }
}

/// One Event: a scheduled live broadcast stated by one or more Event Channels.
///
/// An Event Channel is a Channel whose name states one broadcast and its
/// start, such as `20:40 Alpha FC ‧ Beta FC Orbit Play 5/12 XYZSE`, rather than
/// a linear service. The real-world match or race behind it, the Contest, is
/// something the catalog cannot recognise: it compares text, so the same
/// Contest written differently stays two Events. The same broadcast on
/// several Event Channels, a `4K:` Quality Variant included, is one Event, and
/// each carrying Channel stays its own Channel. Events never come from the
/// EPG Source.
///
/// The catalog knows only when an Event starts, not when it ends, and holds
/// no notion of now: whether it is live is the client's call from
/// [`Self::starts_at`]. To find Events that may still be running, widen the
/// window's start backwards.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventSummary {
    key: EventKey,
    title: SharedText,
    sides: Option<EventSides>,
    starts_at: DateTime<Utc>,
    carriers: Arc<[EventCarrier]>,
}

impl EventSummary {
    /// The widest bound within which listings of one Contest join one
    /// Event, measured from the earliest: a Carrier starts at most this much
    /// before the Event, and never after it.
    pub const MAX_START_SPREAD: TimeDelta = crate::events::SIDED_START_SPREAD;

    pub(crate) fn new(
        key: EventKey,
        title: SharedText,
        sides: Option<EventSides>,
        starts_at: DateTime<Utc>,
        carriers: Arc<[EventCarrier]>,
    ) -> Self {
        debug_assert!(!carriers.is_empty());
        Self {
            key,
            title,
            sides,
            starts_at,
            carriers,
        }
    }

    pub const fn key(&self) -> &EventKey {
        &self.key
    }

    /// The text of the Listing with the shortest title, without its time,
    /// date, tag or Service Label.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    pub const fn sides(&self) -> Option<&EventSides> {
        self.sides.as_ref()
    }

    /// The latest start any Carrier publishes: the best estimate of when the
    /// Contest starts, since Carriers that start earlier open with a
    /// pre-show.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// The Channels that carry the Event, in Channel Catalog order.
    pub fn carriers(&self) -> &[EventCarrier] {
        &self.carriers
    }
}

/// Selects a page of the Events that start within a UTC window, by start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventQuery {
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    page: PageRequest,
}

impl EventQuery {
    /// The largest window accepted by one query.
    pub const MAX_DAYS: i64 = 14;

    /// Creates a query for a non-empty UTC window of at most
    /// [`Self::MAX_DAYS`] days, or `None` for any other window.
    pub fn new(
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        page: PageRequest,
    ) -> Option<Self> {
        (starts_at < ends_at
            && ends_at.signed_duration_since(starts_at) <= chrono::Duration::days(Self::MAX_DAYS))
        .then_some(Self {
            starts_at,
            ends_at,
            page,
        })
    }

    /// The inclusive start of the half-open window.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// The exclusive end of the half-open window.
    pub const fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }

    pub const fn page(&self) -> &PageRequest {
        &self.page
    }
}
