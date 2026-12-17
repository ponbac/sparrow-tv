//! Home, the start screen: recurring sport first, ranked by what was
//! watched on this device before.
//!
//! [`HomeScreen`] draws nothing itself, in the manner of
//! [`GuideScreen`](crate::guide_screen::GuideScreen): the host feeds it the
//! catalog status, the clock, Watch History and keys, runs its reads off the
//! UI thread and draws what it reports. Home never claims an Event is live:
//! the catalog knows a listed start, not what is on air.

mod entries;
mod follows;
mod navigation;
pub mod policy;
mod ranking;
mod read;
mod sport;
mod watched;

use std::{collections::HashSet, sync::Arc, time::Duration};

use chrono::{DateTime, FixedOffset, Utc};
use sparrow_core::{
    CatalogGeneration, CatalogStatus, ChannelId, ChannelSummary, EventKey, EventSummary, EventText,
    WatchedChannelKey, WatchedFamilyQuery,
};

pub use entries::{CarrierChooser, CarrierFocus, ChipLines, Entry, EventCard, Member};
pub use follows::{
    FollowLabel, FollowNote, FollowPress, FollowRow, FollowRowState, Followed, HomeFollows,
    SheetFollows,
};
pub use navigation::{HomeAction, HomeFocus, HomeJump, HomeMetrics, HomeTune};
pub use ranking::{HomeHistory, Viewed, ViewedSubject};
pub use read::{EventsCompletion, EventsRead};
pub use sport::{SportsCompletion, SportsRead};
pub use watched::{ChannelCard, WatchedCompletion, WatchedRead};

use crate::{
    GuideWindow, VariantPreferences,
    guide_screen::{ToolbarControls, ToolbarFocus},
    setup::CatalogProgress,
    viewport::VerticalViewport,
};
use policy::{SPORT_CANDIDATES, WATCHED_CAP};
use ranking::Affinity;
use read::ReadOutcome;
use sport::SportsState;
use watched::{Settled, WatchedState, WatchedWant};

/// Home's rows, in the order they are drawn. Only rows with a card are.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum HomeRow {
    ForYou,
    /// Ordinary Channels from Watch History, after the Events chosen for
    /// the owner and before the Events chosen by time.
    Watched,
    StartedRecently,
    NextUp,
    Later,
}

impl HomeRow {
    pub const ALL: [Self; 5] = [
        Self::ForYou,
        Self::Watched,
        Self::StartedRecently,
        Self::NextUp,
        Self::Later,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::ForYou => "For you",
            Self::Watched => "Watched before",
            Self::StartedRecently => "Started recently",
            Self::NextUp => "Next up",
            Self::Later => "Later",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ForYou => "forYou",
            Self::Watched => "watched",
            Self::StartedRecently => "startedRecently",
            Self::NextUp => "nextUp",
            Self::Later => "later",
        }
    }
}

/// A card on Home: an Event, or a Channel from Watched before.
#[derive(Clone, Debug)]
pub enum HomeCard {
    Event(EventCard),
    Channel(ChannelCard),
}

impl HomeCard {
    pub fn event(&self) -> Option<&EventCard> {
        match self {
            Self::Event(card) => Some(card),
            Self::Channel(_) => None,
        }
    }

    pub fn channel(&self) -> Option<&ChannelCard> {
        match self {
            Self::Event(_) => None,
            Self::Channel(card) => Some(card),
        }
    }

    pub fn key(&self) -> CardKey {
        match self {
            Self::Event(card) => CardKey::Event(card.key().clone()),
            Self::Channel(card) => CardKey::Channel(Arc::clone(card.ids())),
        }
    }

    /// The Channel whose icon and number the card shows: its shown member's,
    /// or its family's first, as the Guide shows a family.
    pub fn shown_channel(&self) -> &ChannelSummary {
        match self {
            Self::Event(card) => card.shown_member().channel(),
            Self::Channel(card) => card.family().variants()[0].channel(),
        }
    }

    /// Whether `channel` is one the card can tune.
    pub fn holds(&self, channel: &ChannelId) -> bool {
        match self {
            Self::Event(card) => card.holds(channel),
            Self::Channel(card) => card.holds(channel),
        }
    }

