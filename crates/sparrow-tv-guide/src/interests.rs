//! The page where a viewer says which sports, leagues and teams Home puts first or
//! leaves out.

use std::collections::HashMap;

use sparrow_core::{Interest, Sport};

use sparrow_language::{Language, Text, text};

use crate::{
    home::{Home, Taste, Topic, own_teams},
    names::local_name,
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
const OTHERS: [Sport; 5] = [
    Sport::Darts,
    Sport::Tennis,
    Sport::Athletics,
    Sport::Biathlon,
    Sport::CrossCountry,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterestSection {
    Teams,
    Football,
    IceHockey,
    Others,
}

impl InterestSection {
    pub const ALL: [Self; 4] = [Self::Teams, Self::Football, Self::IceHockey, Self::Others];

    /// Only of football and ice hockey does Home tell the leagues apart.
    fn of(topic: &Topic) -> Option<Self> {
        match (topic.sport(), topic) {
            (Sport::Football, _) => Some(Self::Football),
            (Sport::IceHockey, _) => Some(Self::IceHockey),
            (_, Topic::Sport(_)) => Some(Self::Others),
            (_, Topic::League(..)) => None,
        }
    }

    pub const fn name(self) -> Text {
        match self {
            Self::Teams => text("Your teams", "Dina lag"),
            Self::Football => text("Football", "Fotboll"),
            Self::IceHockey => text("Ice hockey", "Ishockey"),
            Self::Others => text("Other sports", "Andra sporter"),
        }
    }
}

/// The name of a team, or a sport or a league.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum InterestRow {
    Team(String),
    Topic(Topic),
}

impl InterestRow {
    pub fn name(&self, language: Language) -> &str {
        let name = match self {
            Self::Team(name) => name,
            Self::Topic(topic) => topic.name(),
        };
        local_name(name, language)
    }

    pub fn interest(&self, taste: &Taste) -> Option<Interest> {
        match self {
            Self::Team(name) => taste.teams.contains(name).then_some(Interest::Follow),
            Self::Topic(topic) => taste.interests.get(topic).copied(),
        }
    }

    /// The sport of a league, when the viewer hides that sport.
    pub fn hidden_sport(&self, taste: &Taste) -> Option<Sport> {
        let Self::Topic(topic @ Topic::League(..)) = self else {
            return None;
        };
        let sport = topic.sport();
        let hidden = taste.interests.get(&Topic::Sport(sport)) == Some(&Interest::Hide);
        hidden.then_some(sport)
    }

    pub fn events_today(&self, today: &EventsToday) -> usize {
        today.0.get(self).copied().unwrap_or_default()
    }
}

/// How many events there are until the morning.
pub struct EventsToday(HashMap<InterestRow, usize>);

impl EventsToday {
    pub fn new(home: &Home) -> Self {
        let mut events = HashMap::new();
        for event in home.today() {
            let topics = Topic::of(event).map(InterestRow::Topic);
            let teams = own_teams(event).map(|team| InterestRow::Team(team.name().into()));
            for row in topics.chain(teams) {
                *events.entry(row).or_default() += 1;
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
        topic: Topic,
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
            Self::Topic { topic, interest } => {
                match interest {
                    Some(interest) => taste.interests.insert(topic.clone(), *interest),
                    None => taste.interests.remove(topic),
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
    /// The language decides the order.
    pub fn new(home: &Home, language: Language) -> Self {
        let taste = home.taste();
        let mut teams: Vec<_> = taste.teams.iter().cloned().collect();
        teams.sort_by(|a, b| local_name(a, language).cmp(local_name(b, language)));
        let league = |sport| move |&league: &&'static str| Topic::League(sport, league.into());
        let known = [
            Topic::Sport(Sport::Football),
            Topic::Sport(Sport::IceHockey),
        ]
        .into_iter()
        .chain(FOOTBALL.iter().map(league(Sport::Football)))
        .chain(ICE_HOCKEY.iter().map(league(Sport::IceHockey)))
        .chain(OTHERS.map(Topic::Sport));
        let today = EventsToday::new(home).0.into_keys();
        let today = today.filter_map(|row| match row {
            InterestRow::Topic(topic) => Some(topic),
            InterestRow::Team(_) => None,
        });
        let mut others: Vec<_> = today.chain(taste.interests.keys().cloned()).collect();
        others.sort_by(|a, b| local_name(a.name(), language).cmp(local_name(b.name(), language)));

        let teams = teams.into_iter().map(InterestRow::Team).collect();
        let mut page = Self {
            sections: [teams, Vec::new(), Vec::new(), Vec::new()],
            row: (0, 0),
            on_tabs: false,
        };
        for topic in known.chain(others) {
            page.add(topic);
        }
        page.row.0 = page
            .sections
            .iter()
            .position(|rows| !rows.is_empty())
            .unwrap_or_default();
        page
    }

    fn add(&mut self, topic: Topic) {
        let Some(section) = InterestSection::of(&topic) else {
            return;
        };
        let rows = &mut self.sections[section as usize];
        let row = InterestRow::Topic(topic);
        if !rows.contains(&row) {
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

    /// The current row, retained while the tabs have the focus.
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
        match row {
            InterestRow::Team(name) => InterestChange::Team {
                name: name.clone(),
                follow: interest.is_none(),
            },
            InterestRow::Topic(topic) => InterestChange::Topic {
                topic: topic.clone(),
                interest: match interest {
                    None => Some(Interest::Follow),
                    Some(Interest::Follow) => Some(Interest::Hide),
                    Some(Interest::Hide) => None,
                },
            },
        }
    }
}
