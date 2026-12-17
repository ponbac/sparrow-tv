//! Home, the start screen: recurring sport first, ranked by what was
//! watched on this device before.
//!
//! [`HomeScreen`] draws nothing itself, in the manner of
//! [`GuideScreen`](crate::guide_screen::GuideScreen): the host feeds it the
//! catalog status, the clock, Watch History and keys, runs its reads off the
//! UI thread and draws what it reports. Home never claims an Event is live:
//! the catalog knows a listed start, not what is on air.

mod entries;
mod follow_text;
mod navigation;
pub mod policy;
mod ranking;
mod read;

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use sparrow_core::{CatalogGeneration, CatalogStatus, EventSummary};

pub use entries::{CarrierChooser, CarrierFocus, ChipLines, Entry, EventCard, Member};
pub use navigation::{HomeAction, HomeFocus, HomeJump, HomeMetrics, HomeTune};
pub use ranking::{HomeHistory, Viewed, ViewedSubject};
pub use read::{EventsCompletion, EventsRead};

use crate::{
    guide_screen::{ToolbarControls, ToolbarFocus},
    setup::CatalogProgress,
    viewport::VerticalViewport,
};
use follow_text::follow_text;
use ranking::Affinity;
use read::ReadOutcome;

/// Home's rows, in the order they are drawn. Only rows with a card are.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum HomeRow {
    ForYou,
    StartedRecently,
    NextUp,
    Later,
}

impl HomeRow {
    pub const ALL: [Self; 4] = [
        Self::ForYou,
        Self::StartedRecently,
        Self::NextUp,
        Self::Later,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::ForYou => "For you",
            Self::StartedRecently => "Started recently",
            Self::NextUp => "Next up",
            Self::Later => "Later",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ForYou => "forYou",
            Self::StartedRecently => "startedRecently",
            Self::NextUp => "nextUp",
            Self::Later => "later",
        }
    }
}

/// One drawn row: its cards in display order and how far it is scrolled,
/// in cards.
#[derive(Clone, Debug)]
pub struct HomeRowView {
    pub kind: HomeRow,
    pub cards: Vec<EventCard>,
    pub first: f32,
}

/// What Home shows in place of rows, or that it has them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeState {
    /// No catalog generation yet, or its first Events read has not
    /// finished, and nothing has reported a failure.
    Loading,
    Ready,
    /// A read finished and no row has a card.
    Empty,
    /// There are no rows and a failure was reported: the catalog could not
    /// open, its first load failed, or the generation's first Events read
    /// failed.
    ReadFailed,
}

impl HomeState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Empty => "empty",
            Self::ReadFailed => "readFailed",
        }
    }
}

/// A read the host dispatches.
#[derive(Debug)]
pub enum HomeRead {
    /// Reconcile the catalog status, as for `GuideRead::Status`.
    Status,
    Events(EventsRead),
}

/// Allowlisted diagnostics: no Event, service or Channel text, and no
/// Watch History record count. Focus names a row by its kind, not its
/// index, because empty rows are not drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HomeDiagnostics {
    pub state: HomeState,
    /// Cards per row, in [`HomeRow::ALL`] order.
    pub rows: [u16; 4],
    pub focus: HomeFocus,
    /// The open Carrier sheet's focus, which holds the keys over `focus`:
    /// an entry and a member, or `None` on its close button.
    pub carriers: Option<Option<(usize, usize)>>,
    pub history: &'static str,
    /// The focused card's default member's Channel Number.
    pub channel: Option<u32>,
}

#[derive(Default)]
struct ReadState {
    next_id: u64,
    outstanding: Option<u64>,
    /// When the accepted read was made.
    anchor: Option<DateTime<Utc>>,
    /// A read finished for this generation.
    done: bool,
    /// The last read failed; the next tick retries.
    failed: bool,
    /// The last read found the catalog moved on. No Events read is made
    /// until the status is read again, since one would find the same; each
    /// clock tick asks for the status again meanwhile.
    awaiting_status: bool,
}

/// Where content focus is anchored. A card is held by its row and Event,
/// and found again after every rebuild.
#[derive(Clone)]
enum Content {
    Card {
        row: HomeRow,
        key: sparrow_core::EventKey,
        index: usize,
        more: bool,
    },
    OpenGuide,
}

