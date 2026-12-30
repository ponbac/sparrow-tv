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
use rune::{AppSpec, Pixels, Tx, Waker};
use sparrow_core::{
    CatalogStatus, ChannelGroupView, ChannelIcon, CoreError, GuideWindowChannel, Page,
};
use sparrow_guide_session::{
    FormFactor,
    catalog::{Catalog, Phase},
    channel_icons::AbortOnDrop,
};
use sparrow_guide_session::{control_name, step_name};
use sparrow_language::{Language, Text, text};
use sparrow_tv_guide::{
    GroupPageRequest, GuidePageRequest, PageUpdate, VariantPreferences,
    group_chooser::GroupChooser,
    guide_screen::{GROUP_PREFETCH_DELAY, GroupPrefetchTicket, GuideRead, GuideScreen},
    now_focus::NowFocus,
    setup::{Setup, SetupGate},
};
use std::{
    sync::{Arc, OnceLock, mpsc},
    time::Duration,
};
mod band;
pub(crate) mod cast_ui;
mod home_ui;
pub(crate) mod home_visit;
pub(crate) mod host;
mod input;
mod interests_ui;
mod media_controls;
pub(crate) mod playback_ui;
mod pocket_ui;
mod search_ui;
mod setup_ui;
mod shortcuts;
pub(crate) mod source_flow;
use playback_ui::Tune;

pub const HOST: u64 = 1;
const SIZE: (f32, f32) = (1280., 720.);

pub struct Guide {
    pub(crate) form: FormFactor,
    host_id: u64,
    pub(crate) search: search_ui::Search,
    pub(crate) home: home_ui::HomeUi,
    pub(crate) band: band::Band,
    setup_gate: SetupGate,
    pub(crate) count_text: rune::LiveText,
    count: Deadline<(u64, f64)>,
    pub(crate) setup: Option<Setup>,
    pub(crate) source: source_flow::SourceFlow,
    pub(crate) update: sparrow_guide_session::UpdateSnapshot,
    pub(crate) status: Option<Arc<CatalogStatus>>,
    pub(crate) screen: GuideScreen,
    pub(crate) layout: Layout,
    pub(crate) now: DateTime<FixedOffset>,
    /// Fraction of a half-hour accumulated from horizontal mouse wheel notches.
    pub(crate) hour_focus: Option<usize>,
    wheel_pan: f32,
    /// Where the Channel Group lane is held while a drag scrolls it.
    pub(crate) lane_grab: Option<guide_view::lane::Grab>,
    /// Last board scroll position synced to Rune's native TV scrollport (`(is_timeline, px_bits)`).
    board_scroll_synced: Option<(bool, u32)>,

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
    media: media_controls::MediaControls,
}

