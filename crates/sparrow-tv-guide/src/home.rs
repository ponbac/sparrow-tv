//! Home: the sports events worth watching now and later, and the Channels this
//! viewer watches most. The best ones are the largest.

use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta, Timelike, Utc};
use sparrow_core::{
    CatalogGeneration, ChannelId, ChannelSummary, Interest, ProgrammeSummary, Sport, SportsEvent,
    SportsTeam, SportsWay,
};

use crate::now_focus::Direction;

const LIVE_EVENTS: usize = 20;
const LATER_EVENTS: usize = 12;
const LOOK_AHEAD: TimeDelta = TimeDelta::hours(18);
/// An event that starts within this counts in full for the first one Home shows.
const SOON: TimeDelta = TimeDelta::minutes(30);
/// What starts within this is among the later ones, however big the others are. Of the
/// matches only the best [`NEXT_MATCHES`] are.
const NEXT: TimeDelta = TimeDelta::minutes(60);
const NEXT_MATCHES: usize = LATER_EVENTS / 2;
/// A followed team goes before everything else this long before its match.
const FOLLOWED_AHEAD: TimeDelta = TimeDelta::hours(2);
/// How much more such a match counts even before that.
const FOLLOWED: f32 = 2.;
/// How much more an event of a followed sport or league counts.
const FOLLOWED_TOPIC: f32 = 1.5;
/// The appeal of an event that only one service shows.
const ONE_SERVICE: f32 = 2.;
/// The appeal of an event that one service and one ordinary Channel show.
const ONE_SERVICE_AND_CHANNEL: f32 = 3.;
/// The appeal of a match that two services show. A small league has rounds of them.
const SMALL_MATCH: f32 = 4.;
/// The most Channels to choose from for one event.
const WAYS: usize = 4;
/// Channels that the playlist made for one event work from this long before it starts.
const OPENS_AHEAD: TimeDelta = TimeDelta::minutes(10);
/// The front page has one large item and two medium ones.
const TOP: usize = 3;
/// A section with more items than this gets more columns.
const LINES: usize = 5;
/// The hour at which an evening ends.
const MORNING: TimeDelta = TimeDelta::hours(5);
/// The most that earlier viewing can add for one team or competition.
const MAX_HABIT: f32 = 8.;

/// What this viewer follows and has watched, kept on this device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taste {
    /// By [`SportsTeam::name`].
    pub teams: HashSet<String>,
    pub interests: HashMap<Topic, Interest>,
    /// Minutes watched by [`Home::habits`] key, where older ones count for less.
    pub minutes: HashMap<String, f32>,
}

/// What a viewer can follow or hide, other than a team.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Topic {
    Sport(Sport),
    /// Handball has a Champions League too.
    League(Sport, Cow<'static, str>),
}

impl Topic {
    /// Identifies it in saved preferences.
    pub fn key(&self) -> String {
        match self {
            Self::Sport(sport) => format!("sport/{}", sport.name()),
            Self::League(sport, league) => format!("league/{}/{league}", sport.name()),
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        if let Some(sport) = key.strip_prefix("sport/") {
            return Sport::from_name(sport).map(Self::Sport);
        }
        let (sport, league) = key.strip_prefix("league/")?.split_once('/')?;
        Some(Self::League(
            Sport::from_name(sport)?,
            league.to_owned().into(),
        ))
    }

    pub fn sport(&self) -> Sport {
        match self {
            Self::Sport(sport) | Self::League(sport, _) => *sport,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Sport(sport) => sport.name(),
            Self::League(_, league) => league,
        }
    }

    /// The narrow one first. The other squads of a club are in none of its leagues.
    pub(crate) fn of(event: &SportsEvent) -> impl Iterator<Item = Self> {
        let of_teams = event.sides.is_some() && !event.other_squad;
        let league = event.competition.filter(|_| of_teams);
        let league = event.sport.zip(league);
        let league = league.map(|(sport, league)| Self::League(sport, league.into()));
        league.into_iter().chain(event.sport.map(Self::Sport))
    }
}

fn team_habit(team: &SportsTeam) -> String {
    format!("team/{}", team.name())
}

fn competition_habit(competition: &str) -> String {
    format!("competition/{competition}")
}

/// What no team or competition in our tables covers: the clubs that are not in them,
/// the other squads of those that are, and "World Darts Championship".
fn other_habits(event: &SportsEvent) -> Vec<String> {
    if let Some(sides) = &event.sides {
        let others = sides
            .iter()
            .filter(|side| side.team.is_none() || event.other_squad);
        return others.map(|side| format!("side/{}", side.name)).collect();
    }
    if event.competition.is_some() {
        return Vec::new();
    }
    // Without the day and the discipline: "Alpint (D) Slalom", "Darts: Premier League, night 2".
    let ends = [": ", " ("];
    let end = ends.iter().filter_map(|end| event.title.find(end)).min();
    let series = &event.title[..end.unwrap_or(event.title.len())];
    let words = series
        .split(' ')
        .filter(|word| word.parse::<u32>().is_err());
    vec![format!("series/{}", words.collect::<Vec<_>>().join(" "))]
}

/// What makes this viewer want to see an event, as keys of [`Taste::minutes`].
fn event_habits(event: &SportsEvent) -> Vec<String> {
    let mut habits = other_habits(event);
    if !event.other_squad {
        habits.extend(teams(event).map(team_habit));
        habits.extend(event.competition.map(competition_habit));
    }
    habits
}

/// Whether one part of a day of tennis follows the other.
fn is_next_part(part: &SportsEvent, next: &SportsEvent) -> bool {
    next.competition == Some("Tennis") && next.starts_at == part.ends_at && next.title == part.title
}

fn channel_habit(channel: &ChannelId) -> String {
    format!("{CHANNEL_HABIT}{}", channel.as_str())
}

const CHANNEL_HABIT: &str = "channel/";

impl Taste {
    pub fn follows(&self, team: &SportsTeam) -> bool {
        self.teams.contains(team.name())
    }

