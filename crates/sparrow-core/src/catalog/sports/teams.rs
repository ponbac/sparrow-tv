//! The teams Home knows. `scripts/teams.py` writes the table.

use std::{borrow::Cow, ops::Range, sync::LazyLock};

use rustc_hash::FxHashMap;

use crate::domain::SportsTeam;

use super::text::{fold, is_generic, significant};

/// Some of the originals are 4096 pixels wide.
const CRESTS: &str = "https://a.espncdn.com/combiner/i?w=256&h=256&img=/i/teamlogos/";
/// Serves the paths that start with "badge/", of the hockey teams that ESPN does not have.
const BADGES: &str = "https://r2.thesportsdb.com/images/media/team/";

struct Table {
    teams: Vec<SportsTeam>,
    by_name: FxHashMap<String, Vec<usize>>,
    /// By the first word of a name: how many words the longest such name has.
    first_words: FxHashMap<String, usize>,
}

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let teams: Vec<_> = include_str!("teams.tsv").lines().map(team).collect();
    let mut by_name = FxHashMap::<_, Vec<usize>>::default();
    let mut first_words = FxHashMap::<_, usize>::default();
    for (index, team) in teams.iter().enumerate() {
        for name in &team.names {
            let name = key(name);
            let first = name.split(' ').next().unwrap_or_default().to_owned();
            let longest = first_words.entry(first).or_default();
            *longest = name.split(' ').count().max(*longest);
            let teams = by_name.entry(name).or_default();
            if !teams.contains(&index) {
                teams.push(index);
            }
        }
    }
    Table {
        teams,
        by_name,
        first_words,
    }
});

impl SportsTeam {
    /// Resolve a saved preference by its unique name, even on days the team is off.
    pub fn from_saved_name(name: &str) -> Option<&'static Self> {
        TABLE
            .by_name
            .get(&key(name))?
            .iter()
            .map(|&index| &TABLE.teams[index])
            .find(|team| team.name() == name)
    }
}

fn team(line: &'static str) -> SportsTeam {
    let mut columns = line.split('\t');
    let mut column = || columns.next().expect("teams.py writes five columns");
    let (league, crest) = (column(), column());
    let mut colour = || u32::from_str_radix(column(), 16).expect("teams.py writes hex colours");
    let colours = [colour(), colour()];
    SportsTeam {
        names: column().split('|').collect(),
        league,
        crest: match crest.starts_with("badge/") {
            true => format!("{BADGES}{crest}.png"),
            false => format!("{CRESTS}{crest}.png"),
        },
        colours,
    }
}

fn key(name: &str) -> String {
    significant(&fold(name)).join(" ")
}

/// Every team with this name. Hockey and basketball share many city names.
pub(super) fn named(name: &str) -> Vec<&'static SportsTeam> {
    let (name, key) = (fold(name), key(name));
    let teams = TABLE.by_name.get(&key).into_iter().flatten();
    teams
        .map(|&index| &TABLE.teams[index])
        .filter(|team| !is_other_club(team, &name, &key))
        .collect()
}

/// The teams that a text in lowercase names, in its order. One name can be several.
pub(super) fn all_in(text: &str) -> Vec<Vec<&'static SportsTeam>> {
    let mut words = Vec::new();
    // By word, whether a dash is before it, and the "HC" on its side of the dash.
    let mut dashes = Vec::new();
    let mut kinds = vec![String::new()];
    let mut dash = false;
    for part in text.split_inclusive(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’') {
        let word = part.trim_end_matches(|c: char| !c.is_alphanumeric());
        if !word.is_empty() {
            let word = match word.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                true => Cow::Borrowed(word),
                false => Cow::Owned(fold(word)),
            };
            if is_generic(&word) {
                // Before the first word after a dash, it belongs to that one.
                let index = words.len() - usize::from(!dash && !words.is_empty());
                kinds[index] += " ";
                kinds[index] += &word;
            } else {
                words.push(word);
                kinds.push(String::new());
                dashes.push(dash);
                dash = false;
            }
        }
        dash |= part.ends_with(['-', '–', '—', '‧', '/']);
    }
    let named = |range: Range<usize>| TABLE.by_name.get(&words[range].join(" "));
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(first) = words.get(at) {
        let longest = TABLE.first_words.get(&**first).copied().unwrap_or(0);
        let longest = longest.min(words.len() - at);
        let name = (1..=longest).rev().find_map(|length| {
            let end = at + length;
            // "Inter - Milan" is a match, and "Inter Milan" is one of the two.
            let is_match = |middle| {
                dashes[middle] && named(at..middle).is_some() && named(middle..end).is_some()
            };
            let teams = named(at..end)?;
            (!(at + 1..end).any(is_match)).then_some((end, teams))
        });
        let from = at;
        at = name.map_or(at + 1, |(end, _)| end);
        found.extend(name.map(|(end, teams)| {
            let kind = kinds[from..end].concat();
            let teams = teams.iter().map(|&index| &TABLE.teams[index]);
            let key = words[from..end].join(" ");
            teams
                .filter(|team| !is_other_club(team, &kind, &key))
                .collect()
        }));
    }
    found
}

