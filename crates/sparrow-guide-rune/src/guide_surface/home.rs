//! Home beside the Guide: which screen is shown, Home's keys, presses and
//! scrolling, its reads, and Watch History as it ranks it. What Home holds
//! and where its focus goes is `HomeScreen`'s; its drawing is `guide_view`'s.

use super::{FirstFrame, Guide, Message, due};
use crate::guide_view;
use rune::{Key, KeyEvent, Tx};
use sparrow_core::{CatalogAccess, SportsFailure};
use sparrow_guide_session::Shown;
use sparrow_hub_client::Enriched;
use sparrow_installed_catalog::WatchHistoryState;
use sparrow_installed_playback::tv::{TvPlaybackCommand as Command, TvPlaybackPhase};
use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ScreenKey, ToolbarControls, ToolbarFocus},
    home::{
        CarrierFocus, HomeAction, HomeFocus, HomeHistory, HomeJump, HomeRead, HomeRow, HomeScreen,
        HomeTune, SportsRead, Viewed, ViewedSubject,
    },
};
use std::time::Duration;

/// Watch History as Home ranks it. The text stays in memory only.
pub(super) fn home_history(state: &WatchHistoryState) -> HomeHistory {
    let history = match state {
        WatchHistoryState::Loading => return HomeHistory::Loading,
        WatchHistoryState::Off => return HomeHistory::Off,
        WatchHistoryState::Ready(history) => history,
    };
    let viewed = history.records().iter().map(|record| {
        let channel = record.channel();
        Viewed {
            ended_at: record.ended_at(),
            watched_seconds: record.watched_seconds(),
            group: channel.group().to_owned(),
            name: channel.name().to_owned(),
            subject: channel.subject().map(|subject| ViewedSubject {
                title: subject.title().to_owned(),
                sides: subject
                    .home()
                    .zip(subject.away())
                    .map(|(home, away)| (home.to_owned(), away.to_owned())),
                label: subject.label().map(str::to_owned),
                starts_at: subject.starts_at(),
            }),
        }
    });
    HomeHistory::Ready(viewed.collect())
}

/// Rune's clock as Home takes it.
fn moment(clock: f64) -> Duration {
    Duration::from_secs_f64(clock)
}

/// What the Hub made of a Sports read.
pub(crate) struct SportsAnswer {
    read: SportsRead,
    /// How many of the read's Events, its first ones, the request held.
    sent: usize,
    /// `None`: the request ended unanswered.
    enriched: Option<Enriched>,
}

