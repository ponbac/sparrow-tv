//! Home on this surface: it reads the events, takes the keys, plays, and learns
//! what the viewer watches.

use super::{home_visit::HomeVisits, playback_ui::Stage, *};
use crate::guide_view::{home, layout::PocketClass};
use sparrow_core::{
    CatalogAccess, CatalogGeneration, ChannelId, PageLimit, PageRequest, ScheduleQuery,
    SportsEvent, SportsTeam,
};
use sparrow_installed_catalog::ChosenFrom;
use sparrow_installed_playback::tv::TvPlaybackCommand as Command;
use sparrow_tv_guide::{
    guide_screen::ScreenKey,
    home::{Home, HomeAction, HomeCell, HomeChannel, HomeFocus, HomeIntent, HomeShape, HomeTab},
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
    /// What the layout has room for, while Home is open.
    placed: Option<HomeShape>,
    read: Option<AbortOnDrop>,
    /// The Channel that plays, and for how many minutes in a row.
    watching: Option<(ChannelId, u32)>,
    pub visits: HomeVisits,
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
        home.set_events(generation, events);
        if home.is_available() || home.taste().channels(1).is_empty() {
            self.home.closed |= !home.is_available();
            self.home.state = home;
        }
    }

    pub(super) fn home_catalog(&mut self) {
        self.home.state.set_taste(self.catalog.taste());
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

    fn await_taste(&self, save: Option<oneshot::Receiver<bool>>) {
        if let Some(saved) = save {
            self.deliver(async move {
                saved.await.ok();
                Some(Message::TasteSaved)
            });
        }
    }

    pub(super) fn taste_saved(&mut self) -> bool {
        self.home.state.set_taste(self.catalog.taste());
        // The player shows the teams of its match too.
        self.home_open() || self.home.state.playing_event().is_some()
    }

    /// Goes to Home, or from Home to the Guide.
    pub(crate) fn show_home(&mut self, open: bool, tx: &mut Tx) {
        self.home.closed = !open;
        self.playback.dock_focus = false;
        self.hover = None;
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

    /// The front page, or over the picture one line of cards. Upright phones keep the
    /// picture above the page.
    fn home_shape(&self) -> Option<HomeShape> {
        self.home_open().then(|| {
            let pocket = self.layout.pocket();
            let upright = pocket.is_some_and(|p| p.class == PocketClass::Portrait);
            if self.playback.shown().is_some() && !upright {
                HomeShape::Over
            } else {
                HomeShape::Page {
                    columns: home::columns(self.layout),
                }
            }
        })
    }

    /// Home lies over the picture.
    pub(crate) fn home_over_picture(&self) -> bool {
        self.home_open() && self.home.state.shape() == HomeShape::Over
    }

    /// Lays out again when Home came, went or changed its shape. The picture moves with it.
    pub(super) fn place_home(&mut self, tx: &mut Tx) {
        if self.home.placed != self.home_shape() {
            let l = self.layout;
            self.resize((l.px(l.width), l.px(l.height)), tx);
        }
    }

    pub(super) fn place_home_dock(&mut self) {
        self.home.placed = self.home_shape();
        if let Some(shape) = self.home.placed {
            self.home.state.set_shape(shape);
            if shape == HomeShape::Over {
                self.layout.geometry.m.dock = home::dock(self.layout);
            }
        }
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
        self.home.state.set_playing(playing);
        self.restore_player_choice(choice);
        self.place_home(tx);
        if !self.home_open() || was_fullscreen == self.fullscreen() {
            return;
        }
        if was_fullscreen {
            self.home.state.reset();
            self.reveal_home(tx);
        } else if self.home.state.playing_event().is_some() {
            self.show_player_choices(tx.clock());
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

    /// Whether Back had something to do on Home. Over the picture it goes to the front page.
    pub(super) fn leave_home_part(&mut self) -> bool {
        self.home.state.close()
            || self.home_over_picture() && self.external_playback_intent(Command::Stop)
    }

    /// A press does what OK does with the focus there.
    pub(crate) fn press_home(&mut self, focus: HomeFocus, tx: &mut Tx) {
        self.layout.focus_visible = false;
        self.home.state.set_focus(focus);
        self.activate_home(tx);
        self.sync(tx.clock());
    }

    fn activate_home(&mut self, tx: &mut Tx) {
        let intent = self.home.state.activate();
        match intent {
            HomeIntent::None => self.reveal_home(tx),
            HomeIntent::Open(HomeTab::Home) => {}
            HomeIntent::Open(HomeTab::Guide) => self.show_home(false, tx),
            HomeIntent::Open(HomeTab::Search) => self.open_search(tx),
            HomeIntent::Open(HomeTab::Sources) => self.open_sources(),
            HomeIntent::Watch { item, channel } => {
                self.note_home_choice(item, &channel, tx);
                self.watch_from_home(channel);
            }
            HomeIntent::AlreadyPlaying => {
                // Leaving for fullscreen would cancel a step to another Channel.
                if let Some(next) = self.playback.state.pending_zap.clone() {
                    self.tune_channel(next.channel, ChosenFrom::Home);
                } else if !self.fullscreen() && !self.portrait(self.layout.profile) {
                    self.toggle_fullscreen();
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

    fn follow_team(&self, team: &SportsTeam, follow: bool) {
        self.await_taste(self.catalog.follow_team(team.name(), follow));
    }

    /// Where the focus is on Home, and what is around it. New data can move it.
    pub(super) fn home_place(&self) -> Option<(HomeFocus, Option<HomeCell>, Vec<HomeAction>)> {
        let home = &self.home.state;
        let focus = home.focus();
        let cell = match focus {
            HomeFocus::Card(item) => home.cell(item).cloned(),
            _ => None,
        };
        let choices = home.opened().map(|event| home.choices(event));
        self.home_open()
            .then_some((focus, cell, choices.unwrap_or_default()))
    }

    pub(super) fn reveal_home(&self, tx: &mut Tx) {
        let state = &self.home.state;
        let page = !self.home_over_picture();
        match state.focus() {
            HomeFocus::Choice(index) => home::reveal_choice("home-choices", index, tx),
            HomeFocus::Card(item)
                if !page || !state.cell(item).is_some_and(|c| state.is_at_top(c)) =>
            {
                tx.scroll_into_view(home::card_key(state, item));
            }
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