    /// The other members behind the "+N" chip. A Channel card has none.
    pub fn more(&self) -> usize {
        match self {
            Self::Event(card) => card.more(),
            Self::Channel(_) => 0,
        }
    }
}

/// What a card is, to find it again after a rebuild: its Event, or its
/// Channel family's Channel Identifiers.
#[derive(Clone, Debug)]
pub enum CardKey {
    Event(EventKey),
    Channel(Arc<[ChannelId]>),
}

impl CardKey {
    /// Whether `card` is the card this key names. A family that shares any
    /// Channel Identifier is the same Channel: a refresh can give it
    /// another Channel Number, which another Channel can then take, or add
    /// a Quality Variant.
    pub fn finds(&self, card: &HomeCard) -> bool {
        match (self, card) {
            (Self::Event(key), HomeCard::Event(card)) => card.key() == key,
            (Self::Channel(ids), HomeCard::Channel(card)) => ids.iter().any(|id| card.holds(id)),
            _ => false,
        }
    }
}

/// One drawn row: its cards in display order and how far it is scrolled,
/// in cards.
#[derive(Clone, Debug)]
pub struct HomeRowView {
    pub kind: HomeRow,
    pub cards: Vec<HomeCard>,
    pub first: f32,
}

/// What Home shows in place of rows, or that it has them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeState {
    /// No catalog generation yet, or its first Events read, or Watched
    /// before's first read of it, has not answered, and nothing has
    /// reported a failure.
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

/// A read the host dispatches. `Debug` shows no Event text.
#[derive(Debug)]
pub enum HomeRead {
    /// Reconcile the catalog status, as for `GuideRead::Status`.
    Status,
    Events(EventsRead),
    Watched(WatchedRead),
    /// Ask the owner's Hub which Sport these Events are.
    Sports(SportsRead),
}

/// Where the open Carrier sheet's focus is, as diagnostics name it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CarrierPosition {
    Close,
    /// A Follow row, by its slot.
    Follow(usize),
    /// An entry and a member.
    Member(usize, usize),
}

/// Allowlisted diagnostics: no Event, service or Channel text, and no
/// Watch History record count. Focus names a row by its kind, not its
/// index, because empty rows are not drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HomeDiagnostics {
    pub state: HomeState,
    /// Cards per row, in [`HomeRow::ALL`] order.
    pub rows: [u16; 5],
    pub focus: HomeFocus,
    /// The open Carrier sheet's focus, which holds the keys over `focus`.
    pub carriers: Option<CarrierPosition>,
    pub history: &'static str,
    /// The focused card's Channel Number: an Event card's default member's,
    /// or a Channel card's.
    pub channel: Option<u32>,
    /// Cards drawn with a Sport label. Never which Sport.
    pub sports: u16,
    /// Cards drawn with the mark of a followed Event. Never which.
    pub followed: u16,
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
    /// An Events or Watched before read found the catalog moved on. No
    /// read of either is made until the status is read again, since one
    /// would find the same; each clock tick asks for the status again
    /// meanwhile.
    awaiting_status: bool,
}

/// Where content focus is anchored. A card is held by its row and
/// [`CardKey`], and found again after every rebuild.
#[derive(Clone)]
enum Content {
    Card {
        row: HomeRow,
        key: CardKey,
        index: usize,
        more: bool,
    },
    OpenGuide,
}

/// The open Event sheet. Follows published while it is open are held in
/// it: only its rows read them, and Home takes them only as it closes (see
/// [`HomeScreen::shut_sheet`]), so none outlive it.
struct OpenSheet {
    chooser: CarrierChooser,
    held: Option<HomeFollows>,
}

/// What closing the sheet leaves: whether it was open, and whether the
/// Follows it held change what Home ranks, so Home owes a rebuild.
#[must_use = "rebuild Home when `owes_rebuild` is set, or name the rebuild that follows"]
struct Shut {
    open: bool,
    owes_rebuild: bool,
}

