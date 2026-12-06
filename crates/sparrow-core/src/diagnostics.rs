//! Local diagnostics that run core rules on a payload file outside any
//! Sparrow Core instance. Adapters do not use this module; the
//! `event_coverage` example does.

use std::{
    fmt::{self, Debug, Formatter},
    io::BufRead,
};

use chrono::{DateTime, Utc};

use crate::{
    ParseFailure, SafeFailure, SourceConfiguration, SourceConfigurationInput,
    catalog::ChannelCatalog, m3u,
};

/// How much of a playlist became Events, measured through the same parse and
/// derivation a published Channel Catalog uses. Its `Debug` output holds
/// counts only.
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

/// Measures how much of an M3U payload becomes Events, as if it were a
/// Source Snapshot first acquired at `acquired_at`. It runs the M3U parser
/// and the catalog build a publication uses, without any Source
/// Configuration, snapshot store or network.
pub fn event_coverage(
    m3u: &mut dyn BufRead,
    acquired_at: DateTime<Utc>,
) -> Result<EventCoverage, SafeFailure> {
    let parsed = match m3u::parse_cancellable(m3u, &|| false) {
        Ok(parsed) => parsed,
        Err(ParseFailure::Failed(failure)) => return Err(failure),
        Err(ParseFailure::Cancelled) => unreachable!("an uncancellable parse cannot cancel"),
    };
    let configuration = SourceConfiguration::parse(SourceConfigurationInput::new(
        "https://event-coverage.invalid/playlist.m3u",
        None::<String>,
    ))
    .expect("the coverage placeholder location is valid");
    let generation = configuration.catalog_generation(&[0; 32], None);
    let catalog =
        ChannelCatalog::from_parsed(&configuration, &parsed, None, generation, acquired_at);
    Ok(catalog.event_coverage(acquired_at))
}
