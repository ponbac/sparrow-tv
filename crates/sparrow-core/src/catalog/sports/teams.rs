//! The teams Home knows. `scripts/teams.py` writes the table.

use std::{borrow::Cow, sync::LazyLock};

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
    let words = text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’');
    let words: Vec<_> = words
        .filter(|word| !word.is_empty())
        .map(
            |word| match word.bytes().all(|b| b.is_ascii_alphanumeric()) {
                true => Cow::Borrowed(word),
                false => Cow::Owned(fold(word)),
            },
        )
        .filter(|word| !is_generic(word))
        .collect();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(first) = words.get(at) {
        let longest = TABLE.first_words.get(&**first).copied().unwrap_or(0);
        let named = (1..=longest.min(words.len() - at))
            .rev()
            .find_map(|length| {
                let teams = TABLE.by_name.get(&words[at..at + length].join(" "))?;
                Some((length, teams))
            });
        at += named.map_or(1, |(length, _)| length);
        found.extend(named.map(|(_, teams)| teams.iter().map(|&i| &TABLE.teams[i]).collect()));
    }
    found
}

/// The first two teams of one league in what [`all_in`] finds.
pub(super) fn of_one_league(
    named: &[Vec<&'static SportsTeam>],
) -> Option<[&'static SportsTeam; 2]> {
    named.iter().enumerate().find_map(|(index, home)| {
        named[index + 1..].iter().find_map(|away| {
            // The same name again, or a longer one of the same club.
            if home.iter().any(|team| away.contains(team)) {
                return None;
            }
            home.iter().find_map(|a| {
                let mut others = away.iter();
                let b = others.find(|b| !a.league.is_empty() && a.league == b.league)?;
                Some([*a, *b])
            })
        })
    })
}

/// "Kalmar HC" is not "Kalmar FF", though "Kalmar" can be either.
fn is_other_club(team: &SportsTeam, name: &str, key_of_name: &str) -> bool {
    let kinds = |name: &str| -> Vec<String> {
        let words = name.split(' ').filter(|word| is_generic(word));
        words.map(str::to_owned).collect()
    };
    let listed = kinds(name);
    let same_name = team.names.iter().filter(|name| key(name) == key_of_name);
    let known: Vec<_> = same_name.flat_map(|name| kinds(&fold(name))).collect();
    // "AFC" is an "FC" too.
    let alike = |a: &String| {
        known
            .iter()
            .any(|b| a.ends_with(b.as_str()) || b.ends_with(a.as_str()))
    };
    !listed.is_empty() && !known.is_empty() && !listed.iter().any(alike)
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
