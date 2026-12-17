use crate::{
    channel_icons::{ChannelIcons, Completion},
    guide_view::{
        self,
        layout::{Layout, Profile},
        minute::Rollover,
        playing_marker::PlayingMarker,
    },
};
use chrono::{DateTime, FixedOffset, Local, Timelike};
use rune::{AppSpec, KeyEvent, Pixels, Tx, Waker};
use sparrow_core::{CatalogStatus, ChannelGroupView, CoreError, GuideWindowChannel, Page};
use sparrow_guide_session::{
    FormFactor, Shown,
    catalog::{Catalog, Phase},
    channel_icons::AbortOnDrop,
};
use sparrow_guide_session::{control_name, step_name};
use sparrow_hub_client::HubState;
use sparrow_installed_catalog::{FollowsState, WatchHistoryState};
use sparrow_tv_guide::{
    GroupPageRequest, GuidePageRequest, PageUpdate, VariantPreferences,
    guide_screen::{GROUP_PREFETCH_DELAY, GroupPrefetchTicket, GuideRead, GuideScreen},
    home::{HomeScreen, HomeState},
    now_focus::NowFocus,
    setup::{Setup, SetupGate},
};
use std::{
    sync::{Arc, OnceLock, mpsc},
    time::Duration,
};
mod band;
mod centre_press;
mod drawn;
pub(crate) mod follows;
pub(crate) mod follows_list;
mod history;
mod home;
pub(crate) mod host;
pub(crate) mod hub_flow;
mod input;
pub(crate) mod playback_ui;
pub(crate) mod pocket_ui;
mod search_ui;
mod setup_ui;
mod shortcuts;
pub(crate) mod source_flow;
use drawn::Drawn;
use follows::FollowOrigin;
use playback_ui::Tune;

pub const HOST: u64 = 1;
const SIZE: (f32, f32) = (1280., 720.);

pub struct Guide {
    pub(crate) form: FormFactor,
    host_id: u64,
    pub(crate) search: search_ui::Search,
    pub(crate) band: band::Band,
    setup_gate: SetupGate,
    first_frame: FirstFrame,
    pub(crate) count_text: rune::LiveText,
    count: Deadline<(u64, f64)>,
    pub(crate) setup: Option<Setup>,
    pub(crate) source: source_flow::SourceFlow,
    pub(crate) update: sparrow_guide_session::UpdateSnapshot,
    pub(crate) status: Option<Arc<CatalogStatus>>,
    pub(crate) watch_history: WatchHistoryState,
    /// The clock Home's history is merged at.
    history_clock: history::HistoryClock,
    pub(crate) hub: HubState,
    pub(crate) follows: FollowsState,
    /// The count of the viewer's edits, here or through another holder of the
    /// catalog, that made `follows`. Follows that change without it are the
    /// Hub's.
    follows_edits: u64,
    /// The Follow rows on screen: whose they are, and the Follows they show.
    pub(crate) follows_drawn: Drawn<Option<(FollowOrigin, FollowsState)>>,
    /// The list of Follows opened, and Home was given none since.
    follows_held: bool,
    /// A Follow press waits for its answer. One is written at a time.
    follow_pending: bool,
    /// The screen under the toolbar.
    pub(crate) shown: Shown,
    pub(crate) home: HomeScreen,
    /// OK is down on an Event card of a television's Home.
    centre_press: Option<centre_press::CentrePress>,
    pub(crate) screen: GuideScreen,
    pub(crate) layout: Layout,
    pub(crate) now: DateTime<FixedOffset>,
    /// Fraction of a half-hour accumulated from horizontal mouse wheel notches.
    pub(crate) hour_focus: Option<usize>,
    wheel_pan: f32,
    /// Where the Channel Group lane is held while a drag scrolls it.
    pub(crate) lane_grab: Option<guide_view::lane::Grab>,

