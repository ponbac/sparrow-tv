//! The page where a viewer says which sports, leagues and teams Home puts first or
//! leaves out.

use std::collections::BTreeMap;

use sparrow_core::Sport;

use crate::{
    home::{Home, Interest, Taste, Topic, own_teams},
    now_focus::Direction,
};

const FOOTBALL: [&str; 6] = [
    "Champions League",
    "Premier League",
    "La Liga",
    "Bundesliga",
    "Serie A",
    "Allsvenskan",
];
const ICE_HOCKEY: [&str; 5] = ["SHL", "HockeyAllsvenskan", "Hockeyettan", "Liiga", "NHL"];
const OTHERS: [Sport; 3] = [Sport::Darts, Sport::Biathlon, Sport::CrossCountry];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterestSection {
    Teams,
    Football,
    IceHockey,
    Others,
}

impl InterestSection {
    pub const ALL: [Self; 4] = [Self::Teams, Self::Football, Self::IceHockey, Self::Others];

    fn of(sport: &str) -> Self {
        if sport == Sport::Football.name() {
            Self::Football
        } else if sport == Sport::IceHockey.name() {
            Self::IceHockey
        } else {
            Self::Others
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Teams => "Your teams",
            Self::Football => "Football",
            Self::IceHockey => "Ice hockey",
            Self::Others => "Other sports",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Team,
    Sport,
    League,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InterestRow {
    kind: Kind,
    /// The name of a team, or a [`Topic::key`].
    key: String,
    pub name: String,
}

impl InterestRow {
    fn team(name: &str) -> Self {
        Self {
            kind: Kind::Team,
            key: name.into(),
            name: name.into(),
        }
    }

    fn topic(topic: Topic) -> Self {
        let (kind, name) = match topic {
            Topic::Sport(sport @ (Sport::Football | Sport::IceHockey)) => {
                (Kind::Sport, format!("All {}", sport.name().to_lowercase()))
            }
            Topic::Sport(sport) => (Kind::Sport, sport.name().into()),
            Topic::League(_, league) => (Kind::League, league.into()),
        };
        let key = topic.key();
        Self { kind, key, name }
    }

    /// By its key. Only of football and ice hockey does Home tell the leagues apart.
    fn from_key(key: &str) -> Option<(InterestSection, Self)> {
        let (kind, sport, name) = match key.split_once('/')? {
            ("sport", sport) => (Kind::Sport, sport, sport),
            ("league", league) => {
                let (sport, league) = league.split_once('/')?;
                (Kind::League, sport, league)
            }
            _ => return None,
        };
        let section = InterestSection::of(sport);
        if kind == Kind::League && section == InterestSection::Others {
            return None;
        }
        let row = Self {
            kind,
            key: key.into(),
            name: name.into(),
        };
        Some((section, row))
    }

    pub fn is_team(&self) -> bool {
        self.kind == Kind::Team
    }

    pub fn interest(&self, taste: &Taste) -> Option<Interest> {
        match self.kind {
            Kind::Team => taste.teams.contains(&self.key).then_some(Interest::Follow),
            _ => taste.interests.get(&self.key).copied(),
        }
    }

    /// The hidden sport that a league without a choice of its own goes with.
    pub fn hidden_with<'a>(&'a self, taste: &Taste) -> Option<&'a str> {
        let (sport, _) = self.key.strip_prefix("league/")?.split_once('/')?;
        let hidden = taste.interests.get(&format!("sport/{sport}")) == Some(&Interest::Hide);
        (hidden && self.interest(taste).is_none()).then_some(sport)
    }

    pub fn events_today(&self, today: &EventsToday) -> usize {
        today.0.get(&self.key).copied().unwrap_or_default()
    }
}

/// How many events Home could show until the morning, by [`InterestRow::key`].
pub struct EventsToday(BTreeMap<String, usize>);

impl EventsToday {
    pub fn new(home: &Home) -> Self {
        let mut events = BTreeMap::new();
        for event in home.today() {
            let topics = Topic::of(event).map(Topic::key);
            let teams = own_teams(event).map(|team| team.name().to_owned());
            for key in topics.chain(teams) {
                *events.entry(key).or_default() += 1;
            }
        }
        Self(events)
    }
}

/// What an activation changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InterestChange {
    Team {
        name: String,
        follow: bool,
    },
    Topic {
        key: String,
        interest: Option<Interest>,
    },
}

impl InterestChange {
    pub fn apply(&self, taste: &mut Taste) {
        match self {
            Self::Team { name, follow: true } => {
                taste.teams.insert(name.clone());
            }
            Self::Team { name, .. } => {
                taste.teams.remove(name);
            }
            Self::Topic { key, interest } => {
                match interest {
                    Some(interest) => taste.interests.insert(key.clone(), *interest),
                    None => taste.interests.remove(key),
                };
            }
        }
    }
}

