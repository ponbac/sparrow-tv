use std::{
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use chrono::{DateTime, Utc};

use super::{ChannelId, EventSides, SharedText};

/// What one Channel Catalog publication says about one Channel: how it is
/// shown, which Channels share its guide row, and the Event it carries.
///
/// Every field comes from the same publication, so a refresh can never mix
/// two catalogs in one answer. It is a projection: it holds no Playback
/// Source or other location, and `Debug` never prints its text.
#[derive(Clone, Eq, PartialEq)]
pub struct ChannelProfile {
    base_name: SharedText,
    group: SharedText,
    family: Arc<[ChannelId]>,
    event: Option<CarriedEvent>,
}

impl ChannelProfile {
    pub(crate) fn new(
        base_name: SharedText,
        group: SharedText,
        family: Arc<[ChannelId]>,
        event: Option<CarriedEvent>,
    ) -> Self {
        debug_assert!(!family.is_empty());
        Self {
            base_name,
            group,
            family,
            event,
        }
    }

    /// The Channel name without its picture-quality token, or the whole name
    /// when the Channel is not a Quality Variant.
    pub fn base_name(&self) -> &str {
        self.base_name.as_str()
    }

    /// The exact Channel Group, empty when the M3U Source names none.
    pub fn group(&self) -> &str {
        self.group.as_str()
    }

    /// The Channel Identifiers of every Channel on this Channel's guide row,
    /// itself included, in Channel Catalog order.
    pub fn family(&self) -> &[ChannelId] {
        &self.family
    }

    /// The Event this Channel carries, if it is an Event Channel.
    pub const fn event(&self) -> Option<&CarriedEvent> {
        self.event.as_ref()
    }
}

impl Debug for ChannelProfile {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ChannelProfile")
            .field("family", &self.family.len())
            .field("event", &self.event)
            .finish_non_exhaustive()
    }
}

/// An Event as seen from one of its Carriers.
#[derive(Clone, Eq, PartialEq)]
pub struct CarriedEvent {
    title: SharedText,
    sides: Option<EventSides>,
    starts_at: DateTime<Utc>,
    service: Option<SharedText>,
}

impl CarriedEvent {
    pub(crate) fn new(
        title: SharedText,
        sides: Option<EventSides>,
        starts_at: DateTime<Utc>,
        service: Option<SharedText>,
    ) -> Self {
        Self {
            title,
            sides,
            starts_at,
            service,
        }
    }

    /// The Event's title.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    /// The Event's home and away sides, when its name states them.
    pub const fn sides(&self) -> Option<&EventSides> {
        self.sides.as_ref()
    }

    /// The Event's start, as [`crate::EventSummary::starts_at`] gives it,
    /// not necessarily this Carrier's own.
    pub const fn starts_at(&self) -> DateTime<Utc> {
        self.starts_at
    }

    /// This Carrier's Service Label, when its Channel Group confirms one.
    pub fn service(&self) -> Option<&str> {
        self.service.as_ref().map(SharedText::as_str)
    }
}

impl Debug for CarriedEvent {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CarriedEvent")
            .field("starts_at", &self.starts_at)
            .finish_non_exhaustive()
    }
}