    pub(crate) hover: Option<NowFocus>,
    pub(crate) icons: ChannelIcons,
    /// The decoded picture, or `None` when the host shows video on its own surface below the Guide.
    pub(crate) picture: Option<Pixels>,
    pub(crate) playback: playback_ui::PlaybackUi,
    pub(crate) marker: Option<PlayingMarker>,
    catalog: Arc<Catalog>,
    activation: Option<u64>,
    status_revision: Option<u64>,
    group_dwell: Deadline<GroupPrefetchTicket>,
    minute: Deadline<()>,
    pub(crate) rollover: Deadline<Rollover>,
    pub(crate) minute_turn: Deadline<()>,
    inbox: mpsc::Receiver<Message>,
    sender: Sender,
    observers: Vec<AbortOnDrop>,
    playback_updates: Option<AbortOnDrop>,
    pocket: pocket_ui::Pocket,
    host: host::Host,
}

/// Work to do at a time on Rune's clock. Clearing it cancels the work.
type Deadline<T> = Option<(T, f64)>;

/// Whether the app has drawn anything yet.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum FirstFrame {
    #[default]
    Wanted,
    OnItsWay,
    Presented,
}

/// Take a deadline that is due, or arm the window to wake when it will be.
/// Every deadline must pass through here in `poll`, after anything that can set it.
fn due<T>(deadline: &mut Deadline<T>, clock: f64, tx: &mut Tx) -> Option<T> {
    let at = deadline.as_ref()?.1;
    if clock >= at {
        return deadline.take().map(|(work, _)| work);
    }
    tx.wake_at(at);
    None
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum DiagnosticCopy {
    #[default]
    Ready,
    Pending(u64),
    Copied,
    Failed,
}

impl DiagnosticCopy {
    pub(crate) fn label(self, copied: &'static str) -> &'static str {
        match self {
            Self::Ready => "Copy diagnostics",
            Self::Pending(_) => "Copying…",
            Self::Copied => copied,
            Self::Failed => "Clipboard unavailable",
        }
    }
}

pub(crate) enum Message {
    Catalog {
        activation: Option<u64>,
        refreshing: bool,
        phase: Phase,
        revision: u64,
        status: Option<Arc<CatalogStatus>>,
    },
    Description(u64, Option<String>),
    GroupSaved(u64, bool),
    Variants(Arc<VariantPreferences>),
    WatchHistory(WatchHistoryState),
    /// The Hub published a new state.
    Hub,
    /// The catalog published Follows.
    Follows,
    FollowSaved(follows::FollowSaved),
    /// Something changed that Rune did not see.
    Redraw,
    /// The sheet scrolled while this first press was armed.
    Scrolled(source_flow::Confirmation),
    Groups(GroupPageRequest, Result<Page<ChannelGroupView>, CoreError>),
    Guide(
        GuidePageRequest,
        Result<Page<GuideWindowChannel>, CoreError>,
    ),
    Icon(Completion),
    /// What one of Home's reads found, taken by Home.
    Home(Box<dyn FnOnce(&mut HomeScreen) + Send>),
    /// What the Hub made of one of Home's Sports reads.
    Sports(home::SportsAnswer),
    Search(sparrow_tv_guide::search::SearchCompletion),
    Source(u64, source_flow::SourceResult),
    Tune(Tune),
    Host(host::Event),
    Playback(u64, Box<sparrow_installed_playback::tv::TvPlaybackSnapshot>),
    Subject(Box<playback_ui::SubjectResult>),
    Zap(playback_ui::Zap),
}

#[derive(Clone)]
pub(crate) struct Sender(mpsc::Sender<Message>, Arc<OnceLock<Waker>>);
impl Sender {
    pub(crate) fn send(&self, msg: Message) {
        if self.0.send(msg).is_ok()
            && let Some(wake) = self.1.get()
        {
            wake();
        }
    }
}

impl std::fmt::Debug for Guide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guide").finish_non_exhaustive()
    }
}

impl Guide {
    pub fn new(catalog: Arc<Catalog>, picture: Pixels, size: (f32, f32)) -> Self {
        Self::for_host(catalog, Some(picture), size, HOST, FormFactor::Desktop)
    }

