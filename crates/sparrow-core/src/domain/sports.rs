use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::ChannelSummary;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Sport {
    Alpine,
    AmericanFootball,
    Athletics,
    Bandy,
    Basketball,
    Biathlon,
    CrossCountry,
    Cycling,
    Darts,
    Fighting,
    Floorball,
    Football,
    Freestyle,
    Golf,
    Handball,
    HorseRacing,
    IceHockey,
    Motorsport,
    Powerboat,
    Shooting,
    SkiJumping,
    Sliding,
    Tennis,
    Volleyball,
}

impl Sport {
    const ALL: [Self; 24] = [
        Self::Alpine,
        Self::AmericanFootball,
        Self::Athletics,
        Self::Bandy,
        Self::Basketball,
        Self::Biathlon,
        Self::CrossCountry,
        Self::Cycling,
        Self::Darts,
        Self::Fighting,
        Self::Floorball,
        Self::Football,
        Self::Freestyle,
        Self::Golf,
        Self::Handball,
        Self::HorseRacing,
        Self::IceHockey,
        Self::Motorsport,
        Self::Powerboat,
        Self::Shooting,
        Self::SkiJumping,
        Self::Sliding,
        Self::Tennis,
        Self::Volleyball,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sport| sport.name() == name)
    }

    /// The sport of a league or a cup in our tables. Those that are in several sports
    /// have none.
    pub(crate) fn of_league(league: &str) -> Option<Self> {
        match league {
            "" | "Women" | "Youth" => None,
            "NFL" => Some(Self::AmericanFootball),
            "NBA" => Some(Self::Basketball),
            "NHL" | "SHL" | "HockeyAllsvenskan" | "Hockeyettan" | "Liiga" => Some(Self::IceHockey),
            _ => Some(Self::Football),
        }
    }

    /// Also identifies the sport in saved preferences.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Alpine => "Alpine skiing",
            Self::AmericanFootball => "American football",
            Self::Athletics => "Athletics",
            Self::Bandy => "Bandy",
            Self::Basketball => "Basketball",
            Self::Biathlon => "Biathlon",
            Self::CrossCountry => "Cross-country skiing",
            Self::Cycling => "Cycling",
            Self::Darts => "Darts",
            Self::Fighting => "Boxing and MMA",
            Self::Floorball => "Floorball",
            Self::Football => "Football",
            Self::Freestyle => "Freestyle and snowboard",
            Self::Golf => "Golf",
            Self::Handball => "Handball",
            Self::HorseRacing => "Horse racing",
            Self::IceHockey => "Ice hockey",
            Self::Motorsport => "Motorsport",
            Self::Powerboat => "Powerboat racing",
            Self::Shooting => "Shooting",
            Self::SkiJumping => "Ski jumping",
            Self::Sliding => "Bobsleigh and luge",
            Self::Tennis => "Tennis",
            Self::Volleyball => "Volleyball",
        }
    }
}

/// What a viewer wants to see of a sport, a league or a team.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Interest {
    Follow,
    Hide,
}

/// A club or national team that Home can draw.
#[derive(Debug)]
pub struct SportsTeam {
    pub(crate) names: Vec<&'static str>,
    pub(crate) league: &'static str,
    pub(crate) crest: String,
    pub(crate) colours: [u32; 2],
}

impl SportsTeam {
    /// The name that identifies the team, also in saved preferences.
    pub fn name(&self) -> &'static str {
        self.names[0]
    }

    /// `None` for one without a league: a country has teams in several sports.
    pub(crate) fn sport(&self) -> Option<Sport> {
        Sport::of_league(self.league)
    }

    pub fn is_country(&self) -> bool {
        self.crest.contains("/countries/")
    }

    /// Its league is in our table for the crests, not because many people watch it.
    pub fn is_in_small_league(&self) -> bool {
        matches!(
            self.league,
            "2. Bundesliga"
                | "Championship"
                | "HockeyAllsvenskan"
                | "La Liga 2"
                | "League One"
                | "Liiga"
                | "Serie B"
        )
    }

    /// Where the crest is served.
    pub fn crest(&self) -> &str {
        &self.crest
    }

    /// The home and away kit colours, as `0xRRGGBB`.
    pub const fn colours(&self) -> [u32; 2] {
        self.colours
    }
}

impl Eq for SportsTeam {}

impl PartialEq for SportsTeam {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SportsSide {
    /// What the playlist calls this side.
    pub name: String,
    pub team: Option<&'static SportsTeam>,
}

/// One Channel that shows an event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SportsWay {
    pub channel: ChannelSummary,
    /// The service that lists the event, or the name of an ordinary Channel.
    pub label: String,
    pub uhd: bool,
    /// The playlist made this Channel for the event. Tomorrow it shows another one.
    pub dedicated: bool,
}

/// A match, race or other broadcast that the playlist announces with Channels
/// of its own, joined over every service that lists it. World Cup races and
/// tennis can also be on ordinary Channels only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SportsEvent {
    pub starts_at: DateTime<Utc>,
    /// For a match, and for what the guide does not know, a guess from how long such
    /// an event takes. No listing says.
    pub ends_at: DateTime<Utc>,
    /// Both sides for a match, or else what the playlist or the guide calls it.
    pub title: String,
    pub sides: Option<[SportsSide; 2]>,
    pub competition: Option<&'static str>,
    /// What a listing says before the match, such as "OKTAGON 100".
    pub(crate) label: Option<String>,
    /// Only when it is clear which one.
    pub sport: Option<Sport>,
    /// Another squad of these clubs plays, such as the women's team, as far as
    /// the Programme Guide tells.
    pub other_squad: bool,
    pub description: Option<String>,
    /// Never empty. Services come before ordinary Channels, each with those of the
    /// viewer's country first.
    pub ways: Vec<SportsWay>,
    /// How many people care, judged by how widely the event is broadcast and by
    /// its competition. For tennis from the guide, by its tournament alone.
    pub appeal: u32,
}

impl SportsEvent {
    /// The competition, or else what a listing calls the occasion.
    pub fn occasion(&self) -> Option<&str> {
        self.competition.or(self.label.as_deref())
    }

    pub fn is_live(&self, now: DateTime<Utc>) -> bool {
        self.starts_at <= now && now < self.ends_at
    }
}
