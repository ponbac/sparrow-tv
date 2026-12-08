//! The Events read Home makes off the UI thread.

use chrono::{DateTime, Utc};
use sparrow_core::{
    CatalogAccess, CatalogGeneration, CoreError, EventQuery, EventSummary, PageLimit, PageRequest,
};

use super::policy::{EVENT_HORIZON, EVENT_REREAD_AFTER, MAX_EVENTS_READ, SIDED_SHOWN_FOR};

/// One read of every Event Home could show from `anchor` until the next
/// reread is due.
#[derive(Debug)]
pub struct EventsRead {
    id: u64,
    generation: CatalogGeneration,
    anchor: DateTime<Utc>,
}

/// What an [`EventsRead`] found. The host hands it back on the UI thread.
pub struct EventsCompletion {
    pub(crate) id: u64,
    pub(crate) generation: CatalogGeneration,
    pub(crate) anchor: DateTime<Utc>,
    pub(crate) outcome: ReadOutcome,
}

pub(crate) enum ReadOutcome {
    Read(Vec<EventSummary>),
    /// The catalog moved on: its status must be read again.
    Stale,
    Failed,
}

impl EventsRead {
    pub(crate) fn new(id: u64, generation: CatalogGeneration, anchor: DateTime<Utc>) -> Self {
        Self {
            id,
            generation,
            anchor,
        }
    }

    /// Pages the catalog's Events. The caller must run it off the render
    /// thread.
    pub fn run(self, catalog: &CatalogAccess) -> EventsCompletion {
        let outcome = self.pages(catalog);
        self.complete(outcome)
    }

    /// A read the host could not start completes as failed.
    pub fn unavailable(&self) -> EventsCompletion {
        self.complete(ReadOutcome::Failed)
    }

    fn complete(&self, outcome: ReadOutcome) -> EventsCompletion {
        EventsCompletion {
            id: self.id,
            generation: self.generation,
            anchor: self.anchor,
            outcome,
        }
    }

    fn pages(&self, catalog: &CatalogAccess) -> ReadOutcome {
        // Core filters on an Event's start, the latest of every Carrier's,
        // while a card starts at its latest visible Carrier, which is never
        // later and at most the spread earlier: the window reaches forward
        // by the spread, and not back.
        let starts = self.anchor - SIDED_SHOWN_FOR;
        let ends =
            self.anchor + EVENT_HORIZON + EVENT_REREAD_AFTER + EventSummary::MAX_START_SPREAD;
        let limit = PageLimit::new(PageLimit::MAX).expect("the largest page is valid");
        let mut page = PageRequest::first(limit);
        let mut events = Vec::new();
        loop {
            let Some(query) = EventQuery::new(starts, ends, page) else {
                return ReadOutcome::Failed;
            };
            match catalog.list_events(query) {
                Ok(read) if read.generation() != self.generation => return ReadOutcome::Stale,
                Ok(read) => {
                    events.extend(read.items().iter().cloned());
                    match read.next() {
                        Some(cursor) if events.len() < MAX_EVENTS_READ => {
                            page = PageRequest::after(cursor.clone(), limit);
                        }
                        _ => break,
                    }
                }
                Err(CoreError::StaleCursor { .. }) => return ReadOutcome::Stale,
                Err(_) => return ReadOutcome::Failed,
            }
        }
        events.truncate(MAX_EVENTS_READ);
        ReadOutcome::Read(events)
    }
}