/// The first two teams of one league in what [`all_in`] finds. Two cities can have teams
/// in several, and then the league that the text `is_about` counts.
pub(super) fn of_one_league(
    named: &[Vec<&'static SportsTeam>],
    is_about: impl Fn(&str) -> bool,
) -> Option<[&'static SportsTeam; 2]> {
    let pairs = named.iter().enumerate().flat_map(|(index, home)| {
        let others = named[index + 1..].iter();
        others.map(move |away| (home, away))
    });
    pairs
        // The same name again, or a longer one of the same club.
        .filter(|(home, away)| !home.iter().any(|team| away.contains(team)))
        .find_map(|(home, away)| {
            let shared = home.iter().filter_map(|a| {
                let mut others = away.iter();
                let b = others.find(|b| !a.league.is_empty() && a.league == b.league)?;
                Some([*a, *b])
            });
            let shared: Vec<_> = shared.collect();
            let said = shared
                .iter()
                .find(|[a, _]| shared.len() > 1 && is_about(a.league));
            said.or(shared.first()).copied()
        })
}

/// "Kalmar HC" is not "Kalmar FF", though "Kalmar" can be either.
fn is_other_club(team: &SportsTeam, name: &str, key_of_name: &str) -> bool {
    let kinds = |name: &str| -> Vec<String> {
        let words = name.split(' ').filter(|word| is_generic(word));
        words.map(str::to_owned).collect()
    };
    let listed = kinds(name);
    if listed.is_empty() {
        return false;
    }
    let same_name = team.names.iter().filter(|name| key(name) == key_of_name);
    let known: Vec<_> = same_name.flat_map(|name| kinds(&fold(name))).collect();
    // "AFC" is an "FC" too.
    let alike = |a: &String| {
        known
            .iter()
            .any(|b| a.ends_with(b.as_str()) || b.ends_with(a.as_str()))
    };
    !known.is_empty() && !listed.iter().any(alike)
}

pub(super) fn is_league(name: &str) -> bool {
    TABLE.teams.iter().any(|team| team.league == name)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{TABLE, named};

    #[test]
    fn saved_preferences_can_identify_a_team_by_its_first_name() {
        let names: HashSet<_> = TABLE.teams.iter().map(|team| team.name()).collect();
        assert_eq!(names.len(), TABLE.teams.len());
        for team in &TABLE.teams {
            let saved = super::SportsTeam::from_saved_name(team.name()).unwrap();
            assert!(std::ptr::eq(team, saved));
        }
    }

    #[test]
    fn scandinavian_and_short_names_find_their_team() {
        for (listed, name) in [
            ("Bayern München", "Bayern Munich"),
            ("Man United", "Manchester United"),
            ("Malmö FF", "Malmö FF"),
            ("København", "F.C. København"),
            ("Sverige", "Sweden"),
            ("1. FC Köln", "FC Cologne"),
            ("Frölunda", "Frölunda HC"),
            ("Bournemouth FC", "AFC Bournemouth"),
        ] {
            assert_eq!(
                named(listed).first().map(|team| team.name()),
                Some(name),
                "{listed}"
            );
        }
        for other in ["THW Kiel", "Kalmar HK", "Västerås HC"] {
            assert!(named(other).is_empty(), "{other}");
        }
    }
}
