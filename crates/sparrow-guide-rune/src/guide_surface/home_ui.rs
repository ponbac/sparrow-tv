//! Home on this surface: it reads the events, takes the keys, plays, and learns
//! what the viewer watches.

use super::{home_visit::HomeVisits, playback_ui::Stage, *};
use crate::guide_view::{home, layout::PocketClass, sport_art};
use sparrow_core::{
    CatalogAccess, CatalogGeneration, ChannelId, PageLimit, PageRequest, ScheduleQuery,
    SportsEvent, SportsTeam,
};
use sparrow_installed_catalog::ChosenFrom;
use sparrow_installed_playback::tv::TvPlaybackCommand as Command;
use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ScreenKey},
    home::{Home, HomeAction, HomeCell, HomeChannel, HomeFocus, HomeIntent, HomeShape, HomeTab},
    interests::{InterestChange, Interests},
};
use tokio::sync::oneshot;

const CHANNELS: usize = 10;
/// Viewing is saved in steps of this many minutes.
const WATCHED: u32 = 5;

#[derive(Default)]
pub(crate) struct HomeUi {
    pub state: Home,
    /// The viewer went to the Guide.
    closed: bool,
    /// What the layout has room for, and where the picture goes there, while Home is open.
    placed: Option<(HomeShape, [f32; 4])>,
    read: Option<AbortOnDrop>,
    /// The page over Home where the viewer says what to see there.
    pub(super) interests: Option<Interests>,
    /// The parts of the taste that are being saved.
    pub(super) unsaved: usize,
    /// The Channel that plays, and for how many minutes in a row.
    watching: Option<(ChannelId, u32)>,
    pub visits: HomeVisits,
    /// The viewer has gone from Home to fullscreen since the app started.
    pub knows_fullscreen: bool,
}

pub(crate) struct HomeRead {
    pub(super) generation: CatalogGeneration,
    /// Only for a new catalog. They stay the same until the next one.
    pub(super) events: Option<Vec<SportsEvent>>,
    pub(super) channels: Vec<HomeChannel>,
}

impl HomeUi {
    pub(super) fn reads(&self) -> bool {
        self.read.is_some()
    }
}

impl Guide {
    /// Home takes the place of the Guide.
    pub(crate) fn home_open(&self) -> bool {
        !self.home.closed && self.home.state.is_available() && self.setup.is_none()
    }

    /// Whether the app starts on Home depends on the events in the catalog.
    pub(crate) fn home_undecided(&self) -> bool {
        self.screen.generation().is_some() && self.home.state.generation().is_none()
    }

    pub(super) fn read_home(&mut self) {
        let Some(generation) = self.screen.generation() else {
            return;
        };
        let now = self.now;
        // The offset of a listing is that of its own day.
        let local = now.with_timezone(&Local);
        let new = self.home.state.generation() != Some(generation);
        let channels = self.home.state.taste().channels(CHANNELS);
        let read = self.catalog.read(move |core| {
            let events = new.then(|| core.sports_events(generation, &local).unwrap_or_default());
            let channels = channels.into_iter().filter_map(|id| {
                home_channel(core, generation, &ChannelId::parse(id).ok()?, now.to_utc())
            });
            Message::Home(HomeRead {
                generation,
                channels: channels.collect(),
                events,
            })
        });
        if let Some(read) = read {
            self.home.read = Some(AbortOnDrop(read.abort_handle()));
            self.deliver(async { read.await.ok() });
        }
    }

    pub(super) fn home_read(&mut self, read: HomeRead) -> bool {
        if Some(read.generation) != self.screen.generation() {
            return false;
        }
        self.home.read = None;
        let home = &mut self.home.state;
        home.set_hidden_groups(self.screen.exclusions());
        home.set_clock(self.now.to_utc());
        home.set_channels(read.channels);
        if let Some(events) = read.events {
            sport_art::prepare(&events);
            home.set_events(read.generation, events);
        }
        // Without anything to show the app is on the Guide, and it stays there.
        self.home.closed |= !self.home.state.is_available();
        true
    }