/// Home: the start screen, rows of Event cards chosen from the catalog's
/// Events by start time and by Watch History, beside the Guide.
pub struct HomeScreen {
    now: DateTime<Utc>,
    /// The catalog reported that its first load failed.
    load_failed: bool,
    open_failed: bool,
    generation: Option<CatalogGeneration>,
    events: Vec<EventSummary>,
    read: ReadState,
    history: HomeHistory,
    affinity: Affinity,
    exclusions: HashSet<String>,
    rows: Vec<HomeRowView>,
    chooser: Option<CarrierChooser>,
    /// The toolbar holds focus; content focus is remembered beside it.
    on_toolbar: bool,
    toolbar: ToolbarFocus,
    toolbar_controls: ToolbarControls,
    content: Option<Content>,
    /// The viewer pressed, clicked or scrolled since the rows appeared.
    touched: bool,
    viewport: VerticalViewport,
    metrics: HomeMetrics,
    reads: Vec<HomeRead>,
    revision: u64,
}

impl HomeScreen {
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            now,
            load_failed: false,
            open_failed: false,
            generation: None,
            events: Vec::new(),
            read: ReadState::default(),
            history: HomeHistory::Loading,
            affinity: Affinity::default(),
            exclusions: HashSet::new(),
            rows: Vec::new(),
            chooser: None,
            on_toolbar: false,
            toolbar: ToolbarFocus::Search,
            toolbar_controls: ToolbarControls::default(),
            content: None,
            touched: false,
            viewport: VerticalViewport::default(),
            metrics: HomeMetrics::default(),
            reads: Vec::new(),
            revision: 0,
        }
    }

    /// Home's one change signal for what it draws besides focus and
    /// scrolling: the rows, the state, whether Open the guide follows the
    /// rows, and the metrics. It advances on every rebuild, on every change
    /// of the metrics, and on a change of the toolbar's controls that adds
    /// or removes Open the guide.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn generation(&self) -> Option<CatalogGeneration> {
        self.generation
    }

    pub fn state(&self) -> HomeState {
        let failed = match self.generation {
            None => self.open_failed || self.load_failed,
            Some(_) => self.read.failed && !self.read.done,
        };
        if !self.rows.is_empty() {
            HomeState::Ready
        } else if failed {
            HomeState::ReadFailed
        } else if self.generation.is_some() && self.read.done {
            HomeState::Empty
        } else {
            HomeState::Loading
        }
    }

    pub fn rows(&self) -> &[HomeRowView] {
        &self.rows
    }

    /// The open Carrier sheet and its card.
    pub fn chooser(&self) -> Option<(&CarrierChooser, &EventCard)> {
        let chooser = self.chooser.as_ref()?;
        Some((chooser, self.card_for(chooser.event())?))
    }

    pub fn take_reads(&mut self) -> Vec<HomeRead> {
        std::mem::take(&mut self.reads)
    }

    pub fn catalog_open_failed(&mut self) {
        self.open_failed = true;
        self.rebuild();
    }

    pub fn catalog_status(&mut self, status: &CatalogStatus) {
        self.open_failed = false;
        self.load_failed = matches!(
            CatalogProgress::from_status(status),
            CatalogProgress::Failed(_)
        );
        let generation = status.generation();
        if generation != self.generation {
            self.generation = generation;
            self.chooser = None;
            self.read = ReadState {
                next_id: self.read.next_id,
                ..ReadState::default()
            };
            self.reads
                .retain(|read| !matches!(read, HomeRead::Events(_)));
            if generation.is_none() {
                self.events.clear();
            }
            self.queue_read();
        } else if self.read.failed || self.read.awaiting_status {
            self.read.awaiting_status = false;
            self.queue_read();
        }
        self.rebuild();
    }

    /// Advances Home's clock. Reads again on every tick after a failed
    /// read, and otherwise once the accepted read is an hour old or the
    /// clock moved back past it.
    pub fn set_clock(&mut self, now: DateTime<Utc>) {
        self.now = now;
        // The host answers a status request by reconciling the catalog's
        // status, which it publishes even when unchanged. Should that
        // answer be lost, each tick asks again rather than wait forever.
        if self.read.awaiting_status {
            self.request_status();
        }
        let due = self.read.failed
            || self
                .read
                .anchor
                .is_none_or(|anchor| now < anchor || now - anchor >= policy::EVENT_REREAD_AFTER);
        if due {
            self.queue_read();
        }
        self.rebuild();
    }

    pub fn set_history(&mut self, history: HomeHistory) {
        self.history = history;
        // Scores fade from the latest viewing, not the clock: see
        // `ranking::weight`.
        self.affinity = Affinity::new(&self.history);
        self.rebuild();
    }

    pub fn exclusions(&self) -> &HashSet<String> {
        &self.exclusions
    }

    pub fn set_exclusions(&mut self, exclusions: HashSet<String>) {
        if self.exclusions != exclusions {
            self.exclusions = exclusions;
            self.rebuild();
        }
    }

    /// Accepts a finished read. A host learns of a change from
    /// [`Self::revision`].
    pub fn events_completed(&mut self, completion: EventsCompletion) {
        if self.read.outstanding != Some(completion.id) {
            return;
        }
        self.read.outstanding = None;
        if self.generation != Some(completion.generation) {
            return;
        }
        match completion.outcome {
            ReadOutcome::Read(events) => {
                self.events = events;
                self.read.anchor = Some(completion.anchor);
                self.read.done = true;
                self.read.failed = false;
            }
            ReadOutcome::Stale => {
                self.read.awaiting_status = true;
                self.request_status();
                // A generation's first read found the catalog moved on: the
                // previous generation's rows could only answer Unavailable,
                // so Home shows Loading until the status names the
                // generation to read.
                if self.stale() {
                    self.events.clear();
                }
            }
            ReadOutcome::Failed => {
                self.read.failed = true;
                // The previous generation's rows could only answer
                // Unavailable, so its first read failing shows the failure
                // and the way to the Guide instead.
                if self.stale() {
                    self.events.clear();
                }
            }
        }
        self.rebuild();
    }

    pub fn diagnostics(&self) -> HomeDiagnostics {
        let mut rows = [0; 4];
        for row in &self.rows {
            let slot = HomeRow::ALL.iter().position(|kind| *kind == row.kind);
            rows[slot.expect("every row kind is listed")] =
                u16::try_from(row.cards.len()).unwrap_or(u16::MAX);
        }
        HomeDiagnostics {
            state: self.state(),
            rows,
            focus: self.focus(),
            carriers: self.chooser().map(|(chooser, card)| chooser.position(card)),
            history: self.history.name(),
            channel: self
                .focused_card()
                .and_then(EventCard::default_member)
                .map(|member| member.channel().number()),
        }
    }

    /// The rows come from an older generation, whose first read has not
    /// finished: Activate is unavailable. Rows are only read with a
    /// generation, and a generation change keeps them until its first read.
    fn stale(&self) -> bool {
        !self.read.done && !self.events.is_empty()
    }

    fn request_status(&mut self) {
        if !self
            .reads
            .iter()
            .any(|read| matches!(read, HomeRead::Status))
        {
            self.reads.push(HomeRead::Status);
        }
    }

    fn queue_read(&mut self) {
        let Some(generation) = self.generation else {
            return;
        };
        if self.read.outstanding.is_some() || self.read.awaiting_status {
            return;
        }
        let id = self.read.next_id;
        self.read.next_id += 1;
        self.read.outstanding = Some(id);
        self.reads
            .push(HomeRead::Events(EventsRead::new(id, generation, self.now)));
    }

    fn card_for(&self, key: &sparrow_core::EventKey) -> Option<&EventCard> {
        self.rows
            .iter()
            .flat_map(|row| row.cards.iter())
            .find(|card| card.key() == key)
    }

    /// Rebuilds the rows from the read Events and places focus again.
    fn rebuild(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        let cards: Vec<EventCard> = self
            .events
            .iter()
            .filter_map(|event| EventCard::fold(event, &self.exclusions, &self.affinity, self.now))
            .collect();
        let mut rows: Vec<HomeRowView> = ranking::rows(&cards, &self.affinity, self.now)
            .into_iter()
            .map(|(kind, indices)| HomeRowView {
                kind,
                cards: indices
                    .into_iter()
                    .map(|index| cards[index].clone())
                    .collect(),
                first: 0.,
            })
            .collect();
        let appeared = self.rows.is_empty() && !rows.is_empty();
        if appeared {
            self.touched = false;
        }
        for row in &mut rows {
            if let Some(old) = self.rows.iter().find(|old| old.kind == row.kind) {
                row.first = old.first;
            }
        }
        let old = std::mem::replace(&mut self.rows, rows);
        self.replace_focus(&old);
        if let Some(chooser) = &mut self.chooser {
            let key = chooser.event().clone();
            match self
                .rows
                .iter()
                .flat_map(|row| row.cards.iter())
                .find(|card| card.key() == &key)
            {
                Some(card) => chooser.resolve(card),
                None => self.chooser = None,
            }
        }
    }
}