    /// The closest choice counts: that for a league goes before that for its sport.
    fn interest(&self, event: &SportsEvent) -> Option<(Topic, Interest)> {
        Topic::of(event).find_map(|topic| {
            let interest = *self.interests.get(&topic)?;
            Some((topic, interest))
        })
    }

    fn habit(&self, key: &str) -> f32 {
        let minutes = self.minutes.get(key).copied().unwrap_or_default();
        (minutes.sqrt() / 2.).min(MAX_HABIT)
    }

    /// The Channels watched most, most first.
    pub fn channels(&self, limit: usize) -> Vec<String> {
        let mut channels: Vec<_> = self
            .minutes
            .iter()
            .filter_map(|(key, minutes)| Some((key.strip_prefix(CHANNEL_HABIT)?, *minutes)))
            .collect();
        channels.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        channels.truncate(limit);
        channels.into_iter().map(|(id, _)| id.to_owned()).collect()
    }
}

/// A Channel this viewer watches often, with what is on.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeChannel {
    pub channel: ChannelSummary,
    pub programme: Option<ProgrammeSummary>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HomeTab {
    Home,
    Guide,
    Search,
    Interests,
    Sources,
}

impl HomeTab {
    pub const ALL: [Self; 5] = [
        Self::Home,
        Self::Guide,
        Self::Search,
        Self::Interests,
        Self::Sources,
    ];
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HomeRow {
    Live,
    Later,
    Channels,
}

impl HomeRow {
    const ALL: [Self; 3] = [Self::Live, Self::Later, Self::Channels];
}

/// Indexes [`Home::events`] or [`Home::channels`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HomeItem {
    Event(usize),
    Channel(usize),
    /// What plays, when it is neither of those.
    Playing,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HomeFocus {
    /// The shortcut to Interests when every event is hidden.
    ShowInterests,
    Tab(HomeTab),
    Card(HomeItem),
    /// One of the [`Home::choices`] for [`Home::offered`].
    Choice(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeShape {
    /// The front page. With a `stage`, the largest item plays in its place there.
    Page { columns: usize, stage: bool },
    /// One line of cards over the picture.
    Over,
}

impl HomeShape {
    pub fn has_stage(self) -> bool {
        matches!(self, Self::Page { stage: true, .. })
    }
}

impl Default for HomeShape {
    fn default() -> Self {
        Self::Page {
            columns: 3,
            stage: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeSection {
    Now,
    Today,
    Tonight,
    Tomorrow,
    Channels,
}

/// A section of the front page.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeBlock {
    pub section: HomeSection,
    /// How many items are side by side.
    pub columns: usize,
    /// The width in the columns of [`Home::grid`].
    pub span: usize,
    pub items: Vec<HomeItem>,
}

/// Where an item is, counted in lines and the columns of [`Home::grid`] from the top left.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeCell {
    pub item: HomeItem,
    /// What has the same number is side by side.
    pub shelf: usize,
    pub x: Range<usize>,
    pub y: Range<usize>,
}

/// What an event offers.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeAction {
    Watch {
        channel: ChannelId,
        label: String,
        uhd: bool,
        /// The one that plays, among those for this event.
        playing: bool,
    },
    Follow {
        team: &'static SportsTeam,
        followed: bool,
    },
}

impl HomeAction {
    /// The same Channel or team, also when something about it changed.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Watch { channel: a, .. }, Self::Watch { channel: b, .. }) => a == b,
            (Self::Follow { team: a, .. }, Self::Follow { team: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// What an activation asks the host to do.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeIntent {
    None,
    Open(HomeTab),
    Watch {
        item: HomeItem,
        channel: ChannelId,
    },
    /// What was chosen plays already.
    AlreadyPlaying,
    Follow {
        team: &'static SportsTeam,
        followed: bool,
    },
}

/// The choices for an event with the focus on one of them: beside the picture for the
/// event on the stage, and otherwise in a sheet for one that has not started.
#[derive(Clone, Copy)]
struct Opened {
    event: usize,
    choice: usize,
}

#[derive(Default)]
pub struct Home {
    generation: Option<CatalogGeneration>,
    events: Vec<SportsEvent>,
    channels: Vec<HomeChannel>,
    taste: Taste,
    hidden: HashSet<String>,
    now: DateTime<Utc>,
    shape: HomeShape,
    live: Vec<usize>,
    later: Vec<usize>,
    /// How many events the viewer has hidden from Home.
    hidden_events: BTreeMap<Sport, usize>,
    /// The large items of the front page, the largest first.
    top: Vec<HomeItem>,
    shelves: Vec<Vec<HomeBlock>>,
    cells: Vec<HomeCell>,
    grid: usize,
    /// The Channel that plays, in the quality that plays and then in the others.
    playing: Vec<ChannelId>,
    playing_event: Option<usize>,
    /// The event that the viewer played last.
    chosen: Option<usize>,
    tab: Option<HomeTab>,
    /// Has the focus, unless a tab or a choice has it.
    card: Option<HomeItem>,
    opened: Option<Opened>,
    /// The viewer has moved, so new data must not move the focus or the large items.
    touched: bool,
    /// The viewer chose something to play and has not moved since.
    follows_playing: bool,
}

impl Home {
    /// The catalog that the events come from.
    pub fn generation(&self) -> Option<CatalogGeneration> {
        self.generation
    }

    /// There is something to show, or the viewer has hidden all of it and can change
    /// that here. Without it, the Guide is the start screen.
    pub fn is_available(&self) -> bool {
        !self.hidden_events.is_empty() || !self.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        HomeRow::ALL.iter().all(|&row| self.len(row) == 0)
    }

    /// With a picture on stage, the lists can be empty but the focus stays on the picture.
    pub fn shows_interests_button(&self) -> bool {
        !self.hidden_events.is_empty() && self.cells.is_empty()
    }

    pub fn hidden_events(&self) -> usize {
        self.hidden_events.values().sum()
    }

    pub fn hidden_sports(&self) -> impl Iterator<Item = (Sport, usize)> + '_ {
        // The empty state has room for only the first three sports.
        let mut sports: Vec<_> = self
            .hidden_events
            .iter()
            .map(|(&sport, &count)| (sport, count))
            .collect();
        sports.sort_by_key(|(sport, count)| (Reverse(*count), sport.name()));
        sports.into_iter()
    }

    pub fn events(&self) -> &[SportsEvent] {
        &self.events
    }

    pub fn channels(&self) -> &[HomeChannel] {
        &self.channels
    }

    pub fn taste(&self) -> &Taste {
        &self.taste
    }

    pub fn shape(&self) -> HomeShape {
        self.shape
    }

    /// The item that is described: the largest one, or over the picture the one with
    /// the focus.
    pub fn selected(&self) -> Option<HomeItem> {
        match self.shape {
            HomeShape::Page { .. } => self.top.first().copied(),
            HomeShape::Over => self.card,
        }
    }

    pub fn focus(&self) -> HomeFocus {
        match (self.opened, self.tab, self.card) {
            (Some(opened), ..) => HomeFocus::Choice(opened.choice),
            (_, None, Some(card)) => HomeFocus::Card(card),
            (_, None, None) if self.shows_interests_button() => HomeFocus::ShowInterests,
            (_, tab, _) => HomeFocus::Tab(tab.unwrap_or(HomeTab::Home)),
        }
    }

    /// The sections below the large items, in the lines of [`Home::cells`].
    pub fn shelves(&self) -> &[Vec<HomeBlock>] {
        &self.shelves
    }

    /// Every item in view once, where the arrow keys find it. The sections are drawn
    /// from [`Home::shelves`], in the same grid.
    pub fn cells(&self) -> &[HomeCell] {
        &self.cells
    }

    /// The columns that the large items and the sections of the front page are placed in.
    pub fn grid(&self) -> usize {
        self.grid
    }

    /// Whether an item is at the top of the page, or beside what is.
    pub fn is_at_top(&self, cell: &HomeCell) -> bool {
        let first = self.cells.first();
        cell.shelf == 0 && first.is_some_and(|first| cell.y.start < first.y.end)
    }

    pub fn cell(&self, item: HomeItem) -> Option<&HomeCell> {
        self.cells.iter().find(|cell| cell.item == item)
    }

    /// The event with its choices open in a sheet.
    pub fn opened(&self) -> Option<usize> {
        let event = self.opened?.event;
        (self.staged_event() != Some(event)).then_some(event)
    }

    /// The event that has the choices that can have the focus.
    pub fn offered(&self) -> Option<usize> {
        self.opened().or(self.staged_event())
    }

    /// What plays inside the front page. It is always the largest item.
    pub fn staged(&self) -> Option<HomeItem> {
        self.shape.has_stage().then(|| self.playing_item())?
    }

    fn staged_event(&self) -> Option<usize> {
        self.staged().and(self.playing_event)
    }

    /// Whether the focus had to move to what plays inside the front page.
    pub fn return_to_stage(&mut self) -> bool {
        let staged = self.staged().map(HomeFocus::Card);
        let away = staged.filter(|&staged| staged != self.focus());
        if let Some(staged) = away {
            self.set_focus(staged);
        }
        away.is_some()
    }

    /// The focus goes to what is about to play, unless the viewer moves first.
    pub fn follow_playing(&mut self) {
        self.follows_playing = true;
    }

    /// Which of the [`Self::choices`] for an event is the Channel that plays.
    pub fn playing_choice(&self, event: usize) -> Option<usize> {
        let playing = |choice: &_| matches!(choice, HomeAction::Watch { playing: true, .. });
        self.choices(event).iter().position(playing)
    }

    /// Whether there was something to close.
    pub fn close(&mut self) -> bool {
        self.opened.take().is_some()
    }

    pub fn len(&self, row: HomeRow) -> usize {
        match row {
            HomeRow::Live => self.live.len(),
            HomeRow::Later => self.later.len(),
            HomeRow::Channels => self.channels.len(),
        }
    }

    pub fn item(&self, row: HomeRow, index: usize) -> Option<HomeItem> {
        match row {
            HomeRow::Live => self.live.get(index).copied().map(HomeItem::Event),
            HomeRow::Later => self.later.get(index).copied().map(HomeItem::Event),
            HomeRow::Channels => (index < self.channels.len()).then_some(HomeItem::Channel(index)),
        }
    }

    pub fn is_live(&self, event: &SportsEvent) -> bool {
        event.is_live(self.now)
    }

    pub fn follows(&self, event: &SportsEvent) -> bool {
        own_teams(event).any(|team| self.taste.follows(team))
    }

    /// The event that a Channel shows at this moment.
    fn event_on(&self, channel: &ChannelId) -> Option<&SportsEvent> {
        self.events
            .iter()
            .filter(|event| self.is_live(event))
            .find(|event| event.ways.iter().any(|way| way.channel.id() == channel))
    }

    /// What a viewer of this Channel is watching now, as keys of [`Taste::minutes`].
    pub fn habits(&self, channel: &ChannelId) -> Vec<String> {
        let mut habits = self.event_on(channel).map_or_else(Vec::new, event_habits);
        let mut ways = self.events.iter().flat_map(|event| &event.ways);
        if !ways.any(|way| way.dedicated && way.channel.id() == channel) {
            habits.push(channel_habit(channel));
        }
        habits
    }

    /// The event that plays. An ordinary Channel shows it only while it is live.
    pub fn playing_event(&self) -> Option<usize> {
        self.playing_event
    }

    /// The item that stands for what plays.
    pub fn playing_item(&self) -> Option<HomeItem> {
        if self.playing.is_empty() {
            return None;
        }
        let event = self.playing_event.map(HomeItem::Event);
        let channel = || {
            let mut channels = self.channels.iter();
            let index = channels.position(|c| self.playing.contains(c.channel.id()))?;
            Some(HomeItem::Channel(index))
        };
        event.or_else(channel).or(Some(HomeItem::Playing))
    }

    /// The way that plays the event.
    pub fn playing_way(&self) -> Option<&SportsWay> {
        self.way_that_plays(&self.events[self.playing_event?])
    }

    /// Several qualities of the Channel can be listed. The one that plays goes first.
    fn way_that_plays<'a>(&self, event: &'a SportsEvent) -> Option<&'a SportsWay> {
        let listed = |id: &ChannelId| event.ways.iter().find(|way| way.channel.id() == id);
        self.playing.iter().find_map(listed)
    }

    fn is_playing(&self, channel: &ChannelId) -> bool {
        self.playing.contains(channel)
    }

    fn resolve_playing(&self) -> Option<usize> {
        let shows = |index: usize, dedicated: bool| {
            let event = &self.events[index];
            // The next part of a day of tennis took its place.
            if event.ends_at <= self.now && self.events.iter().any(|next| is_next_part(event, next))
            {
                return false;
            }
            let mut ways = event.ways.iter();
            ways.any(|way| {
                let on = way.dedicated || !dedicated && self.is_live(event);
                on && self.is_playing(way.channel.id())
            })
        };
        let find = |dedicated| (0..self.events.len()).find(|&index| shows(index, dedicated));
        let chosen = self.chosen.filter(|&index| shows(index, false));
        chosen.or_else(|| find(true)).or_else(|| find(false))
    }

    /// Changes what Home knows. What the viewer was on stays where it was: items and
    /// choices are found again by what they are, not by their number.
    fn change(&mut self, apply: impl FnOnce(&mut Self)) {
        #[derive(PartialEq)]
        enum Identity {
            Event(DateTime<Utc>, String),
            Channel(ChannelId),
            Playing,
        }
        let identity = |home: &Self, item| match item {
            HomeItem::Event(index) => {
                let event = &home.events[index];
                Identity::Event(event.starts_at, event.title.clone())
            }
            HomeItem::Channel(index) => {
                Identity::Channel(home.channels[index].channel.id().clone())
            }
            HomeItem::Playing => Identity::Playing,
        };
        let event = |index: Option<usize>| index.map(HomeItem::Event);
        let top = self.top.iter().map(|&item| identity(self, item));
        let top: Vec<_> = top.collect();
        let opened = self.opened.map(|opened| opened.event);
        let beside_picture = opened.is_some() && opened == self.staged_event();
        let staged = self.staged().is_some();
        // The picture, or the choices beside it.
        let on_picture = staged && self.tab.is_none() && self.card == self.staged();
        let others = [self.card, event(opened), event(self.chosen)];
        let others = others.map(|item| item.map(|item| identity(self, item)));
        let choice = self.opened.and_then(|opened| {
            let choices = self.choices(opened.event);
            choices.into_iter().nth(opened.choice)
        });

        apply(self);

        let find = |home: &Self, wanted: &Identity| {
            let events = (0..home.events.len()).map(HomeItem::Event);
            let channels = (0..home.channels.len()).map(HomeItem::Channel);
            let mut items = events.chain(channels).chain([HomeItem::Playing]);
            items.find(|&item| identity(home, item) == *wanted)
        };
        // What plays keeps its place also when its event is gone.
        let top = top.iter().enumerate().filter_map(|(index, item)| {
            let vacant = (staged && index == 0).then_some(HomeItem::Playing);
            find(self, item).or(vacant)
        });
        self.top = top.collect();
        let [card, opened, chosen] = others.map(|item| find(self, &item?));
        let index = |item| match item {
            Some(HomeItem::Event(index)) => Some(index),
            _ => None,
        };
        self.card = card;
        self.chosen = index(chosen);
        self.opened = index(opened).map(|event| Opened { event, choice: 0 });
        self.arrange();
        if on_picture && self.staged().is_some() {
            self.card = self.staged();
        }
        // The choices beside the picture leave with it. They do not become a sheet.
        self.opened = self.opened.filter(|opened| {
            if beside_picture {
                self.staged_event() == Some(opened.event)
            } else {
                self.now < self.events[opened.event].ends_at
            }
        });
        if let (Some(Opened { event, .. }), Some(choice)) = (self.opened, choice) {
            let choices = self.choices(event);
            let same = choices.iter().position(|other| other.is_same(&choice));
            self.opened = Some(Opened {
                event,
                choice: same.unwrap_or_default(),
            });
        }
    }

    pub fn set_events(&mut self, generation: CatalogGeneration, events: Vec<SportsEvent>) {
        self.change(|home| {
            home.generation = Some(generation);
            home.events = events;
        });
    }

    pub fn set_channels(&mut self, channels: Vec<HomeChannel>) {
        self.change(|home| home.channels = channels);
    }

    pub fn set_taste(&mut self, taste: Taste) {
        self.change(|home| home.taste = taste);
    }

    /// Sets what the viewer has just chosen. The front page is not in view then, so its
    /// large items can change with it.
    pub fn prefer(&mut self, taste: Taste) {
        self.set_taste(taste);
        self.top.clear();
        self.arrange();
    }

    pub fn set_hidden_groups(&mut self, hidden: &HashSet<String>) {
        if self.hidden != *hidden {
            self.change(|home| home.hidden.clone_from(hidden));
        }
    }

    pub fn set_clock(&mut self, now: DateTime<Utc>) {
        self.change(|home| home.now = now);
    }

    /// The Channel that plays, in the quality that plays and then in the others.
    pub fn set_playing(&mut self, channels: Vec<ChannelId>) {
        if self.playing != channels {
            self.change(|home| home.playing = channels);
            let playing = self.playing_item();
            if self.follows_playing && playing.is_some_and(|item| self.cell(item).is_some()) {
                self.tab = None;
                self.card = playing;
            }
        }
    }

    pub fn set_shape(&mut self, shape: HomeShape) {
        if self.shape == shape {
            return;
        }
        if (self.shape == HomeShape::Over) == (shape == HomeShape::Over) {
            self.change(|home| home.shape = shape);
        } else {
            self.shape = shape;
            self.reset();
        }
    }

    /// Goes back to the best event, or to what plays, as when Home opens.
    pub fn reset(&mut self) {
        self.touched = false;
        self.follows_playing = false;
        self.opened = None;
        self.arrange();
    }

    /// Without whether the viewer follows a team.
    fn score(&self, event: &SportsEvent) -> f32 {
        let habits = event_habits(event);
        let habit: f32 = habits.iter().map(|key| self.taste.habit(key)).sum();
        // Studio shows and highlights are listed as widely as the matches, but no
        // ordinary Channel carries them.
        let carried = event.ways.iter().any(|way| !way.dedicated);
        let known = event.sides.is_some() || event.competition.is_some();
        let weight = if known || carried { 1. } else { 0.5 };
        event.appeal as f32 * weight + habit
    }

    /// What is on or starts before long, whether or not the viewer wants to see it.
    fn offered_events(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.events.len()).filter(|&index| {
            let event = &self.events[index];
            let ahead = event.starts_at - self.now;
            let later = TimeDelta::zero() < ahead && ahead <= LOOK_AHEAD;
            self.is_live(event) || later && !self.goes_on(event)
        })
    }

    /// A day of tennis has a part for each Channel that shows it best. They are one
    /// event to the viewer, so the next part waits until the one before it ends.
    fn goes_on(&self, event: &SportsEvent) -> bool {
        self.events.iter().any(|other| is_next_part(other, event))
    }

    /// From the start of the first part of an event to the end of the last one.
    pub fn whole(&self, event: &SportsEvent) -> Range<DateTime<Utc>> {
        let (mut first, mut last) = (event, event);
        while let Some(part) = self.events.iter().find(|part| is_next_part(part, first)) {
            first = part;
        }
        while let Some(part) = self.events.iter().find(|part| is_next_part(last, part)) {
            last = part;
        }
        first.starts_at..last.ends_at
    }

    /// What is on and what starts before the morning, with what the viewer has hidden.
    /// It can be further ahead than Home shows.
    pub(crate) fn today(&self) -> impl Iterator<Item = &SportsEvent> {
        self.events.iter().filter(|event| {
            let start = HomeSection::by(event.starts_at, self.now);
            let later = event.starts_at > self.now && start != HomeSection::Tomorrow;
            self.is_live(event) || later && !self.goes_on(event)
        })
    }

    fn arrange(&mut self) {
        let plain: Vec<_> = self.events.iter().map(|event| self.score(event)).collect();
        let interests: Vec<_> = self
            .events
            .iter()
            .map(|event| self.taste.interest(event))
            .collect();
        let scores: Vec<_> = plain
            .iter()
            .zip(&interests)
            .map(|(score, interest)| match interest {
                Some((_, Interest::Follow)) => score * FOLLOWED_TOPIC,
                _ => *score,
            })
            .collect();
        let followed: Vec<_> = self
            .events
            .iter()
            .map(|event| self.follows(event))
            .collect();
        let best = |mut indexes: Vec<usize>, limit| {
            indexes.sort_by(|&a, &b| {
                let by_score = scores[b].total_cmp(&scores[a]);
                followed[b].cmp(&followed[a]).then(by_score)
            });
            indexes.truncate(limit);
            indexes
        };
        let live = |&index: &usize| self.is_live(&self.events[index]);
        let ahead = |index: usize| self.events[index].starts_at - self.now;
        let known = |index: usize| {
            let event = &self.events[index];
            // Junior tournaments invite countries, and a football club can have a
            // handball team.
            let club = |team: &SportsTeam| !team.is_country() && !team.is_in_small_league();
            let teams: Vec<_> = own_teams(event).collect();
            match teams[..] {
                [a, b] => club(a) || club(b) || a.is_country() && b.is_country(),
                [team] => club(team) && event.sport.is_some(),
                _ => false,
            }
        };
        // Some services stream whole rounds of small leagues. The Guide has them all.
        let minor = |&index: &usize| {
            let event = &self.events[index];
            let most = match (&interests[index], &event.sides) {
                // A followed sport has small leagues too.
                (Some((Topic::Sport(_), Interest::Follow)), Some(_)) => ONE_SERVICE,
                (Some((_, Interest::Follow)), _) => return false,
                (_, Some(_)) => SMALL_MATCH,
                (_, None) if event.sport.is_none() => ONE_SERVICE_AND_CHANNEL,
                (_, None) => ONE_SERVICE,
            };
            plain[index].max(event.appeal as f32) <= most && !known(index) && !followed[index]
        };
        let mut all: Vec<_> = self.offered_events().collect();
        let mut hidden_events = BTreeMap::new();
        all.retain(|&index| {
            if let Some((topic, Interest::Hide)) = &interests[index]
                && !followed[index]
            {
                *hidden_events.entry(topic.sport()).or_default() += 1;
                return false;
            }
            true
        });
        if !all.iter().all(minor) {
            all.retain(|index| !minor(index));
        }
        let (live, later) = all.into_iter().partition(live);
        self.hidden_events = hidden_events;
        self.live = best(live, LIVE_EVENTS);
        let next = later.iter().copied();
        let next = next.filter(|&index| ahead(index) <= NEXT);
        let (matches, mut next): (Vec<_>, Vec<_>) =
            next.partition(|&index| self.events[index].sides.is_some());
        let mut matches = best(matches, usize::MAX);
        matches.sort_by_key(|&index| !known(index));
        next.extend(matches.into_iter().take(NEXT_MATCHES));
        let sure = |index: &usize| followed[*index] || next.contains(index);
        let (sure, rest) = later.into_iter().partition(sure);
        self.later = best(sure, LATER_EVENTS);
        let room = LATER_EVENTS - self.later.len();
        self.later.extend(best(rest, room));
        self.later
            .sort_by_key(|&index| self.events[index].starts_at);

        // A followed team wins, then what is on now, unless a clearly better match
        // is coming up. The longer the wait, the better it must be.
        let later = self.later.iter().map(|&index| {
            let wait = ahead(index);
            let hours = wait.num_minutes() as f32 / 60.;
            let mut score = scores[index];
            if wait > SOON {
                score *= 0.5 / (1. + hours / 6.);
            }
            if followed[index] {
                score *= FOLLOWED;
            }
            (index, score)
        });
        let live = self.live.iter().map(|&index| {
            let event = &self.events[index];
            let whole = self.whole(event);
            let (gone, whole) = (self.now - whole.start, whole.end - whole.start);
            let ending = gone.num_seconds() * 4 > whole.num_seconds() * 3;
            (index, scores[index] * if ending { 0.5 } else { 1.25 })
        });
        let mut first: Vec<_> = live.chain(later).collect();
        first.sort_by_key(|&(index, score)| {
            let first = followed[index] && ahead(index) <= FOLLOWED_AHEAD;
            Reverse((first, (score * 100.) as i64, Reverse(index)))
        });
        let first = first.into_iter().map(|(index, _)| HomeItem::Event(index));
        let first: Vec<_> = first
            .chain((0..self.channels.len()).map(HomeItem::Channel))
            .collect();
        self.playing_event = self.resolve_playing();
        let staged = self.staged();
        if !self.touched {
            self.top.clear();
        }
        // What plays trades places with the largest item, which goes back to its list
        // if that is where the other one was.
        if let Some(staged) = staged {
            match self.top.iter().position(|&item| item == staged) {
                Some(index) => self.top.swap(0, index),
                None if self.top.is_empty() => self.top.push(staged),
                None => self.top[0] = staged,
            }
        }
        let stays = |item: &HomeItem| first.contains(item) || staged == Some(*item);
        let kept: Vec<_> = self.top.drain(..).filter(stays).collect();
        // The afternoon and the evening of a tournament are one event to the viewer.
        let same = |a: HomeItem, b: HomeItem| match (a, b) {
            (HomeItem::Event(a), HomeItem::Event(b)) => {
                self.events[a].title == self.events[b].title
            }
            _ => a == b,
        };
        for item in kept.into_iter().chain(first) {
            if self.top.len() < TOP && !self.top.iter().any(|&other| same(other, item)) {
                self.top.push(item);
            }
        }

        match self.shape {
            HomeShape::Page { columns, .. } => self.place(columns),
            HomeShape::Over => self.line_up(),
        }
        let shown = self.card.is_some_and(|card| self.cell(card).is_some());
        if !self.touched {
            self.tab = None;
        }
        if !self.touched || !shown {
            self.card = self.start();
        }
    }

    /// Where the focus starts.
    fn start(&self) -> Option<HomeItem> {
        match self.shape {
            HomeShape::Page { .. } => self.top.first().copied(),
            HomeShape::Over => self.playing_item(),
        }
    }

    /// Lays out the front page.
    fn place(&mut self, columns: usize) {
        // On a phone the two medium items share the only column.
        let unit = if columns == 1 { 2 } else { 1 };
        let all = columns * unit;
        self.grid = all;
        let cells: &[_] = match (self.top.len(), columns) {
            (0, _) => &[],
            (1, 1) => &[(0..all, 0..3)],
            (2, 1) => &[(0..all, 0..3), (0..all, 3..5)],
            (_, 1) => &[(0..all, 0..3), (0..1, 3..5), (1..all, 3..5)],
            (1, 2) => &[(0..all, 0..1)],
            (1, _) => &[(0..all, 0..2)],
            (2, 3..) => &[(0..all - 1, 0..2), (all - 1..all, 0..2)],
            (2, _) => &[(0..all, 0..1), (0..all, 1..2)],
            (_, 3..) => &[
                (0..all - 1, 0..2),
                (all - 1..all, 0..1),
                (all - 1..all, 1..2),
            ],
            _ => &[(0..all, 0..1), (0..1, 1..2), (1..all, 1..2)],
        };
        let top = self.top.iter().zip(cells);
        self.cells = top
            .map(|(&item, (x, y))| HomeCell {
                item,
                shelf: 0,
                x: x.clone(),
                y: y.clone(),
            })
            .collect();

        let mut sections: Vec<(HomeSection, Vec<HomeItem>)> = Vec::new();
        for item in self.items().filter(|item| !self.top.contains(item)) {
            let section = self.section(item);
            match sections.last_mut() {
                Some((last, items)) if *last == section => items.push(item),
                _ => sections.push((section, vec![item])),
            }
        }
        self.shelves = shelves(sections, columns, unit);
        let mut line = self.cells.iter().map(|cell| cell.y.end).max().unwrap_or(0);
        for (shelf, blocks) in self.shelves.iter().enumerate() {
            let mut left = 0;
            for block in blocks {
                let edge = |column| left + column * block.span / block.columns;
                for (index, &item) in block.items.iter().enumerate() {
                    let column = index % block.columns;
                    let y = line + index / block.columns;
                    self.cells.push(HomeCell {
                        item,
                        shelf: shelf + 1,
                        x: edge(column)..edge(column + 1),
                        y: y..y + 1,
                    });
                }
                left += block.span;
            }
            line += blocks.iter().map(HomeBlock::lines).max().unwrap_or(0);
        }
    }

    /// Lays out the cards over the picture. What plays is always among them.
    fn line_up(&mut self) {
        let other = self
            .playing_item()
            .filter(|&item| self.find(item).is_none());
        let items = other.into_iter().chain(self.items());
        let cells = items.enumerate().map(|(index, item)| HomeCell {
            item,
            shelf: 0,
            x: index..index + 1,
            y: 0..1,
        });
        self.cells = cells.collect();
        self.shelves.clear();
    }

    fn items(&self) -> impl Iterator<Item = HomeItem> + '_ {
        let events = self.live.iter().chain(&self.later).copied();
        let channels = (0..self.channels.len()).map(HomeItem::Channel);
        events.map(HomeItem::Event).chain(channels)
    }