/// Work to do at a time on Rune's clock. Clearing it cancels the work.
type Deadline<T> = Option<(T, f64)>;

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
    pub(crate) fn label(self, copied: Text) -> Text {
        match self {
            Self::Ready => text("Copy diagnostics", "Kopiera diagnostik"),
            Self::Pending(_) => text("Copying…", "Kopierar…"),
            Self::Copied => copied,
            Self::Failed => text("Clipboard unavailable", "Urklipp är inte tillgängligt"),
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
    Language(Language),
    Groups(GroupPageRequest, Result<Page<ChannelGroupView>, CoreError>),
    Guide(
        GuidePageRequest,
        Result<Page<GuideWindowChannel>, CoreError>,
    ),
    Icon(Completion),
    Search(sparrow_tv_guide::search::SearchCompletion),
    /// The recent searches changed, or could not be saved.
    SearchesSaved,
    Home(home_ui::HomeRead),
    /// What the viewer follows or watches changed, or could not be saved.
    TasteSaved,
    Source(u64, source_flow::SourceResult),
    Tune(Tune),
    Host(host::Event),
    Playback(u64, Box<sparrow_installed_playback::tv::TvPlaybackSnapshot>),
    Cast(u64, Box<sparrow_installed_playback::tv::CastState>),
    Subject(Box<playback_ui::SubjectResult>),
    Zap(playback_ui::Zap),
    MediaSession(rune::MediaSession),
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
        layout.language = *catalog.language().borrow();
        screen.set_board_metrics(layout.m.board);
        let (send, inbox) = mpsc::channel();
        let mut state = Self {
            search: search_ui::Search::new(),
            home: Default::default(),
            band: Default::default(),
            setup_gate: Default::default(),
            setup: None,
            source: Default::default(),
            update: Default::default(),
            status: None,
            count_text: rune::LiveText::new("0"),
            count: None,
            screen,
            layout,
            now,
            hour_focus: None,
            wheel_pan: 0.,
            lane_grab: None,
            board_scroll_synced: None,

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
            media: Default::default(),
        };
        state.observe();
        state
    }

    pub fn app(self) -> rune::App<Self> {
        AppSpec {
            fonts: sparrow_guide_session::fonts::FONTS,
            families: (guide_view::SAIRA, "ui-monospace"),
            min_size: Some((480., 360.)),
            setup: Some(|s: &mut Guide, wake| {
                s.sender.1.get_or_init(|| wake);
            }),
            poll: Some(|s: &mut Guide, clock, tx| {
                let changed = s.poll(clock, tx);
                s.sync_media_controls(tx);
                s.note_home(tx);
                changed
            }),
            on_key: Some(Self::key),
            ..AppSpec::without_init("Zippa", SIZE, guide_view::view)
        }
        .with_state(self)
        .media_keys()
        .on_key_capture(Self::shortcut)
        .on_focus(|s, focused, tx| {
            s.host.focused = focused;
            if !focused {
                tx.set_cursor(None);
            }
            s.note_home(tx);
        })
        .on_visibility(|s, _, tx| {
            s.note_home(tx);
            tx.live_only();
        })
        .on_quit(|s, tx| s.end_home_visit(tx))
    }

    fn observe(&mut self) {
        let Some(rt) = self.catalog.runtime() else {
            self.screen.catalog_open_failed();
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
        let mut variants = self.catalog.variant_preferences();
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    sender.send(Message::Variants(variants.borrow_and_update().clone()));
                    if variants.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
        let mut language = self.catalog.language();
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    sender.send(Message::Language(*language.borrow_and_update()));
                    if language.changed().await.is_err() {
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
            || self.home.reads()
            || self.restores_guide_data()
            || self.icons.pending()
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

    /// A cold start publishes the Channels before their Programmes.
    fn restores_guide_data(&self) -> bool {
        self.status.as_ref().is_some_and(|status| {
            matches!(
                status.epg(),
                Some(sparrow_core::SourceState::Refreshing {
                    validated_at: None,
                    ..
                })
            )
        })
    }

    pub(crate) fn resize(&mut self, size: (f32, f32), tx: &mut Tx) {
        let profile = Profile::select(self.form, size, Some(self.layout.profile));
        self.turn(profile, size.1);
        let mut layout =
            Layout::placed(profile, size, self.layout.insets, self.pocket_mode(profile));
        layout.focus_visible = self.layout.focus_visible;
        layout.language = self.layout.language;
        let profile_changed = profile != self.layout.profile;
        self.layout = layout;
        let place = |s: &Self| (s.home_over_picture(), s.home.state.focus());
        let was = place(self);
        self.place_home_dock();
        if let Some(page) = self.interests() {
            if layout.focus_visible && !page.on_tabs() {
                tx.scroll_into_view(guide_view::interests::row_key(page.place()));
            }
        } else if was != place(self) || (layout.focus_visible && self.home_open()) {
            self.reveal_home(tx);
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
        if layout.insets.ime > 0.
            && let Some(sheet) = &self.source.sheet
        {
            tx.scroll_into_view(format!("sources-{:?}", sheet.focus));
        }
        self.viewports(tx.scale());
        self.sync(tx.clock());
        self.sync_board_scroll(tx);
    }

    pub(crate) fn sync_board_scroll(&mut self, tx: &mut Tx) {
        if self.form != FormFactor::Television {
            return;
        }
        if self.setup.is_some() || !self.band.presented || self.home_open() {
            self.board_scroll_synced = None;
            return;
        }
        let is_timeline = self.screen.timeline().is_some();
        let px = self
            .layout
            .region(self.layout.m.guide)
            .px(self.screen.scroll_offset());
        let next = (is_timeline, px.to_bits());
        if self.board_scroll_synced != Some(next) {
            self.board_scroll_synced = Some(next);
            tx.scroll_to_instant(
                if is_timeline {
                    "timeline-scroll"
                } else {
                    "board-scroll"
                },
                0.,
                px,
            );
        }
    }

    fn publish_diagnostics(&self, text_focused: bool) {
        self.catalog.publish_guide(
            &self.screen,
            self.playback
                .shown()
                .filter(|_| self.playback.dock_focus)
                .map(|target| target.number),
            sparrow_guide_session::WorkflowDiagnostics {
                home_open: self.home_open(),
                search_open: self.search.flow.is_open(),
                own_results: self.search.flow.state().own_count(),
                hidden_results: self.search.flow.state().hidden_count(),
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

    fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        let presented = self.band.presented;
        let activation = self.activation;
        let was_fullscreen = self.fullscreen();
        let handoff = self.playback.state.still_handoff.clone();
        let search_focus = self.search.flow.focus();
        let search_line = self.search.focus_line_in_view();
        let source_focus = self.source.sheet.as_ref().map(|sheet| sheet.focus);
        let lane = guide_view::lane::current(&self.screen);
        let chooser_focus = self.screen.group_chooser().map(GroupChooser::focus);
        let home_place = self.home_place();
        let player_choices = self.player_choices();
        let mut scrolls = false;
        while let Ok(msg) = self.inbox.try_recv() {
            match msg {
                Message::Host(event) => changed |= self.host_event(event, tx),
                msg => changed |= self.apply(msg, clock),
            }
        }
        if self.status_revision.is_none()
            && let Some(msg) = self.ready_catalog_snapshot()
        {
            changed |= self.apply(msg, clock);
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
        // New results can move the focused match out of view as well as replace it.
        if search_focus != self.search.flow.focus()
            || self.layout.focus_visible
                && search_line.is_some()
                && search_line != self.search.flow.focus_line()
        {
            tx.scroll_into_view(guide_view::search_panel::focus_key(
                self.search.flow.focus(),
            ));
            scrolls = true;
        }
        if let Some(focus) = self.source.sheet.as_ref().map(|sheet| sheet.focus)
            && Some(focus) != source_focus
        {
            tx.scroll_into_view(format!("sources-{focus:?}"));
            scrolls = true;
        }
        if lane != guide_view::lane::current(&self.screen) {
            guide_view::lane::reveal(&self.screen, guide_view::lane::current(&self.screen), tx);
            scrolls = true;
        }
        if chooser_focus != self.screen.group_chooser().map(GroupChooser::focus) {
            self.reveal_chooser_focus(tx);
            scrolls = true;
        }
        changed |= self.poll_fling(clock, tx);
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
        self.sync_cast_search(clock, tx);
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
                self.rollover = Rollover::at(&self.screen, self.now, now)
                    .map(|roll| (roll, clock + Rollover::SECONDS));
                self.minute_turn = self.rollover.is_none().then_some(((), clock + 0.6));
                self.now = now;
                self.refresh_playback_subject();
                self.screen.set_clock(now.to_utc(), *now.offset());
                self.sync_search_clock();
                self.home_minute();
                self.sync(clock);
                changed = true;
            }
        }
        let choice = player_choices
            .as_ref()
            .and_then(|(index, choices)| choices.get(*index).cloned());
        self.follow_playback(was_fullscreen, choice, tx);
        if self.layout.focus_visible && player_choices != self.player_choices() {
            self.reveal_player_choice(tx);
        }
        // After fullscreen the picture is in view already, and the lists stay.
        if self.layout.focus_visible && !was_fullscreen && home_place != self.home_place() {
            self.reveal_home(tx);
        }
        changed |= self.poll_band(clock, tx);
        self.tick_count(clock, tx);
        changed |= due(&mut self.rollover, clock, tx).is_some();
        changed |= due(&mut self.minute_turn, clock, tx).is_some();
        let rows = !self.screen.families().is_empty();
        self.band.slide.poll(rows, clock, tx);
        if let Some(ticket) = due(&mut self.group_dwell, clock, tx) {
            self.screen.prefetch(ticket);
            self.dispatch_reads();
        }
        if let Some(ticket) = due(&mut self.search.dwell, clock, tx)
            && let Some(read) = self.search.flow.finish_debounce(ticket)
        {
            self.query_search(read);
        }
        if let Some(wait) = self.icons.admit(&self.catalog, &self.sender) {
            tx.wake_at(clock + wait.as_secs_f64());
        }
        // Rune lands a change no input caused. The player answers a moment after the
        // press, and its changes should still move. Scrolls jump, as they do on keys.
        // Initial Guide landing snaps crisply on Frame 1 with zero fade/spring lag.
        if changed && !scrolls && presented {
            tx.animated();
        }
        self.sync_board_scroll(tx);
        changed
    }

    fn apply(&mut self, msg: Message, clock: f64) -> bool {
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
                    self.schedule_update(clock);
                    self.minute = activation.map(|_| ((), clock));
                    self.rollover = None;
                    self.group_dwell = None;
                    self.band.cancel_preview();
                    self.icons.hide();
                    self.playback.cast.window_changed();
                    self.home.state.reset();
                }
                if phase == Phase::StartupFailed {
                    self.screen.catalog_open_failed();
                    return true;
                }
                if activation.is_none() || (!resumed && self.status_revision == Some(revision)) {
                    return false;
                }
                let Some(status) = status else { return false };
                if self.status_revision.is_none() {
                    if let Some(groups) = self.catalog.group_exclusions() {
                        self.screen.set_group_exclusions(groups);
                    }
                    if let Some(order) = self.catalog.group_order() {
                        self.screen.set_group_order(order);
                    }
                    let variants = self.catalog.variant_preferences().borrow().clone();
                    self.screen.set_variant_preferences(variants);
                }
                self.status_revision = Some(revision);
                let previous = self.screen.generation();
                self.screen.catalog_status(&status);
                self.sync_search(clock);
                self.setup_catalog(&status);
                self.status = Some(status);
                if previous != self.screen.generation() {
                    self.icons.reset();
                    if let Some(generation) = self.screen.generation() {
                        self.hydrate_startup(generation);
                        self.home_catalog();
                    }
                    self.refresh_playback_subject();
                }
                if resumed {
                    self.observe_playback();
                    self.observe_cast(clock);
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
                self.screen.set_variant_preferences(preferences);
                self.sync_search(clock);
                PageUpdate::Applied
            }
            Message::Language(language) => {
                return std::mem::replace(&mut self.layout.language, language) != language;
            }
            Message::Icon(completion) => return self.icons.apply(completion),
            Message::Search(result) => self.finish_search(result, clock),
            Message::SearchesSaved => {
                self.searches_saved();
                return self.search.flow.is_open();
            }
            Message::Home(read) => {
                if !self.home_read(read) {
                    return false;
                }
                PageUpdate::Applied
            }
            Message::TasteSaved => return self.taste_saved(),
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
            Message::Cast(activation, state) => {
                return self.activation == Some(activation) && self.cast_update(*state, clock);
            }
            Message::Subject(result) => return self.apply_subject(*result, clock),
            Message::Zap(zap) => {
                self.finish_zap(zap);
                return false;
            }
            Message::MediaSession(session) => {
                self.media.session = Some(session);
                return false;
            }
        };
        if update == PageUpdate::Superseded || self.activation.is_none() {
            return false;
        }
        self.sync(clock);
        true
    }

    fn sync(&mut self, clock: f64) {
        if self.activation.is_none() {
            return;
        }
        if self.screen.timeline().is_none() {
            self.wheel_pan = 0.;
        }
        self.sync_band(clock);
        if let Some(setup) = &mut self.setup {
            setup.roster(
                self.screen.generation(),
                self.screen.group_roster_status(),
                self.screen.group_roster(),
            );
        }
        if self.form != FormFactor::Television {
            self.publish_diagnostics(false);
        }
        self.dispatch_reads();
        let ticket = self.screen.prefetch_ticket();
        if self.group_dwell.map(|(t, _)| t) != ticket {
            self.group_dwell = ticket.map(|t| (t, clock + GROUP_PREFETCH_DELAY.as_secs_f64()));
        }
        self.reconcile_icons();
    }

    pub(crate) fn reconcile_icons(&mut self) {
        let mut icons =
            guide_view::search_panel::visible_icons(&self.search.flow, self.search.visible.clone());
        if self.home_open() {
            if let Some(page) = self.home.interests.as_ref() {
                icons.extend(guide_view::interests::crests(page));
            }
            icons.extend(guide_view::home::icons(&self.home.state, self.form));
        } else {
            let families = &self.screen.families()[self.screen.visible_families(1)];
            let shown = families.iter().chain(self.screen.preview_family());
            icons.extend(
                shown
                    .filter_map(guide_view::channel_icon::family_icon)
                    .map(ChannelIcon::as_str),
            );
        }
        self.icons.reconcile(icons, &self.catalog, &self.sender);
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

    fn ready_catalog_snapshot(&self) -> Option<Message> {
        let updates = self.catalog.subscribe();
        let p = updates.borrow();
        let activation = p.activation(self.host_id);
        if activation.is_none() || (p.status.is_none() && p.phase() != Phase::StartupFailed) {
            return None;
        }
        Some(Message::Catalog {
            activation,
            phase: p.phase(),
            refreshing: p.refreshing(),
            revision: p.status_revision,
            status: p.status.clone(),
        })
    }

    fn hydrate_startup(&mut self, generation: sparrow_core::CatalogGeneration) {
        let Some(mut startup) = self.catalog.take_startup_guide(generation) else {
            return;
        };
        if startup.group_exclusions != *self.screen.exclusions() {
            return;
        }
        self.hydrate_home(generation, std::mem::take(&mut startup.events));
        self.icons.prepopulate(std::mem::take(&mut startup.icons));
        let mut remaining = Vec::new();
        for read in self.screen.take_reads() {
            match read {
                GuideRead::Groups(request)
                    if startup.groups_query.as_ref() == Some(request.query()) =>
                {
                    if let Some(page) = startup.groups_page.take() {
                        self.screen.groups_completed(request, Ok(page));
                    } else {
                        remaining.push(GuideRead::Groups(request));
                    }
                }
                GuideRead::Guide(request)
                    if startup.guide_query.as_ref() == Some(request.query()) =>
                {
                    if let Some(page) = startup.guide_page.take() {
                        self.screen.guide_completed(request, Ok(page));
                    } else {
                        remaining.push(GuideRead::Guide(request));
                    }
                }
                other => remaining.push(other),
            }
        }
        for read in remaining {
            self.dispatch_read(read);
        }
        if let Some((programme, description)) = startup.preview {
            self.hydrate_startup_preview(programme, description);
        }
    }

    fn dispatch_reads(&mut self) {
        for read in self.screen.take_reads() {
            self.dispatch_read(read);
        }
    }

    fn dispatch_read(&mut self, read: GuideRead) {
        let task = match read {
            GuideRead::Status => {
                self.catalog.reconcile_status();
                return;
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

#[cfg(test)]
mod tests;