/// The section and the row in it.
pub type InterestPlace = (usize, usize);

/// The open page. Its rows stay while it is open, also those that the viewer lets go.
pub struct Interests {
    sections: [Vec<InterestRow>; 4],
    row: InterestPlace,
    /// The tabs above the page have the focus.
    on_tabs: bool,
}

impl Interests {
    pub fn new(home: &Home) -> Self {
        let taste = home.taste();
        let mut teams: Vec<_> = taste
            .teams
            .iter()
            .map(|name| InterestRow::team(name))
            .collect();
        teams.sort_by(|a, b| a.name.cmp(&b.name));
        let league = |sport| move |&league: &&'static str| Topic::League(sport, league);
        let football = FOOTBALL.iter().map(league(Sport::Football));
        let ice_hockey = ICE_HOCKEY.iter().map(league(Sport::IceHockey));
        let known = [Topic::Sport(Sport::Football)]
            .into_iter()
            .chain(football)
            .chain([Topic::Sport(Sport::IceHockey)])
            .chain(ice_hockey)
            .chain(OTHERS.map(Topic::Sport));
        let mut saved: Vec<_> = taste.interests.keys().collect();
        saved.sort();

        let mut page = Self {
            sections: [teams, Vec::new(), Vec::new(), Vec::new()],
            row: (0, 0),
            on_tabs: false,
        };
        for topic in known {
            let (Topic::Sport(sport) | Topic::League(sport, _)) = topic;
            page.add(InterestSection::of(sport.name()), InterestRow::topic(topic));
        }
        for key in EventsToday::new(home).0.keys().chain(saved) {
            if let Some((section, row)) = InterestRow::from_key(key) {
                page.add(section, row);
            }
        }
        page.row.0 = page
            .sections
            .iter()
            .position(|rows| !rows.is_empty())
            .unwrap_or_default();
        page
    }

    fn add(&mut self, section: InterestSection, row: InterestRow) {
        let rows = &mut self.sections[section as usize];
        if rows.iter().all(|other| other.key != row.key) {
            rows.push(row);
        }
    }

    pub fn sections(&self) -> impl Iterator<Item = (InterestSection, &[InterestRow])> {
        let rows = self.sections.iter().map(Vec::as_slice);
        InterestSection::ALL.into_iter().zip(rows)
    }

    pub fn place(&self) -> InterestPlace {
        self.row
    }

    /// The row that the footer explains, also while the tabs have the focus.
    pub fn row(&self) -> &InterestRow {
        &self.sections[self.row.0][self.row.1]
    }

    pub fn on_tabs(&self) -> bool {
        self.on_tabs
    }

    pub fn set_on_tabs(&mut self, on_tabs: bool) {
        self.on_tabs = on_tabs;
    }

    pub fn set_place(&mut self, (section, row): InterestPlace) {
        if self
            .sections
            .get(section)
            .is_some_and(|rows| row < rows.len())
        {
            self.row = (section, row);
            self.on_tabs = false;
        }
    }

    /// Whether there was a row to go to. When `stacked`, the sections are below each other.
    pub fn move_focus(&mut self, direction: Direction, stacked: bool) -> bool {
        use Direction::{Down, Left, Right, Up};
        let (section, row) = self.row;
        let filled = |section: &usize| !self.sections[*section].is_empty();
        let before = || (0..section).rev().find(filled);
        let after = || (section + 1..self.sections.len()).find(filled);
        let last = |section: usize| self.sections[section].len() - 1;
        let next = match direction {
            Up if row > 0 => Some((section, row - 1)),
            Down if row < last(section) => Some((section, row + 1)),
            Up if stacked => before().map(|section| (section, last(section))),
            Down if stacked => after().map(|section| (section, 0)),
            Left if !stacked => before().map(|section| (section, row.min(last(section)))),
            Right if !stacked => after().map(|section| (section, row.min(last(section)))),
            _ => None,
        };
        if let Some(next) = next {
            self.row = next;
        }
        next.is_some()
    }

    /// The next choice for the row with the focus: follow, then hide, then neither. A
    /// team cannot be hidden, since its match has another team too.
    pub fn activate(&self, taste: &Taste) -> InterestChange {
        let row = self.row();
        let interest = row.interest(taste);
        if row.is_team() {
            return InterestChange::Team {
                name: row.key.clone(),
                follow: interest.is_none(),
            };
        }
        InterestChange::Topic {
            key: row.key.clone(),
            interest: match interest {
                None => Some(Interest::Follow),
                Some(Interest::Follow) => Some(Interest::Hide),
                Some(Interest::Hide) => None,
            },
        }
    }
}
