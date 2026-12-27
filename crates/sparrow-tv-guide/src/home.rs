//! Home: the sports events worth watching now and later, and the Channels this
//! viewer watches most. One of them is selected and shown large above the rows.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use chrono::{DateTime, TimeDelta, Utc};
use sparrow_core::{
    CatalogGeneration, ChannelId, ChannelSummary, ProgrammeSummary, SportsEvent, SportsTeam,
    SportsWay,
};

use crate::now_focus::Direction;

const LIVE_EVENTS: usize = 20;
const LATER_EVENTS: usize = 12;
const LOOK_AHEAD: TimeDelta = TimeDelta::hours(18);
/// An event that starts within this counts in full for the first one Home shows.
const SOON: TimeDelta = TimeDelta::minutes(30);
/// One that starts within this is among the later ones, however small it is.
const NEXT: TimeDelta = TimeDelta::minutes(60);
/// A followed team goes before everything else this long before its match.
const FOLLOWED_AHEAD: TimeDelta = TimeDelta::hours(2);
/// How much more such a match counts even before that.
const FOLLOWED: f32 = 2.;
/// The appeal of an event that only one service shows.
const ONE_SERVICE: f32 = 2.;
const WAYS: usize = 4;
/// The most that earlier viewing can add for one team or competition.
const MAX_HABIT: f32 = 8.;

/// What this viewer follows and has watched, kept on this device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taste {
    /// By [`SportsTeam::name`].
    pub teams: HashSet<String>,
    /// Minutes watched by [`Home::habits`] key, where older ones count for less.
    pub minutes: HashMap<String, f32>,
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

fn channel_habit(channel: &ChannelId) -> String {
    format!("{CHANNEL_HABIT}{}", channel.as_str())
}

const CHANNEL_HABIT: &str = "channel/";

impl Taste {
    pub fn follows(&self, team: &SportsTeam) -> bool {
        self.teams.contains(team.name())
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
    Sources,
}

impl HomeTab {
    pub const ALL: [Self; 4] = [Self::Home, Self::Guide, Self::Search, Self::Sources];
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HomeFocus {
    Tab(HomeTab),
    /// One of [`Home::actions`].
    Action(usize),
    Card(HomeRow, usize),
}

/// Indexes [`Home::events`] or [`Home::channels`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HomeItem {
    Event(usize),
    Channel(usize),
}

/// What the selected item offers.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeAction {
    Watch {
        channel: ChannelId,
        label: String,
        uhd: bool,
    },
    Follow {
        team: &'static SportsTeam,
        followed: bool,
    },
}

/// What an activation asks the host to do.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeIntent {
    None,
    Open(HomeTab),
    Act(HomeAction),
}

#[derive(Default)]
pub struct Home {
    generation: Option<CatalogGeneration>,
    events: Vec<SportsEvent>,
    channels: Vec<HomeChannel>,
    taste: Taste,
    hidden: HashSet<String>,
    now: DateTime<Utc>,
    live: Vec<usize>,
    later: Vec<usize>,
    selected: Option<HomeItem>,
    focus: Option<HomeFocus>,
    /// The last card that had the focus, by row.
    visited: [usize; HomeRow::ALL.len()],
    /// The viewer has moved, so new data must not take the selection away.
    touched: bool,
}

impl Home {
    /// The catalog that the events come from.
    pub fn generation(&self) -> Option<CatalogGeneration> {
        self.generation
    }