    /// Decides on the first frame whether the app starts on Home. With watched
    /// Channels but no event to show, that needs another read first.
    pub(super) fn hydrate_home(&mut self, generation: CatalogGeneration, events: Vec<SportsEvent>) {
        let mut home = Home::default();
        home.set_taste(self.catalog.taste());
        home.set_hidden_groups(self.screen.exclusions());
        home.set_clock(self.now.to_utc());
        sport_art::prepare(&events);
        home.set_events(generation, events);
        if home.is_available() || home.taste().channels(1).is_empty() {
            self.home.closed |= !home.is_available();
            self.home.state = home;
        }
    }

    pub(super) fn home_catalog(&mut self) {
        self.read_taste();
        self.read_home();
    }

    pub(super) fn home_minute(&mut self) {
        self.home.state.set_clock(self.now.to_utc());
        self.note_viewing();
        if self.home_open() && self.home.read.is_none() {
            self.read_home();
        }
    }

    fn note_viewing(&mut self) {
        let playback = &self.playback;
        let channel = match &playback.state.selected {
            Some(target) if playback.stage() == Stage::Playing => target.channel.clone(),
            _ => {
                self.home.watching = None;
                return;
            }
        };
        let minutes = match &self.home.watching {
            Some((last, minutes)) if *last == channel => minutes + 1,
            _ => 0,
        };
        if minutes > 0 && minutes % WATCHED == 0 {
            let habits = self.home.state.habits(&channel);
            self.await_taste(self.catalog.watched(habits, WATCHED));
        }
        self.home.watching = Some((channel, minutes));
    }

    /// Until all of it is saved, what is saved is older than what Home shows.
    pub(super) fn await_taste(&mut self, save: Option<oneshot::Receiver<bool>>) {
        if let Some(saved) = save {
            self.home.unsaved += 1;
            self.deliver(async move {
                saved.await.ok();
                Some(Message::TasteSaved)
            });
        } else {
            self.read_taste();
        }
    }

    pub(super) fn taste_saved(&mut self) -> bool {
        self.home.unsaved -= 1;
        self.read_taste();
        // The player shows the teams of its match too.
        self.home_open() || self.home.state.playing_event().is_some()
    }

    /// Takes what is saved. After a choice that could not be saved, that is the one
    /// before it, and the large cards go back with it.
    fn read_taste(&mut self) {
        if self.home.unsaved > 0 {
            return;
        }
        let saved = self.catalog.taste();
        let home = &mut self.home.state;
        let shown = home.taste();
        if shown.interests != saved.interests || shown.teams != saved.teams {
            home.prefer(saved);
        } else {
            home.set_taste(saved);
        }
    }

    /// Goes to Home, or from Home to the Guide.
    pub(crate) fn show_home(&mut self, open: bool, tx: &mut Tx) {
        self.home.closed = !open;
        self.playback.dock_focus = false;
        self.hover = None;
        self.home.interests = None;
        self.home.state.close();
        if open {
            let home = &mut self.home.state;
            home.set_hidden_groups(self.screen.exclusions());
            home.reset();
            self.read_home();
        } else {
            let playing = self.marker.as_ref().map(|marker| &marker.channel);
            self.screen.restore_playback_focus(playing, false);
        }
        tx.instant();
        self.place_home(tx);
        self.reveal_home(tx);
    }

    /// The front page, where a wide window has a stage for the picture. In others the
    /// picture has one line of cards over it, but upright phones keep it above the page.
    fn home_shape(&self) -> Option<HomeShape> {
        self.home_open().then(|| {
            let pocket = self.layout.pocket();
            let upright = pocket.is_some_and(|p| p.class == PocketClass::Portrait);
            let stage = home::has_stage(self.layout);
            if self.playback.shown().is_some() && !upright && !stage {
                HomeShape::Over
            } else {
                HomeShape::Page {
                    columns: home::columns(self.layout),
                    stage,
                }
            }
        })
    }

    /// Home lies over the picture.
    pub(crate) fn home_over_picture(&self) -> bool {
        self.home_open() && self.home.state.shape() == HomeShape::Over
    }

    /// The picture plays inside the front page.
    pub(crate) fn home_staged(&self) -> bool {
        self.home_open() && self.home.state.staged().is_some()
    }