/// Home: the start screen, rows of Event cards chosen from the catalog's
/// Events by start time and by Watch History, and a row of the Channels
/// Watch History names, beside the Guide.
pub struct HomeScreen {
    now: DateTime<Utc>,
    /// The local offset, which places the guide window Watched before
    /// reads Programmes in, as the Guide's.
    offset: FixedOffset,
    /// The catalog reported that its first load failed.
    load_failed: bool,
    open_failed: bool,
    generation: Option<CatalogGeneration>,
    events: Vec<EventSummary>,
    read: ReadState,
    history: HomeHistory,
    /// A history waiting for the next rebuild Home makes anyway (see
    /// [`Self::stage_history`]).
    staged: Option<HomeHistory>,
    affinity: Affinity,
    /// The Follows Home ranks from and marks cards by.
    follows: HomeFollows,
    /// Follows waiting for the next rebuild Home makes anyway (see
    /// [`Self::stage_follows`]).
    staged_follows: Option<HomeFollows>,
    exclusions: HashSet<String>,
    sports: SportsState,
    /// The Quality Variant a Channel card tunes and shows the schedule of,
    /// as the Guide picks it.
    preferences: Arc<VariantPreferences>,
    watched: WatchedState,
    rows: Vec<HomeRowView>,
    sheet: Option<OpenSheet>,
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
            offset: FixedOffset::east_opt(0).expect("UTC is an offset"),
            load_failed: false,
            open_failed: false,
            generation: None,
            events: Vec::new(),
            read: ReadState::default(),
            history: HomeHistory::Loading,
            staged: None,
            affinity: Affinity::default(),
            follows: HomeFollows::Loading,
            staged_follows: None,
            exclusions: HashSet::new(),
            sports: SportsState::default(),
            preferences: Arc::default(),
            watched: WatchedState::default(),
            rows: Vec::new(),
            sheet: None,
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
    /// rows, the metrics and the cards' Sport labels. It advances on every
    /// rebuild, on every change of the metrics, on a change of the
    /// toolbar's controls that adds or removes Open the guide, when a
    /// drawn card's Sport label changes in place, and when Follows are held
    /// under the open sheet, whose rows read them.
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
        } else if self.generation.is_some() && self.read.done && !self.watched.loading() {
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
        let chooser = &self.sheet.as_ref()?.chooser;
        Some((chooser, self.card_for(chooser.event())?))
    }

    /// The open sheet's Follow rows, from the newest Follows published.
    pub fn sheet_follows(&self) -> Option<SheetFollows> {
        let (_, card) = self.chooser()?;
        Some(self.follows_of(card))
    }

    /// The Follow rows of `card`'s sheet, from the newest Follows: those
    /// the open sheet holds, else those staged, which a sheet opened now
    /// would hold, else those Home ranks from.
    fn follows_of(&self, card: &EventCard) -> SheetFollows {
        let held = self.sheet.as_ref().and_then(|sheet| sheet.held.as_ref());
        let newest = held.or(self.staged_follows.as_ref());
        SheetFollows::of(card, newest.unwrap_or(&self.follows))
    }

    /// Follows as the store now publishes them. With no sheet open Home
    /// ranks and marks from them at once. While the Event sheet is open
    /// they are held: its rows read them, but no row of Home is rebuilt
    /// from them, whatever else rebuilds Home meanwhile, so a card does
    /// not move under the sheet the viewer is using. The sheet's one way
    /// out applies them (see [`Self::shut_sheet`]).
    ///
    /// Returns whether anything Home shows or will show changed: what it
    /// ranks and marks from, or what the open sheet's rows read. When
    /// nothing did, Home's revision stays and its host has nothing to
    /// redraw.
    ///
    /// They replace any staged before them (see [`Self::stage_follows`]).
    pub fn set_follows(&mut self, follows: HomeFollows) -> bool {
        self.staged_follows = None;
        let Some(sheet) = &self.sheet else {
            let changed = self.adopt_follows(follows);
            if changed {
                self.rebuild();
            }
            return changed;
        };
        let ranks_alike = sheet
            .held
            .as_ref()
            .unwrap_or(&self.follows)
            .ranks_like(&follows);
        let rows = self.sheet_follows();
        if let Some(sheet) = &mut self.sheet {
            sheet.held = Some(follows);
        }
        if ranks_alike && self.sheet_follows() == rows {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        self.resolve_chooser();
        true
    }

    /// Follows that changed at a moment the viewer did not choose, such as
    /// a Hub's: Home ranks and marks from them at the next rebuild it makes
    /// anyway (the minute, an Events read, Watch History), and rebuilds
    /// nothing now, so no card moves under the viewer. An Event sheet that
    /// opens first reads them and takes them as it closes, as it would
    /// Follows published while it is open; under an open sheet they are
    /// held at once. A later staged set replaces it, and
    /// [`Self::set_follows`] drops it.
    ///
    /// Returns what [`Self::set_follows`] does: with no sheet open, false,
    /// as nothing drawn changed yet.
    pub fn stage_follows(&mut self, follows: HomeFollows) -> bool {
        if self.sheet.is_some() {
            return self.set_follows(follows);
        }
        self.staged_follows = Some(follows);
        false
    }

    /// Makes `follows` Home's own. Returns whether Home ranks or marks
    /// otherwise by them, and so must rebuild.
    fn adopt_follows(&mut self, follows: HomeFollows) -> bool {
        let changed = !self.follows.ranks_like(&follows);
        self.follows = follows;
        changed
    }

    /// Opens the Event sheet with `chooser`'s focus.
    /// Follows staged for the next rebuild are the sheet's to read and
    /// take as it closes, so the star it shows is true and they are taken
    /// once.
    fn open_sheet(&mut self, chooser: CarrierChooser) {
        debug_assert!(self.sheet.is_none(), "one sheet at a time");
        self.sheet = Some(OpenSheet {
            chooser,
            held: self.staged_follows.take(),
        });
    }

    /// Finds the open sheet's focus again on its card and the newest
    /// Follow rows. Returns whether the card is still on Home.
    fn resolve_chooser(&mut self) -> bool {
        let Some(card) = (self.sheet.as_ref())
            .and_then(|sheet| self.card_for(sheet.chooser.event()))
            .cloned()
        else {
            return false;
        };
        let rows = self.follows_of(&card);
        if let Some(sheet) = &mut self.sheet {
            sheet.chooser.resolve(&card, rows.rows());
        }
        true
    }

    /// Closes the sheet, the one way out by every path, and takes the
    /// Follows it held as Home's own.
    fn shut_sheet(&mut self) -> Shut {
        let Some(sheet) = self.sheet.take() else {
            return Shut {
                open: false,
                owes_rebuild: false,
            };
        };
        Shut {
            open: true,
            owes_rebuild: (sheet.held).is_some_and(|follows| self.adopt_follows(follows)),
        }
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
            // The rebuild that ends this call is the one owed.
            let Shut { .. } = self.shut_sheet();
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

    /// Advances Home's clock. Reads Events again on every tick after a
    /// failed read, and otherwise once the accepted read is an hour old or
    /// the clock moved back past it. Watched before reads again when the
    /// guide window rolls, and on every tick after a failed read.
    pub fn set_clock(&mut self, now: DateTime<Utc>, offset: FixedOffset) {
        self.now = now;
        self.offset = offset;
        self.watched.retry();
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

    /// Ranks from `history` at once, and from no history staged before it.
    pub fn set_history(&mut self, history: HomeHistory) {
        self.staged = None;
        self.take_history(history);
        self.rebuild();
    }

    /// Ranks from `history` at the next rebuild Home makes anyway (the
    /// minute, an Events read, Watch History, an exclusion), and rebuilds
    /// nothing now: it arrives at a moment the viewer cannot foresee, as a
    /// Sports answer does (see [`Self::sports_completed`]). It is for a
    /// history that mostly adds; one may also lose what no viewer asked to
    /// take away, as the oldest viewings kept do. A later staged history
    /// replaces it, and [`Self::set_history`] drops it.
    pub fn stage_history(&mut self, history: HomeHistory) {
        self.staged = Some(history);
    }

    fn take_history(&mut self, history: HomeHistory) {
        self.history = history;
        // Scores fade from the latest viewing, not the clock: see
        // `ranking::weight`.
        self.affinity = Affinity::new(&self.history);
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

    /// The Guide's Quality Variant choices, by which a Channel card picks
    /// the variant it tunes and the schedule it shows.
    pub fn set_variant_preferences(&mut self, preferences: Arc<VariantPreferences>) {
        if self.preferences != preferences {
            self.preferences = preferences;
            self.rebuild();
        }
    }

    pub fn variant_preferences(&self) -> &Arc<VariantPreferences> {
        &self.preferences
    }

    /// A Hub answers which Sport each Event is, from now on: Home starts
    /// over, forgetting any answers it had, and asks once the first Events
    /// read has answered and [`policy::SPORT_FIRST_WAIT`] has passed. As
    /// with [`Self::stop_sports`], labels it had go from the cards in
    /// place. Nothing else is drawn differently, since nothing is labelled
    /// yet, so nothing is rebuilt: what to ask about is gathered from the
    /// cards as a rebuild would arrange them.
    pub fn start_sports(&mut self) {
        self.stop_sports();
        self.sports.start();
        self.arrange();
    }

    /// No Hub answers any more: Home asks nothing, forgets every answer,
    /// drops a queued Sports read and ignores one in flight. The labels go
    /// from the drawn cards in place, and who is in For you follows at the
    /// next rebuild Home makes anyway, for the reason an answer moves no
    /// card (see [`Self::sports_completed`]): a refused token, say, arrives
    /// at a moment the viewer cannot foresee.
    pub fn stop_sports(&mut self) {
        self.reads
            .retain(|read| !matches!(read, HomeRead::Sports(_)));
        self.sports.stop();
        if self.relabel() {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Arms the host's one timer for Home's Sports reads: the moment Home
    /// next wants woken, as of `now`, if any, both as time since the host's
    /// clock began. Not only a question: the first call after the first Events
    /// read starts the first wait. The host calls it on every frame.
    pub fn arm_sports_timer(&mut self, now: Duration) -> Option<Duration> {
        self.sports.arm(now, self.read.done)
    }

    /// The host's timer ran out at `now`: queues the Sports read due, if
    /// any.
    pub fn sports_timer_fired(&mut self, now: Duration) {
        if let Some(read) = self.sports.fired(now) {
            self.reads.push(HomeRead::Sports(read));
        }
    }

    /// Accepts a finished Sports read at `now`, if it is the one in flight.
    /// Its labels are applied to the drawn cards in place, and nothing else
    /// moves: who is in For you changes at the next rebuild Home makes
    /// anyway (the minute, a catalog change, Watch History). An answer
    /// arrives at a moment the viewer cannot foresee, perhaps under a
    /// finger on a card; a rebuild is a moment Home already owns, with its
    /// own care for focus and a press in progress. A completion that
    /// changes no drawn label changes nothing drawn.
    pub fn sports_completed(&mut self, completion: SportsCompletion, now: Duration) {
        if self.sports.complete(completion, now) && self.relabel() {
            self.revision = self.revision.wrapping_add(1);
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
                self.await_status();
                // Home shows Loading until the status names the generation
                // to read.
                self.drop_older_cards();
            }
            ReadOutcome::Failed => {
                self.read.failed = true;
                // Home shows the failure and the way to the Guide instead.
                self.drop_older_cards();
            }
        }
        self.rebuild();
    }

    /// Accepts a finished Watched before read, if it is still the current
    /// request. A host learns of a change from [`Self::revision`].
    pub fn watched_completed(&mut self, completion: WatchedCompletion) {
        match self.watched.complete(completion) {
            Settled::Ignored => return,
            Settled::Taken => {}
            // The catalog moved on, as an Events read finding it so: no read
            // is made until the status names the generation.
            Settled::Stale => self.await_status(),
        }
        self.rebuild();
    }

    pub fn diagnostics(&self) -> HomeDiagnostics {
        let mut rows = [0; 5];
        for row in &self.rows {
            let slot = HomeRow::ALL.iter().position(|kind| *kind == row.kind);
            rows[slot.expect("every row kind is listed")] =
                u16::try_from(row.cards.len()).unwrap_or(u16::MAX);
        }
        HomeDiagnostics {
            state: self.state(),
            rows,
            focus: self.focus(),
            carriers: self.chooser().map(|(chooser, card)| match chooser.focus() {
                CarrierFocus::Close => CarrierPosition::Close,
                CarrierFocus::Follow(slot) => CarrierPosition::Follow(*slot),
                CarrierFocus::Member(_) => chooser
                    .position(card)
                    .map_or(CarrierPosition::Close, |(entry, member)| {
                        CarrierPosition::Member(entry, member)
                    }),
            }),
            history: self.history.name(),
            sports: self.count_events(|card| card.sport().is_some()),
            followed: self.count_events(EventCard::followed),
            channel: self.focused_card().and_then(|card| match card {
                HomeCard::Event(card) => card
                    .default_member()
                    .map(|member| member.channel().number()),
                HomeCard::Channel(card) => Some(card.family().number()),
            }),
        }
    }

    /// Drawn Event cards that `holds`, one per row a card is drawn in.
    fn count_events(&self, holds: impl Fn(&EventCard) -> bool) -> u16 {
        let count = (self.rows.iter().flat_map(|row| &row.cards))
            .filter(|card| card.event().is_some_and(&holds))
            .count();
        u16::try_from(count).unwrap_or(u16::MAX)
    }

    /// The Event rows come from an older generation, whose first read has
    /// not finished: Activate is unavailable.
    fn stale(&self) -> bool {
        !self.read.done && !self.events.is_empty()
    }

    /// A generation's first Events read failed or found the catalog moved
    /// on: the previous generation's cards, kept until then, could only
    /// answer Unavailable. Rows are only read with a generation, and a
    /// generation change keeps them until its first read.
    fn drop_older_cards(&mut self) {
        if self.read.done {
            return;
        }
        self.events.clear();
        if let Some(generation) = self.generation {
            self.watched.keep_generation(generation);
        }
    }

    /// A read found the catalog moved on: reads wait for the status.
    fn await_status(&mut self) {
        self.read.awaiting_status = true;
        self.request_status();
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

    fn card_for(&self, key: &EventKey) -> Option<&EventCard> {
        self.rows
            .iter()
            .flat_map(|row| row.cards.iter())
            .filter_map(HomeCard::event)
            .find(|card| card.key() == key)
    }

    /// What Watched before should read now: the eligible keys in this
    /// generation and guide window, the most watched as many as one query
    /// takes, or nothing when no key is eligible. This device's history
    /// and the viewings received from the owner's other devices can name
    /// more Channels than that between them.
    fn watched_want(&self) -> Option<WatchedWant> {
        let mut keys = self.affinity.watched_keys(&self.exclusions);
        if keys.is_empty() {
            return None;
        }
        keys.truncate(WatchedFamilyQuery::MAX_KEYS);
        let window = GuideWindow::at(self.now, self.offset, false);
        let query =
            WatchedFamilyQuery::new(keys, WATCHED_CAP, window.starts_at(), window.ends_at())
                .ok()?;
        Some(WatchedWant {
            generation: self.generation?,
            query,
        })
    }

    /// Brings Watched before's reads in line with what it wants, and
    /// returns its cards: those the accepted read found that a key still
    /// eligible names.
    fn sync_watched(&mut self) -> Vec<HomeCard> {
        let want = self.watched_want();
        // The Events read goes first: Watched before waits for the
        // generation's first Events read, or its failure.
        let may_read = (self.read.done || self.read.failed) && !self.read.awaiting_status;
        let read = self.watched.sync(want.as_ref(), may_read);
        let watched = &self.watched;
        self.reads.retain(|read| match read {
            HomeRead::Watched(read) => watched.awaits(read.id()),
            HomeRead::Status | HomeRead::Events(_) | HomeRead::Sports(_) => true,
        });
        self.reads.extend(read.map(HomeRead::Watched));
        let eligible: HashSet<&WatchedChannelKey> =
            want.iter().flat_map(|want| want.query.keys()).collect();
        self.watched
            .cards(&eligible)
            .into_iter()
            .map(HomeCard::Channel)
            .collect()
    }

    /// Gives every drawn Event card its Sport as now known, in place.
    /// Returns whether one changed.
    fn relabel(&mut self) -> bool {
        let (sports, now) = (&self.sports, self.now);
        let mut changed = false;
        for card in self.rows.iter_mut().flat_map(|row| &mut row.cards) {
            if let HomeCard::Event(card) = card {
                let before = card.sport();
                label(sports, now, card);
                changed |= card.sport() != before;
            }
        }
        changed
    }

    /// The read Events as cards, each labelled with its Sport as known, and
    /// the rows they go in, by index. With a Hub, it also tells the Sports
    /// state what Home presents, which a read then asks about.
    fn arrange(&mut self) -> (Vec<EventCard>, Vec<(HomeRow, Vec<usize>)>) {
        let mut cards: Vec<EventCard> = self
            .events
            .iter()
            .filter_map(|event| {
                EventCard::fold(
                    event,
                    &self.exclusions,
                    &self.affinity,
                    &self.follows,
                    self.now,
                )
            })
            .collect();
        if !self.sports.on() {
            // A card is folded unlabelled, and with no Hub there is nothing
            // to label it with or ask about.
            let chosen = ranking::rows(&cards, &self.affinity, self.follows.following(), self.now);
            return (cards, chosen);
        }
        let (sports, now) = (&self.sports, self.now);
        let texts: Vec<Option<EventText>> = (cards.iter_mut())
            .map(|card| label(sports, now, card))
            .collect();
        let chosen = ranking::rows(&cards, &self.affinity, self.follows.following(), self.now);
        self.sports.sync(sport_candidates(&cards, &texts, &chosen));
        (cards, chosen)
    }

    /// Rebuilds the rows from the read Events, and a staged history and
    /// staged Follows, and places focus again. Nothing is staged while a
    /// sheet is open: opening one takes the staged Follows.
    fn rebuild(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(history) = self.staged.take() {
            self.take_history(history);
        }
        if let Some(follows) = self.staged_follows.take() {
            self.follows = follows;
        }
        let watched = self.sync_watched();
        let (cards, chosen) = self.arrange();
        let mut rows: Vec<HomeRowView> = chosen
            .into_iter()
            .map(|(kind, indices)| HomeRowView {
                kind,
                cards: indices
                    .into_iter()
                    .map(|index| HomeCard::Event(cards[index].clone()))
                    .collect(),
                first: 0.,
            })
            .collect();
        if !watched.is_empty() {
            let at = rows.partition_point(|row| row.kind < HomeRow::Watched);
            rows.insert(
                at,
                HomeRowView {
                    kind: HomeRow::Watched,
                    cards: watched,
                    first: 0.,
                },
            );
        }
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
        // A card that left every row closes its sheet, and Home takes
        // held Follows at once.
        if self.sheet.is_some() && !self.resolve_chooser() && self.shut_sheet().owes_rebuild {
            self.rebuild();
        }
    }
}

/// Labels `card` with its Sport as `sports` knows it: with a Hub, when
/// For you could hold it at `now`; none without. Returns the text it is
/// asked about by, if any.
fn label(sports: &SportsState, now: DateTime<Utc>, card: &mut EventCard) -> Option<EventText> {
    let text = (sports.on() && ranking::in_for_you_window(card, now))
        .then(|| card.text())
        .flatten();
    card.set_sport(text.as_ref().and_then(|text| sports.sport(text)));
    text
}

/// What Home asks the Hub about, best first: the Event cards drawn, row by
/// row, then the other Events For you could hold, by start and key; each
/// text once, as many as one read takes. `texts` holds each card's text,
/// for the cards For you could hold.
fn sport_candidates(
    cards: &[EventCard],
    texts: &[Option<EventText>],
    rows: &[(HomeRow, Vec<usize>)],
) -> Vec<EventText> {
    let drawn: Vec<usize> = rows
        .iter()
        .flat_map(|(_, indices)| indices.iter().copied())
        .collect();
    let shown: HashSet<usize> = drawn.iter().copied().collect();
    let mut rest: Vec<usize> = (0..cards.len())
        .filter(|index| texts[*index].is_some() && !shown.contains(index))
        .collect();
    rest.sort_by(|&a, &b| {
        let (a, b) = (&cards[a], &cards[b]);
        a.starts_at()
            .cmp(&b.starts_at())
            .then_with(|| a.key().cmp(b.key()))
    });
    let mut seen = HashSet::new();
    drawn
        .into_iter()
        .chain(rest)
        .filter_map(|index| texts[index].clone())
        .filter(|text| seen.insert(text.clone()))
        .take(SPORT_CANDIDATES)
        .collect()
}