    /// Where an item belongs by its own local time.
    pub fn section(&self, item: HomeItem) -> HomeSection {
        match item {
            HomeItem::Event(index) if self.is_live(&self.events[index]) => HomeSection::Now,
            HomeItem::Event(index) => HomeSection::by(self.events[index].starts_at, self.now),
            HomeItem::Channel(_) | HomeItem::Playing => HomeSection::Channels,
        }
    }

    /// The place of an item among all of its kind, wherever it is drawn.
    pub fn find(&self, item: HomeItem) -> Option<(HomeRow, usize)> {
        HomeRow::ALL.into_iter().find_map(|row| {
            let index = (0..self.len(row)).find(|&index| self.item(row, index) == Some(item))?;
            Some((row, index))
        })
    }

    /// Whether the Channels that were made for an event work by now.
    fn is_open(&self, event: &SportsEvent) -> bool {
        event.starts_at - self.now <= OPENS_AHEAD
    }

    /// When more Channels for an event will work than do now.
    pub fn opens(&self, event: &SportsEvent) -> Option<DateTime<Utc>> {
        let waits = !self.is_open(event) && event.ways.iter().any(|way| way.dedicated);
        waits.then(|| event.starts_at - OPENS_AHEAD)
    }

    /// The best Channels for an event that work now, those in the viewer's own groups
    /// first, and the one that plays.
    fn ways<'a>(&self, event: &'a SportsEvent) -> Vec<&'a SportsWay> {
        let open = self.is_open(event);
        let mut all: Vec<_> = event.ways.iter().collect();
        all.retain(|way| open || !way.dedicated);
        all.sort_by_key(|way| self.hidden.contains(way.channel.group()));
        let mut ways: Vec<_> = all.iter().copied().take(WAYS).collect();
        // An ordinary Channel is the one that still works when the others do not.
        if ways.iter().all(|way| way.dedicated)
            && let Some(ordinary) = all.into_iter().find(|way| !way.dedicated)
        {
            ways[WAYS - 1] = ordinary;
        }
        let playing = self.way_that_plays(event);
        let missing = |way: &&SportsWay| ways.iter().all(|w| w.channel.id() != way.channel.id());
        ways.extend(playing.filter(missing));
        ways
    }

    /// The Channels for an event, the best one first, and the teams to follow.
    pub fn choices(&self, event: usize) -> Vec<HomeAction> {
        let event = &self.events[event];
        let playing = self.way_that_plays(event).map(|way| way.channel.id());
        let ways = self.ways(event).into_iter().map(|way| HomeAction::Watch {
            channel: way.channel.id().clone(),
            label: way.label.clone(),
            uhd: way.uhd,
            playing: playing == Some(way.channel.id()),
        });
        let follows = teams(event).map(|team| HomeAction::Follow {
            team,
            followed: self.taste.follows(team),
        });
        ways.chain(follows).collect()
    }

    /// Whether the key moved the focus.
    pub fn move_focus(&mut self, direction: Direction) -> bool {
        let next = self.neighbour(direction);
        if let Some(next) = next {
            self.set_focus(next);
        }
        next.is_some()
    }

    fn neighbour(&self, direction: Direction) -> Option<HomeFocus> {
        use Direction::{Down, Left, Right, Up};
        let step = |index: usize, count: usize| match direction {
            Left | Up => index.checked_sub(1),
            _ => Some(index + 1).filter(|&next| next < count),
        };
        match self.focus() {
            HomeFocus::ShowInterests => (direction == Up).then_some(HomeFocus::Tab(HomeTab::Home)),
            HomeFocus::Choice(index) => {
                let count = self.choices(self.offered()?).len();
                let next = step(index, count).map(HomeFocus::Choice);
                match (self.opened(), direction) {
                    (Some(_), Left | Right) => next,
                    (Some(_), Up | Down) | (None, Left) => None,
                    // Beside the picture they are below each other.
                    (None, Up | Down) => next.or_else(|| self.beyond(self.staged()?, direction)),
                    (None, Right) => self.staged().map(HomeFocus::Card),
                }
            }
            HomeFocus::Tab(tab) => match direction {
                Up => None,
                Down if self.shows_interests_button() => Some(HomeFocus::ShowInterests),
                Down => self.selected().map(HomeFocus::Card),
                Left | Right => {
                    let index = HomeTab::ALL.iter().position(|&other| other == tab)?;
                    Some(HomeFocus::Tab(
                        HomeTab::ALL[step(index, HomeTab::ALL.len())?],
                    ))
                }
            },
            HomeFocus::Card(item) => {
                if direction == Left
                    && self.staged() == Some(item)
                    && let Some(event) = self.staged_event()
                {
                    let choice = self.playing_choice(event).unwrap_or_default();
                    return Some(HomeFocus::Choice(choice));
                }
                self.beyond(item, direction)
            }
        }
    }

    /// The closest item in a direction, or the tabs above them all.
    fn beyond(&self, item: HomeItem, direction: Direction) -> Option<HomeFocus> {
        use Direction::{Down, Left, Right, Up};
        let from = self.cell(item)?;
        let next = self.cells.iter().filter_map(|to| {
            let distance = match direction {
                Up => from.y.start.checked_sub(to.y.end),
                Down => to.y.start.checked_sub(from.y.end),
                Left => from.x.start.checked_sub(to.x.end),
                Right => to.x.start.checked_sub(from.x.end),
            }?;
            let same_shelf = from.shelf == to.shelf;
            let aside = match direction {
                Left | Right if !same_shelf => return None,
                Left | Right => from.y.start.abs_diff(to.y.start),
                Up | Down => from.x.start.abs_diff(to.x.start),
            };
            let in_line = from.x.start < to.x.end && to.x.start < from.x.end;
            // The end of a short column is above the next shelf, not beside a
            // longer column.
            let strays = matches!(direction, Up | Down) && !in_line;
            (!strays || !same_shelf).then_some(((strays, distance, aside), to.item))
        });
        let next = next.min_by_key(|(key, _)| *key);
        let next = next.map(|(_, item)| HomeFocus::Card(item));
        next.or((direction == Up).then_some(HomeFocus::Tab(HomeTab::Home)))
    }

    pub fn set_focus(&mut self, focus: HomeFocus) {
        match focus {
            HomeFocus::ShowInterests if !self.shows_interests_button() => return,
            HomeFocus::ShowInterests => {
                self.tab = None;
                self.opened = None;
            }
            HomeFocus::Tab(tab) => {
                self.opened = None;
                self.tab = Some(tab);
            }
            HomeFocus::Card(item) if self.cell(item).is_some() => {
                self.opened = None;
                self.tab = None;
                self.card = Some(item);
            }
            HomeFocus::Card(_) => return,
            HomeFocus::Choice(choice) => {
                let Some(event) = self.offered() else {
                    return;
                };
                if self.opened().is_none() {
                    // Back goes from there to the picture.
                    self.tab = None;
                    self.card = self.staged();
                }
                self.opened = Some(Opened { event, choice });
            }
        }
        self.touched = true;
        self.follows_playing = false;
    }

    /// What is on plays. An event that has not started shows what it offers.
    pub fn activate(&mut self) -> HomeIntent {
        match self.focus() {
            HomeFocus::ShowInterests => HomeIntent::Open(HomeTab::Interests),
            HomeFocus::Tab(tab) => HomeIntent::Open(tab),
            HomeFocus::Choice(choice) => {
                let Some(event) = self.offered() else {
                    return HomeIntent::None;
                };
                let sheet = self.opened().is_some();
                let intent = self.take(event, choice);
                let plays = matches!(
                    intent,
                    HomeIntent::Watch { .. } | HomeIntent::AlreadyPlaying
                );
                // Beside the picture the viewer may want to try the next one too.
                if sheet && plays {
                    self.close();
                }
                intent
            }
            HomeFocus::Card(item) if self.playing_item() == Some(item) => {
                HomeIntent::AlreadyPlaying
            }
            HomeFocus::Card(HomeItem::Playing) => HomeIntent::None,
            HomeFocus::Card(item @ HomeItem::Channel(index)) => HomeIntent::Watch {
                item,
                channel: self.channels[index].channel.id().clone(),
            },
            HomeFocus::Card(HomeItem::Event(event)) => {
                if self.is_live(&self.events[event]) {
                    return self.take(event, 0);
                }
                self.touched = true;
                self.opened = Some(Opened { event, choice: 0 });
                HomeIntent::None
            }
        }
    }

    /// One of the choices for the event that plays.
    pub fn choose(&mut self, choice: usize) -> HomeIntent {
        match self.playing_event {
            Some(event) => self.take(event, choice),
            None => HomeIntent::None,
        }
    }

    fn take(&mut self, event: usize, choice: usize) -> HomeIntent {
        match self.choices(event).into_iter().nth(choice) {
            Some(HomeAction::Watch {
                channel, playing, ..
            }) => {
                self.chosen = Some(event);
                if playing {
                    self.arrange();
                    return HomeIntent::AlreadyPlaying;
                }
                HomeIntent::Watch {
                    item: HomeItem::Event(event),
                    channel,
                }
            }
            Some(HomeAction::Follow { team, followed }) => HomeIntent::Follow { team, followed },
            None => HomeIntent::None,
        }
    }
}

