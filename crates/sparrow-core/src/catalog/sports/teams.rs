//! The teams Home knows. `scripts/teams.py` writes the table.

use std::{collections::HashMap, sync::LazyLock};

use crate::domain::SportsTeam;

use super::text::{fold, significant};

/// Some of the originals are 4096 pixels wide.
const CRESTS: &str = "https://a.espncdn.com/combiner/i?w=256&h=256&img=/i/teamlogos/";

struct Table {
    teams: Vec<SportsTeam>,
    by_name: HashMap<String, Vec<usize>>,
}

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let teams: Vec<_> = include_str!("teams.tsv").lines().map(team).collect();
    let mut by_name = HashMap::<_, Vec<usize>>::new();
    for (index, team) in teams.iter().enumerate() {
        for name in &team.names {
            let teams = by_name.entry(key(name)).or_default();
            if !teams.contains(&index) {
                teams.push(index);
            }
        }
    }
    Table { teams, by_name }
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
        crest: (!crest.is_empty()).then(|| format!("{CRESTS}{crest}.png")),
        colours,
    }
}

fn key(name: &str) -> String {
    significant(&fold(name)).join(" ")
}

/// Every team with this name. Hockey and basketball share many city names.
pub(super) fn named(name: &str) -> Vec<&'static SportsTeam> {
    TABLE
        .by_name
        .get(&key(name))
        .into_iter()
        .flatten()
        .map(|&index| &TABLE.teams[index])
        .collect()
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
        ] {
            assert_eq!(
                named(listed).first().map(|team| team.name()),
                Some(name),
                "{listed}"
            );
        }
        assert!(named("THW Kiel").is_empty());
    }
}