    fn home_dock(&self, shape: HomeShape) -> [f32; 4] {
        match shape {
            HomeShape::Over => home::dock(self.layout),
            HomeShape::Page { stage: true, .. } => home::stage(self.layout, &self.home.state),
            HomeShape::Page { stage: false, .. } => self.layout.m.dock,
        }
    }

    /// Lays out again when Home came, went or changed its shape. The picture moves with it.
    pub(super) fn place_home(&mut self, tx: &mut Tx) {
        let shape = self.home_shape();
        if self.home.placed != shape.map(|shape| (shape, self.home_dock(shape))) {
            let l = self.layout;
            self.resize((l.px(l.width), l.px(l.height)), tx);
        }
    }

    pub(super) fn place_home_dock(&mut self) {
        let shape = self.home_shape();
        if let Some(shape) = shape {
            self.home.state.set_shape(shape);
            self.layout.geometry.m.dock = self.home_dock(shape);
        }
        self.home.placed = shape.map(|shape| (shape, self.layout.m.dock));
    }

    /// Home follows what plays, and the focus follows Home. `choice` had the focus in the
    /// player before anything changed.
    pub(super) fn follow_playback(
        &mut self,
        was_fullscreen: bool,
        choice: Option<HomeAction>,
        tx: &mut Tx,
    ) {
        let shown = self.playback.shown();
        let playing = shown.map_or_else(Vec::new, |target| target.channels().cloned().collect());
        let large = self.home.state.selected();
        self.home.state.set_playing(playing);
        if self.home_open() && large != self.home.state.selected() {
            self.reconcile_icons();
        }
        self.restore_player_choice(choice);
        self.place_home(tx);
        if !self.home_open() || was_fullscreen == self.fullscreen() {
            return;
        }
        if was_fullscreen {
            if self.home_staged() {
                // The large card is always in view, so the lists stay where they are.
                self.home.state.return_to_stage();
            } else {
                self.home.state.reset();
                self.reveal_home(tx);
            }
        } else {
            self.home.knows_fullscreen = true;
            if self.home.state.playing_event().is_some() {
                self.show_player_choices(tx.clock());
            }
        }
    }

    pub(super) fn home_key(&mut self, key: ScreenKey, tx: &mut Tx) {
        match key {
            ScreenKey::Arrow(direction) => {
                self.icons.navigate();
                self.home.state.move_focus(direction);
                self.reveal_home(tx);
            }
            ScreenKey::Activate => self.activate_home(tx),
        }
        self.sync(tx.clock());
    }

    /// Whether Back had something to do on Home. It goes to the picture first, and from
    /// there it stops what plays.
    pub(super) fn leave_home_part(&mut self, tx: &mut Tx) -> bool {
        let home = &mut self.home.state;
        if home.close() || home.return_to_stage() {
            self.layout.focus_visible = true;
            self.reveal_home(tx);
            return true;
        }
        (self.home_over_picture() || self.home_staged())
            && self.external_playback_intent(Command::Stop)
    }

    pub(crate) fn press_tab(&mut self, tab: HomeTab, tx: &mut Tx) {
        self.layout.focus_visible = false;
        self.visit_tab(tab, tx);
    }

    pub(super) fn visit_tab(&mut self, tab: HomeTab, tx: &mut Tx) {
        self.hour_focus = None;
        self.playback.dock_focus = false;
        if self.search.flow.is_open() {
            if tab == HomeTab::Search {
                self.open_search(tx);
                return;
            }
            self.dismiss_search(tx);
        }
        if self.home_open() {
            self.home.state.set_focus(HomeFocus::Tab(tab));
            self.activate_home(tx);
        } else if self.screen.set_focus(ScreenFocus::Toolbar(tab.into())) {
            self.press(ScreenKey::Activate, tx);
        }
        self.sync(tx.clock());
    }

    /// A press does what OK does with the focus there.
    pub(crate) fn press_home(&mut self, focus: HomeFocus, tx: &mut Tx) {
        self.layout.focus_visible = false;
        self.home.state.set_focus(focus);
        self.activate_home(tx);
        self.sync(tx.clock());
    }