impl HomeSection {
    fn by(start: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let local = |at: DateTime<Utc>| at.with_timezone(&Local).naive_local();
        Self::at(local(start), local(now))
    }

    /// Both in local time, each with the offset of its own day.
    fn at(start: NaiveDateTime, now: NaiveDateTime) -> Self {
        // An evening goes on past midnight.
        let [start, now] = [start, now].map(|time| time - MORNING);
        if start.date() != now.date() {
            Self::Tomorrow
        } else if start.hour() >= 12 {
            Self::Tonight
        } else {
            Self::Today
        }
    }
}

impl HomeBlock {
    pub fn lines(&self) -> usize {
        self.items.len().div_ceil(self.columns)
    }
}

/// Puts the sections side by side, as many as fit, and fills the space that is left.
fn shelves(
    sections: Vec<(HomeSection, Vec<HomeItem>)>,
    columns: usize,
    unit: usize,
) -> Vec<Vec<HomeBlock>> {
    let mut shelves: Vec<Vec<HomeBlock>> = Vec::new();
    let used = |shelf: &[HomeBlock]| shelf.iter().map(|block| block.columns).sum::<usize>();
    for (section, items) in sections {
        let block = HomeBlock {
            section,
            columns: items.len().div_ceil(LINES).min(columns),
            span: 0,
            items,
        };
        match shelves.last_mut() {
            // A short section beside a long one leaves a hole when its last row scrolls away.
            Some(shelf)
                if used(shelf) + block.columns <= columns
                    && shelf
                        .iter()
                        .all(|other| other.lines().abs_diff(block.lines()) <= 1) =>
            {
                shelf.push(block)
            }
            _ => shelves.push(vec![block]),
        }
    }
    for shelf in &mut shelves {
        for _ in used(shelf)..columns {
            let longest = shelf.iter_mut().max_by_key(|block| block.lines());
            if let Some(block) = longest.filter(|block| block.lines() > 1) {
                block.columns += 1;
            }
        }
        // A section on its own fills the row, including when it has just one event.
        let alone = shelf.len() == 1;
        for block in shelf {
            block.span = if alone { columns } else { block.columns } * unit;
        }
    }
    shelves
}