impl Guide {
    /// Shows `shown`. The dock gives up focus, so the next key acts on the
    /// screen in view.
    pub(super) fn show(&mut self, shown: Shown, clock: f64) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        self.hover = None;
        self.hour_focus = None;
        // What moved the screen that is left ends with it.
        self.pocket.fling = None;
        self.rollover = None;
        self.minute_turn = None;
        self.playback.dock_focus = false;
        self.home.close_chooser();
        if shown == Shown::Home {
            self.home.focus_content();
        }
        self.sync(clock);
    }

    /// Whether the shown screen has nothing to draw yet.
    pub(crate) fn loading(&self) -> bool {
        match self.shown {
            Shown::Home => self.home.state() == sparrow_tv_guide::home::HomeState::Loading,
            Shown::Guide => {
                self.screen.notice() == Some(sparrow_tv_guide::guide_screen::ScreenNotice::Loading)
            }
        }
    }

    /// Whether Home has Channel cards, which show how far a Programme is.
    pub(super) fn home_has_channels(&self) -> bool {
        let mut rows = self.home.rows().iter();
        rows.any(|row| row.kind == HomeRow::Watched)
    }

    /// Whether Home's Carrier sheet is open over Home.
    pub(crate) fn choosing_carrier(&self) -> bool {
        self.home.chooser().is_some()
    }

    /// Home's geometry, and the controls each screen's toolbar draws in this
    /// layout. The keys step along these and the toolbars draw by them.
    pub(super) fn place_home(&mut self) {
        let l = self.layout;
        let mut metrics = guide_view::home::metrics(l.region(l.m.guide));
        metrics.chips = guide_view::carrier_sheet::chip_lines(l.region(l.m.sheet));
        self.home.set_metrics(metrics);
        self.place_toolbars();
    }

    pub(super) fn place_toolbars(&mut self) {
        let [home, guide] =
            [Shown::Home, Shown::Guide].map(|shown| guide_view::toolbar_controls(self, shown));
        self.home.set_toolbar(&home);
        self.screen.set_toolbar(&guide);
    }

    /// The controls the shown screen's toolbar draws.
    pub(crate) fn toolbar(&self) -> &ToolbarControls {
        match self.shown {
            Shown::Home => self.home.toolbar(),
            Shown::Guide => self.screen.toolbar(),
        }
    }

    /// The shown screen's focused toolbar control.
    pub(crate) fn toolbar_focus(&self) -> Option<ToolbarFocus> {
        match (self.shown, self.screen.focus()) {
            (Shown::Home, _) => self.home.toolbar_focus(),
            (Shown::Guide, ScreenFocus::Toolbar(control)) => Some(control),
            (Shown::Guide, _) => None,
        }
    }

    /// Focuses a control on the shown screen's toolbar. Returns false when
    /// the toolbar does not draw it.
    pub(super) fn set_toolbar_focus(&mut self, control: ToolbarFocus) -> bool {
        match self.shown {
            Shown::Home => self.home.set_focus(HomeFocus::Toolbar(control)),
            Shown::Guide => self.screen.set_focus(ScreenFocus::Toolbar(control)),
        }
    }

    /// A press on the shown screen's toolbar.
    pub(crate) fn activate_toolbar(&mut self, control: ToolbarFocus, tx: &mut Tx) {
        match self.shown {
            Shown::Home => self.activate_home(HomeFocus::Toolbar(control), tx),
            Shown::Guide => self.activate_control(ScreenFocus::Toolbar(control), tx),
        }
    }

    pub(super) fn sync_home(&mut self) {
        // The Guide owns which Channel Groups are hidden. Home follows it.
        if self.home.exclusions() != self.screen.exclusions() {
            self.home.set_exclusions(self.screen.exclusions().clone());
        }
    }

    /// Before the catalog activates the Guide, as when it failed to start,
    /// only the way between the screens works.
    pub(super) fn inactive_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        match key {
            _ if tx.key_repeat() => false,
            Key::Enter
                if self.shown == Shown::Home && self.home.focus() == HomeFocus::OpenGuide =>
            {
                self.show(Shown::Guide, tx.clock());
                true
            }
            Key::Escape if self.shown == Shown::Guide => {
                self.show(Shown::Home, tx.clock());
                true
            }
            _ => false,
        }
    }

    /// Back on the shown screen. False leaves it to the host, which leaves
    /// the app on a television or a phone.
    pub(super) fn screen_back(&mut self, clock: f64) -> bool {
        let toolbar = self.toolbar_focus().filter(|_| !self.playback.dock_focus);
        match (self.shown, toolbar) {
            (Shown::Home, Some(_)) => {
                self.home.focus_content();
                self.sync(clock);
            }
            (Shown::Home, None) => return false,
            // Back from Search returns to the playing row.
            (Shown::Guide, Some(ToolbarFocus::Search)) => {
                self.screen
                    .restore_playback_focus(self.marker.as_ref().map(|m| &m.channel), false);
                self.sync(clock);
            }
            (Shown::Guide, _) => self.show(Shown::Home, clock),
        }
        true
    }

    /// Keys on Home and on its Carrier sheet.
    pub(super) fn home_press(&mut self, key: ScreenKey, tx: &mut Tx) {
        self.icons.navigate();
        let playing = self.home_playing();
        let action = self.home.press(key, playing.as_ref());
        match action {
            HomeAction::None => {}
            HomeAction::Tune(tune) => self.home_tune(tune),
            HomeAction::Unavailable => {
                self.say("This action is unavailable.", tx.clock());
            }
            HomeAction::ShowGuide => self.show(Shown::Guide, tx.clock()),
            HomeAction::Search => self.open_search(tx),
            HomeAction::Update => self.open_sources_on_update(),
            HomeAction::Sources => self.open_sources(),
        }
        guide_view::carrier_sheet::reveal(&self.home, tx);
        self.sync(tx.clock());
    }

    /// A press on Home: focus its target without scrolling to it, then
    /// Activate it.
    pub(crate) fn activate_home(&mut self, focus: HomeFocus, tx: &mut Tx) {
        if self.activation.is_none() {
            if focus == HomeFocus::OpenGuide {
                self.show(Shown::Guide, tx.clock());
            }
            return;
        }
        if self.home.set_focus(focus) {
            self.playback.dock_focus = false;
            self.layout.focus_visible = false;
            self.home_press(ScreenKey::Activate, tx);
        }
    }

    /// A press in the open Carrier sheet.
    pub(crate) fn activate_carrier(&mut self, focus: CarrierFocus, tx: &mut Tx) {
        if self.home.set_chooser_focus(focus) {
            self.home_press(ScreenKey::Activate, tx);
        }
    }

    pub(crate) fn close_carriers(&mut self, clock: f64) {
        if self.home.close_chooser() {
            self.sync(clock);
        }
    }

    /// Page keys move Home a screen of rows, Home and End reach the ends of
    /// the focused row, and Tab moves between the toolbar and the rows. They
    /// act on what is in view, so the dock gives up focus.
    pub(super) fn home_shortcut(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let jump = match event.key {
            Key::PageUp => Some(HomeJump::PageUp),
            Key::PageDown => Some(HomeJump::PageDown),
            Key::Home => Some(HomeJump::RowStart),
            Key::End => Some(HomeJump::RowEnd),
            Key::Tab => None,
            _ => return false,
        };
        self.playback.dock_focus = false;
        self.layout.focus_visible = true;
        if let Some(jump) = jump {
            self.icons.navigate();
            self.home.jump(jump);
        } else if self.home.toolbar_focus().is_some() {
            self.home.focus_content();
        } else {
            self.set_toolbar_focus(ToolbarFocus::Search);
        }
        self.sync(tx.clock());
        true
    }

    /// Moves Home's rows by `dy`, and the cards of `row` by `dx`, in points.
    pub(crate) fn scroll_home(
        &mut self,
        row: Option<HomeRow>,
        dx: f32,
        dy: f32,
        tx: &mut Tx,
    ) -> bool {
        if self.activation.is_none() || self.fullscreen() {
            return false;
        }
        let unit = self.layout.unit;
        let mut moved = dy != 0. && self.home.scroll_by(-dy / unit);
        if let Some(row) = row.filter(|_| dx != 0.) {
            moved |= self.home.scroll_row_by(row, -dx / unit);
        }
        if moved {
            self.layout.focus_visible = false;
            self.icons.navigate();
            self.sync(tx.clock());
        }
        moved
    }

    pub(super) fn dispatch_home_reads(&mut self, clock: f64) {
        for read in self.home.take_reads() {
            match read {
                HomeRead::Status => self.catalog.reconcile_status(),
                HomeRead::Events(read) => {
                    let unavailable = read.unavailable();
                    let run = move |core: &CatalogAccess| read.run(core);
                    self.dispatch_home_read(run, unavailable, HomeScreen::events_completed);
                }
                HomeRead::Watched(read) => {
                    let unavailable = read.unavailable();
                    let run = move |core: &CatalogAccess| read.run(core);
                    self.dispatch_home_read(run, unavailable, HomeScreen::watched_completed);
                }
                HomeRead::Sports(read) => self.ask_sports(read, clock),
            }
        }
    }

    /// Whether the window draws Home: not the Guide, and neither Setup, nor
    /// fullscreen video, nor Watch in its place. A sheet over it leaves it in
    /// view.
    pub(super) fn home_in_view(&self) -> bool {
        self.shown == Shown::Home && self.setup.is_none() && !self.fullscreen() && !self.watching()
    }

    /// Wakes Home at the moments it wants to ask about Sports, the only thing
    /// that makes such a read. None of it runs before the first frame, while
    /// the app is hidden, or while Home is not in view: a question is about what
    /// Home shows, so an Event that comes and goes unseen is never sent. Shown
    /// again, Home waits what then remains. An answer under way is still taken.
    pub(super) fn poll_sports(&mut self, clock: f64, tx: &mut Tx) {
        if self.activation.is_none()
            || self.first_frame != FirstFrame::Presented
            || !self.home_in_view()
        {
            return;
        }
        let now = moment(clock);
        while let Some(at) = self.home.arm_sports_timer(now) {
            if due(&mut Some(((), at.as_secs_f64())), clock, tx).is_none() {
                return;
            }
            // `clock` can round to just before the moment it reached.
            self.home.sports_timer_fired(now.max(at));
            self.dispatch_home_reads(clock);
        }
    }

    /// Asks under the Hub's permit. Without one the read fails at once, and
    /// nothing was sent.
    fn ask_sports(&mut self, read: SportsRead, clock: f64) {
        let asked = (self.hub.permit().zip(self.catalog.hub()))
            .and_then(|(permit, hub)| hub.enrich(permit, read.events()));
        let Some((sent, request)) = asked else {
            let failed = read.completed(0, Err(SportsFailure::UNSTATED));
            self.home.sports_completed(failed, moment(clock));
            return;
        };
        self.deliver(async move {
            let enriched = request.await;
            Some(Message::Sports(SportsAnswer {
                read,
                sent,
                enriched,
            }))
        });
    }

    /// Hands Home an answer, which counts only under the permit Home follows
    /// now. Returns whether a label changed.
    pub(super) fn sports_answered(&mut self, answer: SportsAnswer, clock: f64) -> bool {
        let outcome = (answer.enriched.zip(self.hub.permit()))
            .and_then(|(enriched, followed)| enriched.outcome_for(followed))
            .unwrap_or(Err(SportsFailure::UNSTATED));
        let before = self.home.revision();
        let completion = answer.read.completed(answer.sent, outcome);
        self.home.sports_completed(completion, moment(clock));
        self.home.revision() != before
    }

    /// Runs one of Home's reads on the catalog worker and hands Home what it
    /// found, or `unavailable` when the read cannot start or is lost.
    fn dispatch_home_read<C: Send + 'static>(
        &mut self,
        run: impl FnOnce(&CatalogAccess) -> C + Send + 'static,
        unavailable: C,
        complete: fn(&mut HomeScreen, C),
    ) {
        let Some(task) = self.catalog.read(run) else {
            return complete(&mut self.home, unavailable);
        };
        self.deliver(async move {
            let found = task.await.unwrap_or(unavailable);
            Some(Message::Home(Box::new(move |home| complete(home, found))))
        });
    }

    /// The selected Channel while it plays or starts: Home's cards tune it in
    /// preference to their default member. A failed or stopping selection
    /// decides nothing, so a card tunes its default member then.
    fn home_playing(&self) -> Option<sparrow_core::ChannelId> {
        let state = &self.playback.state;
        match state.phase {
            TvPlaybackPhase::Failed { .. } | TvPlaybackPhase::Stopping => None,
            _ => state.selected.as_ref().map(|target| target.channel.clone()),
        }
    }

    /// Tunes a Home member. The selected Channel is not tuned again: its
    /// failure is shown again, and on a portrait phone its card shows Watch
    /// as a dock tap does.
    fn home_tune(&mut self, tune: HomeTune) {
        // Every activation supersedes the tune work before it, including one
        // that sends nothing: a lookup still running is dropped.
        self.playback.cancel_zap();
        let watch = self.portrait(self.layout.profile);
        let state = &self.playback.state;
        let selected = (state.selected.as_ref()).is_some_and(|t| t.channel == tune.channel);
        match state.phase {
            // `(selected, Stopping)` means the owner is switching to the
            // selected Channel and starts it once the old session stops,
            // without changing fullscreen. A Tune of it now would be a
            // same-Channel tune, which the owner turns into Fullscreen, and
            // no other command plays it, so nothing is sent.
            TvPlaybackPhase::Stopping if selected => self.show_watch(),
            TvPlaybackPhase::Failed { .. } if selected && !watch => {
                self.send_playback(Command::Fullscreen);
            }
            _ if selected && watch => self.show_watch(),
            // Home stores no Quality Variant choice. A preference is keyed by a
            // Channel's base name: an Event Channel's name changes with every
            // listing, so a stored choice would never apply again, and a
            // Channel card already tunes the variant the Guide's choice picks.
            _ => self.screen_tune(tune.channel, false),
        }
    }
}