    pub fn for_host(
        catalog: Arc<Catalog>,
        picture: Option<Pixels>,
        size: (f32, f32),
        host_id: u64,
        form: FormFactor,
    ) -> Self {
        let now = Local::now().fixed_offset();
        let mut screen = GuideScreen::new(now.to_utc(), *now.offset(), Default::default());
        let profile = Profile::select(form, size, None);
        let mut layout = Layout::placed(profile, size, Default::default(), Default::default());
        layout.focus_visible = form == FormFactor::Television;
        screen.set_board_metrics(layout.m.board);
        let (send, inbox) = mpsc::channel();
        let mut state = Self {
            search: search_ui::Search::new(),
            band: Default::default(),
            setup_gate: Default::default(),
            first_frame: FirstFrame::default(),
            setup: None,
            source: Default::default(),
            update: Default::default(),
            status: None,
            watch_history: WatchHistoryState::Loading,
            history_clock: history::HistoryClock::new(now.to_utc()),
            hub: HubState::LOADING,
            follows: FollowsState::Loading,
            follows_edits: 0,
            follows_drawn: Drawn::default(),
            follows_held: false,
            follow_pending: false,
            count_text: rune::LiveText::new("0"),
            count: None,
            shown: Shown::default(),
            home: HomeScreen::new(now.to_utc()),
            screen,
            layout,
            now,
            hour_focus: None,
            wheel_pan: 0.,
            lane_grab: None,
            centre_press: None,

            hover: None,
            icons: ChannelIcons::new(form),
            picture,
            form,
            host_id,
            playback: Default::default(),
            marker: None,
            catalog,
            activation: None,
            status_revision: None,
            group_dwell: None,
            minute: None,
            rollover: None,
            minute_turn: None,
            inbox,
            sender: Sender(send, Arc::default()),
            observers: Vec::new(),
            playback_updates: None,
            pocket: Default::default(),
            host: Default::default(),
        };
        state.place_home();
        state.observe();
        state
    }

    pub fn app(self) -> rune::App<Self> {
        self.app_with(Self::key)
    }

    /// The app with `on_key` for the keys nothing on screen takes, which a test
    /// wraps to see whether one is left to the host.
    fn app_with(self, on_key: fn(&mut Self, &KeyEvent, &mut Tx) -> bool) -> rune::App<Self> {
        let television = self.form == FormFactor::Television;
        let app = AppSpec {
            fonts: sparrow_guide_session::fonts::FONTS,
            families: (guide_view::SAIRA, "ui-monospace"),
            min_size: Some((480., 360.)),
            setup: Some(|s: &mut Guide, wake| {
                s.sender.1.get_or_init(|| wake);
            }),
            poll: Some(Self::poll),
            on_key: Some(on_key),
            ..AppSpec::without_init("Zippa", SIZE, guide_view::view)
        }
        .with_state(self)
        .media_keys()
        .on_key_capture(Self::shortcut)
        .on_focus(|s, focused, tx| {
            s.host.focused = focused;
            if !focused {
                s.disarm_confirmation();
                s.centre_press = None;
                // On Android this is the Activity's pause, which a stop and
                // Picture-in-Picture also begin with. A desktop window only
                // lost focus: the viewer may be copying the token elsewhere.
                if s.form != FormFactor::Desktop {
                    s.leave_front();
                }
                tx.set_cursor(None);
            }
        });
        // Only a television waits for a key to come up.
        if television {
            app.on_key_up_capture(Self::centre_released)
        } else {
            app
        }
    }

    fn observe(&mut self) {
        let Some(rt) = self.catalog.runtime() else {
            self.screen.catalog_open_failed();
            self.home.catalog_open_failed();
            return;
        };

        let host_id = self.host_id;
        let mut updates = self.catalog.subscribe();
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    {
                        let p = updates.borrow_and_update();
                        sender.send(Message::Catalog {
                            activation: p.activation(host_id),
                            phase: p.phase(),
                            refreshing: p.refreshing(),
                            revision: p.status_revision,
                            status: p.status.clone(),
                        });
                    }
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
        self.follow(self.catalog.variant_preferences(), Message::Variants);
        self.follow(self.catalog.watch_history(), Message::WatchHistory);
        self.follow(self.catalog.hub_state(), |_| Message::Hub);
        self.follow(self.catalog.follows(), |_| Message::Follows);
    }