/// The teams that play, unless other squads of these clubs do.
pub(crate) fn own_teams(event: &SportsEvent) -> impl Iterator<Item = &'static SportsTeam> + '_ {
    teams(event).filter(|_| !event.other_squad)
}

fn teams(event: &SportsEvent) -> impl Iterator<Item = &'static SportsTeam> + '_ {
    event.sides.iter().flatten().filter_map(|side| side.team)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_evening_goes_on_until_five_in_the_morning() {
        let at = |time: &str| NaiveDateTime::parse_from_str(time, "%d %H:%M %Y-%m").unwrap();
        let section = |start: &str, now: &str| {
            let [start, now] = [start, now].map(|time| at(&format!("{time} 2026-12")));
            HomeSection::at(start, now)
        };
        for (start, now, expected) in [
            ("19 16:59", "19 10:00", HomeSection::Today),
            ("19 17:00", "19 10:00", HomeSection::Tonight),
            ("20 00:00", "19 21:00", HomeSection::Tonight),
            ("20 04:59", "19 21:00", HomeSection::Tonight),
            ("20 05:00", "19 21:00", HomeSection::Tomorrow),
            ("20 03:00", "20 01:00", HomeSection::Tonight),
        ] {
            assert_eq!(section(start, now), expected, "{start} seen at {now}");
        }
    }
}