    /// There is something to show. Without it, the Guide is the start screen.
    pub fn is_available(&self) -> bool {
        HomeRow::ALL.iter().any(|&row| self.len(row) > 0)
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

    pub fn selected(&self) -> Option<HomeItem> {
        self.selected
    }

    pub fn focus(&self) -> HomeFocus {
        self.focus.unwrap_or(HomeFocus::Tab(HomeTab::Home))
    }

    pub fn rows(&self) -> impl Iterator<Item = HomeRow> + '_ {
        HomeRow::ALL.into_iter().filter(|&row| self.len(row) > 0)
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

    /// The card in a row that had the focus last.
    pub fn resting(&self, row: HomeRow) -> usize {
        let last = self.len(row).saturating_sub(1);
        self.visited[row as usize].min(last)
    }

    pub fn is_live(&self, event: &SportsEvent) -> bool {
        event.is_live(self.now)
    }

    pub fn follows(&self, event: &SportsEvent) -> bool {
        !event.other_squad && teams(event).any(|team| self.taste.follows(team))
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

    pub fn set_events(&mut self, generation: CatalogGeneration, events: Vec<SportsEvent>) {
        let identity = |event: &SportsEvent| (event.starts_at, event.title.clone());
        let selected = match self.selected {
            Some(HomeItem::Event(index)) => Some(identity(&self.events[index])),
            _ => None,
        };
        let focused = match self.focus {
            Some(HomeFocus::Action(index)) if self.touched => self.actions().into_iter().nth(index),
            _ => None,
        };
        self.generation = Some(generation);
        self.events = events;
        if let Some(selected) = selected {
            let same = self.events.iter().position(|e| identity(e) == selected);
            self.selected = same.map(HomeItem::Event);
        }
        self.arrange();
        // Another service can come before the one that has the focus.
        let same = self.actions().into_iter().position(|a| Some(a) == focused);
        if let Some(index) = same {
            self.focus = Some(HomeFocus::Action(index));
        }
    }

    pub fn set_channels(&mut self, channels: Vec<HomeChannel>) {
        if let Some(HomeItem::Channel(index)) = self.selected {
            let id = self.channels[index].channel.id();
            let same = channels.iter().position(|c| c.channel.id() == id);
            self.selected = same.map(HomeItem::Channel);
        }
        self.channels = channels;
        self.arrange();
    }

    pub fn set_taste(&mut self, taste: Taste) {
        self.taste = taste;
        self.arrange();
    }

    pub fn set_hidden_groups(&mut self, hidden: &HashSet<String>) {
        self.hidden.clone_from(hidden);
    }

    pub fn set_clock(&mut self, now: DateTime<Utc>) {
        self.now = now;
        self.arrange();
    }

    /// Goes back to the best event with the focus on it, as when Home opens.
    pub fn reset(&mut self) {
        self.touched = false;
        self.visited = Default::default();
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

    fn arrange(&mut self) {
        let scores: Vec<_> = self.events.iter().map(|event| self.score(event)).collect();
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
        let later = |&index: &usize| TimeDelta::zero() < ahead(index) && ahead(index) <= LOOK_AHEAD;
        // Some services stream dozens of youth matches a day. The Guide has them all.
        let minor = |&index: &usize| {
            let event = &self.events[index];
            let known = !event.other_squad && teams(event).next().is_some();
            scores[index].max(event.appeal as f32) <= ONE_SERVICE && !known
        };
        let mut all: Vec<_> = (0..self.events.len())
            .filter(|index| live(index) || later(index))
            .collect();
        if !all.iter().all(minor) {
            all.retain(|index| !minor(index));
        }
        let (live, later) = all.into_iter().partition(live);
        self.live = best(live, LIVE_EVENTS);
        let sure = |&index: &usize| followed[index] || ahead(index) <= NEXT;
        let (sure, rest) = later.into_iter().partition(sure);
        self.later = best(sure, LATER_EVENTS);
        let room = LATER_EVENTS - self.later.len();
        self.later.extend(best(rest, room));
        self.later
            .sort_by_key(|&index| self.events[index].starts_at);

        // What is over leaves the rows, and then something else is selected.
        let shown = self.selected.and_then(|item| self.find(item)).is_some();
        if !self.touched || !shown {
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
            let first = self
                .live
                .iter()
                .map(|&index| {
                    let event = &self.events[index];
                    let (gone, whole) =
                        (self.now - event.starts_at, event.ends_at - event.starts_at);
                    let ending = gone.num_seconds() * 4 > whole.num_seconds() * 3;
                    (index, scores[index] * if ending { 0.5 } else { 1.25 })
                })
                .chain(later)
                .max_by_key(|&(index, score)| {
                    let first = followed[index] && ahead(index) <= FOLLOWED_AHEAD;
                    (first, (score * 100.) as i64, Reverse(index))
                })
                .map(|(index, _)| HomeItem::Event(index));
            self.selected = first.or_else(|| {
                let mut rows = self.rows();
                rows.next().and_then(|row| self.item(row, 0))
            });
            if self.selected.is_some() {
                self.focus = Some(HomeFocus::Action(0));
            }
        }
        self.keep_focus();
    }

    /// An event that starts moves to another row, and the focus goes with it.
    fn keep_focus(&mut self) {
        match self.focus() {
            HomeFocus::Tab(_) => {}
            HomeFocus::Action(index) => {
                let last = self.actions().len().checked_sub(1);
                self.focus = last.map(|last| HomeFocus::Action(index.min(last)));
            }
            HomeFocus::Card(..) => {
                let card = self.selected.and_then(|item| self.find(item));
                self.focus = card
                    .map(|(row, index)| HomeFocus::Card(row, index))
                    .or(Some(HomeFocus::Action(0)));
            }
        }
    }

    /// The card of an item.
    pub fn find(&self, item: HomeItem) -> Option<(HomeRow, usize)> {
        HomeRow::ALL.into_iter().find_map(|row| {
            let index = (0..self.len(row)).find(|&index| self.item(row, index) == Some(item))?;
            Some((row, index))
        })
    }

    /// The best Channels for an event, those in the viewer's own groups first.
    pub fn ways<'a>(&self, event: &'a SportsEvent) -> Vec<&'a SportsWay> {
        let mut ways: Vec<_> = event.ways.iter().collect();
        ways.sort_by_key(|way| self.hidden.contains(way.channel.group()));
        ways.truncate(WAYS);
        ways
    }

    /// What the selected item offers, in order. The first one plays it.
    pub fn actions(&self) -> Vec<HomeAction> {
        match self.selected {
            None => Vec::new(),
            Some(HomeItem::Channel(index)) => {
                let channel = &self.channels[index].channel;
                vec![HomeAction::Watch {
                    channel: channel.id().clone(),
                    label: "Watch".into(),
                    uhd: false,
                }]
            }
            Some(HomeItem::Event(index)) => {
                let event = &self.events[index];
                let ways = self.ways(event).into_iter().map(|way| HomeAction::Watch {
                    channel: way.channel.id().clone(),
                    label: way.label.clone(),
                    uhd: way.uhd,
                });
                let follows = teams(event).map(|team| HomeAction::Follow {
                    team,
                    followed: self.taste.follows(team),
                });
                ways.chain(follows).collect()
            }
        }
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
            Left => index.checked_sub(1),
            _ => Some(index + 1).filter(|&next| next < count),
        };
        let card = |row: HomeRow| HomeFocus::Card(row, self.resting(row));
        let rows: Vec<_> = self.rows().collect();
        match self.focus() {
            HomeFocus::Tab(tab) => match direction {
                Up => None,
                Down if self.selected.is_some() => Some(HomeFocus::Action(0)),
                Down => rows.first().map(|&row| card(row)),
                Left | Right => {
                    let index = HomeTab::ALL.iter().position(|&other| other == tab)?;
                    Some(HomeFocus::Tab(HomeTab::ALL[step(index, 4)?]))
                }
            },
            HomeFocus::Action(index) => match direction {
                Up => Some(HomeFocus::Tab(HomeTab::Home)),
                Down => rows.first().map(|&row| card(row)),
                Left | Right => step(index, self.actions().len()).map(HomeFocus::Action),
            },
            HomeFocus::Card(row, index) => {
                let at = rows.iter().position(|&other| other == row)?;
                match direction {
                    Up if at == 0 => Some(HomeFocus::Action(0)),
                    Up => Some(card(rows[at - 1])),
                    Down => rows.get(at + 1).map(|&row| card(row)),
                    Left | Right => {
                        step(index, self.len(row)).map(|index| HomeFocus::Card(row, index))
                    }
                }
            }
        }
    }

    /// Moves the focus. A card that gets it is selected too.
    pub fn set_focus(&mut self, focus: HomeFocus) {
        if let HomeFocus::Card(row, index) = focus {
            let Some(item) = self.item(row, index) else {
                return;
            };
            self.selected = Some(item);
            self.visited[row as usize] = index;
        }
        self.touched = true;
        self.focus = Some(focus);
    }

    /// A card that is on plays. One that has not started shows what it offers.
    pub fn activate(&mut self) -> HomeIntent {
        match self.focus() {
            HomeFocus::Tab(tab) => HomeIntent::Open(tab),
            HomeFocus::Action(index) => self
                .actions()
                .into_iter()
                .nth(index)
                .map_or(HomeIntent::None, HomeIntent::Act),
            HomeFocus::Card(HomeRow::Later, _) => {
                self.set_focus(HomeFocus::Action(0));
                HomeIntent::None
            }
            HomeFocus::Card(..) => {
                let first = self.actions().into_iter().next();
                first.map_or(HomeIntent::None, HomeIntent::Act)
            }
        }
    }
}

fn teams(event: &SportsEvent) -> impl Iterator<Item = &'static SportsTeam> + '_ {
    event.sides.iter().flatten().filter_map(|side| side.team)
}