    /// Put the value of `updates` in the inbox now and after each change.
    fn follow<T: Clone + Send + Sync + 'static>(
        &mut self,
        mut updates: tokio::sync::watch::Receiver<T>,
        message: fn(T) -> Message,
    ) {
        let Some(rt) = self.catalog.runtime() else {
            return;
        };
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    let value = updates.borrow_and_update().clone();
                    sender.send(message(value));
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
    }

    /// Headless frames advance virtual time without waiting for real I/O.
    pub fn prepare_snapshot(&mut self) -> Result<(), &'static str> {
        // XMLTV fixtures are generated relative to the current whole minute.
        self.now -= chrono::TimeDelta::seconds(self.now.second().into())
            + chrono::TimeDelta::nanoseconds(self.now.nanosecond().into());
        let deadline = rune::time::now() + Duration::from_secs(30);
        while self.screen.notice() == Some(sparrow_tv_guide::guide_screen::ScreenNotice::Loading)
            || self.screen.group_roster_status() == Some(sparrow_tv_guide::PageStatus::Loading)
            || self.icons.pending()
            || self.home.generation().is_some() && self.home.state() == HomeState::Loading
            || self.source.draft().busy
        {
            let msg = self
                .inbox
                .recv_timeout(deadline.saturating_duration_since(rune::time::now()))
                .map_err(|_| "Timed out preparing the guide snapshot.")?;
            self.apply(msg, 0.);
            self.icons.admit(&self.catalog, &self.sender);
        }
        self.prepare_description(deadline)
    }

    pub(crate) fn resize(&mut self, size: (f32, f32), tx: &mut Tx) {
        let profile = Profile::select(self.form, size, Some(self.layout.profile));
        self.turn(profile, size.1);
        let mut layout =
            Layout::placed(profile, size, self.layout.insets, self.pocket_mode(profile));
        layout.focus_visible = self.layout.focus_visible;
        let profile_changed = profile != self.layout.profile;
        self.layout = layout;
        // Every way into Watch places the layout again, so here the dock it
        // covers lets go of the keys.
        if self.watching() {
            self.playback.dock_focus = false;
        }
        if layout.time_chips() {
            self.screen
                .leave_timeline(self.now.to_utc(), *self.now.offset());
        } else {
            self.hour_focus = None;
            self.screen.set_viewing_instant(None, self.now.to_utc());
        }
        if profile_changed
            && !matches!(
                profile,
                Profile::Pocket(guide_view::layout::PocketClass::ShortLandscape, _)
            )
            && !self.fullscreen()
        {
            self.playback.menu = None;
        }
        self.screen.set_board_metrics(layout.m.board);
        self.place_home();
        if layout.insets.ime > 0.
            && let Some(sheet) = &self.source.sheet
        {
            tx.scroll_into_view(sheet.reveal(sheet.focus, &self.hub));
        }
        self.viewports(tx.scale());
        self.sync(tx.clock());
    }

    /// Publishes where the keys are. A television does it on every poll.
    fn publish_focus(&self) {
        if self.form != FormFactor::Television {
            self.publish_diagnostics(false);
        }
    }

    fn publish_diagnostics(&self, text_focused: bool) {
        self.catalog.publish_guide(
            self.shown,
            &self.screen,
            &self.home,
            self.playback
                .shown()
                .filter(|_| self.playback.dock_focus)
                .map(|target| target.number),
            self.open_list().map(|open| open.list.focus()),
            sparrow_guide_session::WorkflowDiagnostics {
                search: self.search.flow.state().view(),
                channel_results: self.search.flow.state().channels().len(),
                programme_results: self.search.flow.state().programmes().len(),
                hidden_groups: self.screen.exclusions().len(),
                groups_open: self.screen.group_chooser().is_some(),
                sources_open: self.source.sheet.is_some(),
                editor_open: self.source.editor.is_some() || text_focused,
                setup: self.setup.as_ref().map_or("None", |s| step_name(s.step())),
                setup_focus: self
                    .setup
                    .as_ref()
                    .map_or("None", |s| control_name(s.focus())),
            },
        );
    }

    fn first_frame_shown(&mut self, tx: &mut Tx) {
        self.first_frame = FirstFrame::Presented;
        self.catalog.guide_presented();
        self.poll_sports(tx.clock(), tx);
    }

    fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if let Some(sheet) = &mut self.source.sheet {
            sheet.hub.drawn.frame_begins();
        }
        self.follows_drawn.frame_begins();
        let presented = self.band.presented;
        let activation = self.activation;
        let was_fullscreen = self.fullscreen();
        let handoff = self.playback.state.still_handoff.clone();
        let search_focus = self.search.flow.focus();
        let source_focus = self.sheet_points_at();
        let selected = self.screen.selected_lane();
        let mut scrolls = false;
        // Rune's Android host never takes this callback, and one that waits keeps
        // Rune from skipping a frame that changed nothing. There the view tells
        // the host, which sends `Event::FirstFrame`.
        if self.form == FormFactor::Desktop && self.first_frame == FirstFrame::Wanted {
            self.first_frame = FirstFrame::OnItsWay;
            tx.after_presented(|s: &mut Guide, outcome, tx| {
                if matches!(outcome, rune::PresentedOutcome::Presented(_)) {
                    s.first_frame_shown(tx);
                } else {
                    s.first_frame = FirstFrame::Wanted;
                }
            });
        }
        while let Ok(msg) = self.inbox.try_recv() {
            match msg {
                Message::Host(event) => changed |= self.host_event(event, tx),
                msg => changed |= self.apply(msg, clock),
            }
        }
        if self.form != FormFactor::Desktop
            && self.playback.recovery.is_some()
            && self.playback.state.pending_zap.is_none()
            && handoff != self.playback.state.still_handoff
            && let Some(next) = self.playback.state.still_handoff.clone()
        {
            tx.after_presented(move |_: &mut Guide, outcome, _| {
                if matches!(outcome, rune::PresentedOutcome::Presented(_)) {
                    next.painted();
                }
            });
            changed = true;
        }
        if search_focus != self.search.flow.focus() {
            tx.scroll_into_view(format!("search-{:?}", self.search.flow.focus()));
            scrolls = true;
        }
        if let Some(sheet) = &self.source.sheet
            && source_focus != self.sheet_points_at()
        {
            tx.scroll_into_view(sheet.reveal(sheet.focus, &self.hub));
            scrolls = true;
        }
        if selected != self.screen.selected_lane()
            && self.screen.timeline().is_some()
            && let Some(i) = guide_view::lane::index(self.screen.selected_lane())
        {
            tx.scroll_into_view(format!("timeline-group-{i}"));
            scrolls = true;
        }
        changed |= self.poll_fling(clock, tx);
        changed |= self.poll_sources(clock, tx);
        if self.form != FormFactor::Desktop {
            self.poll_composition(tx);
        }
        let tv = self.form == FormFactor::Television;
        if tv {
            self.publish_diagnostics(tx.text_focused());
        }
        changed |= self.playback.poll(clock, tx, tv);
        self.poll_host(clock, was_fullscreen, tx);
        if self.activation.is_none() {
            return changed;
        }
        if !presented && self.band.presented {
            self.band.arrival = Some(((), clock + guide_view::ARRIVAL_SECONDS));
        }
        changed |= due(&mut self.band.arrival, clock, tx).is_some();
        if self.activation != activation {
            self.viewports(tx.scale());
        }
        // The next minute is set here, so check again to arm it.
        while due(&mut self.minute, clock, tx).is_some() {
            let now = DateTime::<Local>::from(tx.wall_time()).fixed_offset();
            self.minute = Some(((), clock + guide_view::minute::until_boundary(now)));
            if self.now.timestamp().div_euclid(60) != now.timestamp().div_euclid(60)
                || self.now.offset() != now.offset()
            {
                // Only the shown screen takes the new minute in what it draws.
                // Home announces no Programme, but its meters glide too.
                let guide = self.shown == Shown::Guide;
                self.rollover = guide
                    .then(|| Rollover::at(&self.screen, self.now, now))
                    .flatten()
                    .map(|roll| (roll, clock + Rollover::SECONDS));
                let glides = self.rollover.is_none() && (guide || self.home_has_channels());
                self.minute_turn = glides.then_some(((), clock + 0.6));
                self.now = now;
                self.refresh_playback_subject();
                self.screen.set_clock(now.to_utc(), *now.offset());
                if self.history_clock.advance(now.to_utc()) {
                    // A received viewing that was held back counts from now on.
                    // Home takes it as it takes the minute.
                    self.stage_history();
                }
                self.home.set_clock(now.to_utc(), *now.offset());
                self.sync(clock);
                changed = true;
            }
        }
        changed |= self.poll_band(clock, tx);
        self.tick_count(clock, tx);
        changed |= due(&mut self.rollover, clock, tx).is_some();
        changed |= due(&mut self.minute_turn, clock, tx).is_some();
        let rows = !self.screen.families().is_empty();
        self.band.slide.poll(rows, clock, tx);
        if let Some(ticket) = due(&mut self.group_dwell, clock, tx) {
            self.screen.prefetch(ticket);
            self.dispatch_reads(clock);
        }
        if let Some(ticket) = due(&mut self.search.dwell, clock, tx)
            && let Some(read) = self.search.flow.finish_debounce(ticket)
        {
            self.query_search(read);
        }
        self.poll_sports(clock, tx);
        if let Some(wait) = self.icons.admit(&self.catalog, &self.sender) {
            tx.wake_at(clock + wait.as_secs_f64());
        }
        // Rune lands a change no input caused. The player answers a moment after the
        // press, and its changes should still move. Scrolls jump, as they do on keys.
        if changed && !scrolls {
            tx.animated();
        }
        changed
    }

    fn apply(&mut self, msg: Message, clock: f64) -> bool {
        // Setup and Search draw from the Guide's pages, Home does not.
        let hidden = matches!(msg, Message::Groups(..) | Message::Guide(..))
            && self.shown == Shown::Home
            && self.setup.is_none()
            && self.search.flow.state().view() == sparrow_tv_guide::search::SearchView::Closed;
        let update = match msg {
            Message::Catalog {
                activation,
                phase,
                refreshing,
                revision,
                status,
            } => {
                self.band.refresh = refreshing;
                let resumed = self.activation != activation;
                if resumed {
                    self.activation = activation;
                    self.disarm_confirmation();
                    self.leave_front();
                    self.schedule_update(clock);
                    self.minute = activation.map(|_| ((), clock));
                    self.rollover = None;
                    self.group_dwell = None;
                    self.band.cancel_preview();
                    self.icons.hide();
                }
                if phase == Phase::StartupFailed {
                    self.screen.catalog_open_failed();
                    self.home.catalog_open_failed();
                    return true;
                }
                if activation.is_none() || (!resumed && self.status_revision == Some(revision)) {
                    return false;
                }
                let Some(status) = status else { return false };
                if self.status_revision.is_none()
                    && let Some(groups) = self.catalog.group_exclusions()
                {
                    self.screen.set_group_exclusions(groups);
                }
                self.status_revision = Some(revision);
                let previous = self.screen.generation();
                self.screen.catalog_status(&status);
                self.home.catalog_status(&status);
                self.sync_search(clock);
                self.setup_catalog(&status);
                self.status = Some(status);
                if previous != self.screen.generation() {
                    self.icons.reset();
                    self.refresh_playback_subject();
                }
                if resumed {
                    self.observe_playback();
                }
                PageUpdate::Applied
            }
            Message::Description(revision, description) => {
                return self.band.complete(revision, description);
            }
            Message::GroupSaved(revision, saved) => {
                return self.group_saved(revision, saved, clock);
            }
            Message::Groups(request, result) => self.screen.groups_completed(request, result),
            Message::Guide(request, result) => self.screen.guide_completed(request, result),
            Message::Variants(preferences) => {
                if self.screen.variant_preferences() == &preferences {
                    return false;
                }
                self.home.set_variant_preferences(Arc::clone(&preferences));
                self.screen.set_variant_preferences(preferences);
                self.sync_search(clock);
                PageUpdate::Applied
            }
            Message::WatchHistory(history) => {
                self.watch_history = history;
                self.rank_history();
                self.sync(clock);
                return true;
            }
            Message::Hub => {
                let before = self.home.revision();
                let sheet_changed = self.take_hub_state();
                self.reconcile_hub_focus();
                let home_changed = self.home.revision() != before;
                if home_changed {
                    self.sync(clock);
                    // Agent Control counts the labels Home just lost, also
                    // while the app is hidden and `sync` does nothing.
                    self.publish_focus();
                }
                return sheet_changed || (home_changed && self.home_in_view());
            }
            Message::Follows => return self.take_follows(clock),
            Message::FollowSaved(saved) => return self.follow_saved(saved, clock),
            Message::Redraw => return true,
            Message::Scrolled(armed) => {
                let sheet = self.source.sheet.as_mut();
                return sheet.is_some_and(|sheet| sheet.end(armed));
            }
            Message::Icon(completion) => return self.icons.apply(completion),
            Message::Home(complete) => {
                let before = self.home.revision();
                complete(&mut self.home);
                if self.home.revision() == before {
                    return false;
                }
                PageUpdate::Applied
            }
            Message::Sports(answer) => {
                if !self.sports_answered(answer, clock) {
                    return false;
                }
                PageUpdate::Applied
            }
            Message::Search(result) => self.finish_search(result, clock),
            Message::Source(session, result) => {
                if !self.source_result(session, result) {
                    return false;
                }
                PageUpdate::Applied
            }
            Message::Tune(tune) => {
                return self.finish_tune(tune, clock);
            }
            Message::Host(_) => return false,
            Message::Playback(activation, snapshot) => {
                return self.activation == Some(activation)
                    && self.playback_update(*snapshot, clock);
            }
            Message::Subject(result) => return self.apply_subject(*result, clock),
            Message::Zap(zap) => {
                self.finish_zap(zap);
                return false;
            }
        };
        if update == PageUpdate::Superseded || self.activation.is_none() {
            return false;
        }
        self.sync(clock);
        !hidden
    }

    fn sync(&mut self, clock: f64) {
        if self.activation.is_none() {
            return;
        }
        if self.screen.timeline().is_none() {
            self.wheel_pan = 0.;
        }
        // Whatever closed the list of Follows ends here. What changed under it
        // may still be on its way, and Sources is drawn from it at once.
        if self.follows_held && self.open_list().is_none() {
            self.take_follows(clock);
        }
        self.sync_home();
        self.sync_band(clock);
        if let Some(setup) = &mut self.setup {
            setup.roster(
                self.screen.generation(),
                self.screen.group_roster_status(),
                self.screen.group_roster(),
            );
        }
        self.publish_focus();
        self.dispatch_reads(clock);
        let ticket = self.screen.prefetch_ticket();
        if self.group_dwell.map(|(t, _)| t) != ticket {
            self.group_dwell = ticket.map(|t| (t, clock + GROUP_PREFETCH_DELAY.as_secs_f64()));
        }
        self.reconcile_icons();
    }

    pub(crate) fn reconcile_icons(&mut self) {
        let search_icons =
            guide_view::search_panel::visible_icons(&self.search.flow, self.search.visible.clone());
        let l = self.layout.region(self.layout.m.guide);
        let wanted = match self.shown {
            Shown::Home => search_icons
                .into_iter()
                .chain(guide_view::home::visible_icons(l, &self.home))
                .collect(),
            Shown::Guide => search_icons
                .into_iter()
                .chain(guide_view::channel_icon::visible_icons(&self.screen))
                .collect::<Vec<_>>(),
        };
        self.icons.reconcile(wanted, &self.catalog, &self.sender);
    }

    /// Run `work` off the UI thread and put its message in the inbox.
    fn deliver(&self, work: impl Future<Output = Option<Message>> + Send + 'static) {
        if let Some(rt) = self.catalog.runtime() {
            let sender = self.sender.clone();
            rt.spawn(async move {
                if let Some(message) = work.await {
                    sender.send(message);
                }
            });
        }
    }

    fn dispatch_reads(&mut self, clock: f64) {
        self.dispatch_home_reads(clock);
        for read in self.screen.take_reads() {
            let task = match read {
                GuideRead::Status => {
                    self.catalog.reconcile_status();
                    continue;
                }
                GuideRead::Groups(request) => self.catalog.read(move |core| {
                    let result = core.list_groups(request.query().clone());
                    Message::Groups(request, result)
                }),
                GuideRead::Guide(request) => self.catalog.read(move |core| {
                    let result = core.guide_window(request.query().clone());
                    Message::Guide(request, result)
                }),
            };
            if let Some(task) = task {
                self.deliver(async { task.await.ok() });
            }
        }
    }
}

#[cfg(test)]
mod tests;