    pub(super) fn activate_home(&mut self, tx: &mut Tx) {
        let intent = self.home.state.activate();
        match intent {
            HomeIntent::None => self.reveal_home(tx),
            HomeIntent::Open(HomeTab::Home) => self.close_interests(tx),
            HomeIntent::Open(HomeTab::Guide) => self.show_home(false, tx),
            HomeIntent::Open(HomeTab::Search) => self.open_search(tx),
            HomeIntent::Open(HomeTab::Interests) => self.open_interests(tx),
            HomeIntent::Open(HomeTab::Sources) => self.open_sources(),
            HomeIntent::Watch { item, channel } => {
                self.note_home_choice(item, &channel, tx);
                self.watch_from_home(channel);
            }
            HomeIntent::AlreadyPlaying => {
                if !self.fullscreen() && !self.portrait(self.layout.profile) {
                    // Fullscreen alone would cancel a step to another Channel.
                    match self.playback.state.pending_zap.clone() {
                        Some(next) => self.tune_in_fullscreen(next.channel, ChosenFrom::Home),
                        None => {
                            self.toggle_fullscreen();
                        }
                    }
                }
                self.show_watch();
            }
            HomeIntent::Follow { team, followed } => self.follow_team(team, !followed),
        }
    }

    /// Another Channel for the match that plays, or one of its teams.
    pub(super) fn choose_for_match(&mut self, choice: usize) {
        match self.home.state.choose(choice) {
            HomeIntent::Watch { channel, .. } => self.watch_from_home(channel),
            HomeIntent::AlreadyPlaying => self.playback.conceal(),
            HomeIntent::Follow { team, followed } => self.follow_team(team, !followed),
            HomeIntent::None | HomeIntent::Open(_) => {}
        }
    }

    fn watch_from_home(&mut self, channel: ChannelId) {
        self.tune_channel(channel, ChosenFrom::Home);
        self.show_watch();
    }

    fn follow_team(&mut self, team: &SportsTeam, follow: bool) {
        let name = team.name().to_owned();
        let change = InterestChange::Team { name, follow };
        let mut taste = self.home.state.taste().clone();
        change.apply(&mut taste);
        self.home.state.set_taste(taste);
        self.save_choice(change);
    }

    /// Where the focus is on Home, and what is around it. New data can move it.
    pub(super) fn home_place(&self) -> Option<(HomeFocus, Option<HomeCell>, Vec<HomeAction>)> {
        let home = &self.home.state;
        let focus = home.focus();
        let cell = match focus {
            HomeFocus::Card(item) => home.cell(item).cloned(),
            _ => None,
        };
        let choices = match focus {
            HomeFocus::Choice(_) => home.offered().map(|event| home.choices(event)),
            _ => None,
        };
        self.home_open()
            .then_some((focus, cell, choices.unwrap_or_default()))
    }

    pub(super) fn reveal_home(&self, tx: &mut Tx) {
        let state = &self.home.state;
        let page = !self.home_over_picture();
        match state.focus() {
            HomeFocus::Choice(index) => {
                let sheet = state.opened().is_some();
                let choices = if sheet { home::SHEET } else { home::BESIDE };
                home::reveal_choice(choices, index, tx);
            }
            HomeFocus::Card(item)
                if !page || !state.cell(item).is_some_and(|c| state.is_at_top(c)) =>
            {
                tx.scroll_into_view(home::card_key(state, item));
            }
            HomeFocus::ShowInterests => tx.scroll_into_view("home-open-interests"),
            _ if page => tx.scroll_to_y("home-page", 0.),
            _ => {}
        }
    }
}

fn home_channel(
    core: &CatalogAccess,
    generation: CatalogGeneration,
    id: &ChannelId,
    now: DateTime<chrono::Utc>,
) -> Option<HomeChannel> {
    let number = core.channel_number(generation, id).ok()??;
    let family = core.channel_family(generation, number).ok()??;
    let channel = family.variants().iter().find(|c| c.id() == id)?.clone();
    let first = PageRequest::first(PageLimit::new(1).ok()?);
    let schedule = core.schedule(ScheduleQuery::new(id.clone(), first).with_from(now));
    let programme = schedule.ok().and_then(|page| page.items().first().cloned());
    Some(HomeChannel {
        channel,
        programme: programme.filter(|programme| programme.starts_at() <= now),
    })
}
