use std::{
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use chrono::{DateTime, Utc};

use super::{
    ChannelSummary, CoreError, InputField, InputReason, PageRequest, SharedText,
    programmes::parse_instant,
};

const EVENT_KEY_PREFIX: &str = "ev1_";

/// The opaque key of one Event within one device's Channel Catalog.
///
/// Each Event in a catalog has its own key. A refresh keeps an Event's key
/// while the listings that make up that Event, and those of the other Events
/// that share its first side words (or title) on its day, are unchanged;
/// other listings may come and go. Listing order never matters. A key identifies an Event on
/// this device only: it promises nothing about another device's catalog, and
/// it holds no source data.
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

    /// The away side. Competition words a listing writes after it may remain;
    /// only the service label is split off.
    pub fn away(&self) -> &str {
        self.away.as_str()
    }
}

/// One Channel that carries an Event, with what its listing says.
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

    /// The Channel to tune for this Event.
    pub const fn channel(&self) -> &ChannelSummary {
        &self.channel
    }

    /// The service the listing names, such as a streaming brand, when the
    /// other listings of its Channel Group make it separable.
    pub fn service(&self) -> Option<&str> {
        self.service.as_ref().map(SharedText::as_str)
    }

    /// The start this Channel's listing publishes. Services that open with a
    /// pre-show publish an earlier start than others.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }
}

/// One Event: a scheduled live broadcast stated by one or more Event Channels.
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

    /// The listing text without its time, date, tag or service label.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    pub const fn sides(&self) -> Option<&EventSides> {
        self.sides.as_ref()
    }

    /// The earliest start any carrier publishes.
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

    /// Parses two untrusted RFC 3339 instants and validates one window.
    pub fn parse(starts_at: String, ends_at: String, page: PageRequest) -> Result<Self, CoreError> {
        let starts_at = parse_instant(starts_at, InputField::EventWindowStartsAt)?;
        let ends_at = parse_instant(ends_at, InputField::EventWindowEndsAt)?;
        Self::new(starts_at, ends_at, page)
    }

    /// Creates a query after enforcing a non-empty, bounded UTC interval.
    pub fn new(
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        page: PageRequest,
    ) -> Result<Self, CoreError> {
        if ends_at <= starts_at
            || ends_at.signed_duration_since(starts_at) > chrono::Duration::days(Self::MAX_DAYS)
        {
            return Err(CoreError::InvalidInput {
                field: InputField::EventWindowEndsAt,
                reason: InputReason::OutOfRange,
            });
        }
        Ok(Self {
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

/// How much of a playlist became Events, measured through the same parse and
/// derivation a published Channel Catalog uses. It is a local diagnostic for
/// the `event_coverage` example; its `Debug` output holds counts only.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct EventCoverage {
    pub live_channels: usize,
    pub time_first_channels: usize,
    pub status_first_channels: usize,
    pub slot_suffixed_channels: usize,
    pub events: usize,
    pub events_with_several_carriers: usize,
    pub two_sided_listings: usize,
    /// Names of the Channels in Channel Groups that hold Event Channels but
    /// that did not parse as one: headers, idle slots and misses. Names that
    /// carry a URL-like value are left out and counted below.
    pub unparsed_in_event_groups: Vec<String>,
    /// How many unparsed names in those groups carry a URL-like value.
    pub unparsed_with_url_in_event_groups: usize,
}

impl EventCoverage {
    pub fn event_channels(&self) -> usize {
        self.time_first_channels + self.status_first_channels + self.slot_suffixed_channels
    }
}

impl Debug for EventCoverage {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventCoverage")
            .field("live_channels", &self.live_channels)
            .field("time_first_channels", &self.time_first_channels)
            .field("status_first_channels", &self.status_first_channels)
            .field("slot_suffixed_channels", &self.slot_suffixed_channels)
            .field("events", &self.events)
            .field(
                "events_with_several_carriers",
                &self.events_with_several_carriers,
            )
            .field("two_sided_listings", &self.two_sided_listings)
            .field(
                "unparsed_in_event_groups",
                &self.unparsed_in_event_groups.len(),
            )
            .field(
                "unparsed_with_url_in_event_groups",
                &self.unparsed_with_url_in_event_groups,
            )
            .finish()
    }
}
