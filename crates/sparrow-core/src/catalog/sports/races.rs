//! World Cup races and athletics. Playlists often leave them out, so they also come from the
//! Programme Guide, which has far more replays of them than races.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};

use crate::domain::Sport;

use super::{
    listing::country_in,
    text::{fold, mentions},
};

/// Broadcasts of one race start at most this far apart. A sport has one race at a time.
pub(super) const SAME_RACE: TimeDelta = TimeDelta::minutes(20);
/// How many broadcasters show a race live. A replay is on one or two of them.
const LIVE_NETWORKS: usize = 3;
/// Winter channels fill whole days with old races.
const LOOP: TimeDelta = TimeDelta::hours(8);
/// Programmes in a loop follow each other this closely.
const LOOP_GAP: TimeDelta = TimeDelta::minutes(10);

/// Each sport by how listings and Programme Guides write it, folded.
#[rustfmt::skip]
const SPORTS: [(&str, &[&str]); 3] = [
    // "Athletics" alone is a baseball team.
    (Sport::Athletics.name(), &[
        "friidrott", "friidrotts", "friidrett", "friidretts", "atletik", "leichtathletik", "yleisurheilu",
        "yleisurheilun", "lekkoatletyka", "lekkoatletyce", "atletika", "atletismo", "athletisme",
        "atletica leggera", "world athletics", "european athletics", "athletics championships",
        "diamond league", "diamentowa liga", "dijamantska liga",
    ]),
    (Sport::Biathlon.name(), &[
        "skidskytte", "skiskyting", "skiskydning", "biathlon", "biatlon", "ampumahiihto", "ampumahiihdon",
    ]),
    (Sport::CrossCountry.name(), &[
        "langd", "langdskidor", "langdakning", "langdskidakning", "langrenn", "langrend", "langlauf",
        "langlaufen", "maastohiihto", "maastohiihdon", "cross country skiing", "biegi narciarskie",
        "esqui de fondo", "sci di fondo", "ski de fond", "tour de ski",
    ]),
];
/// Long-distance races, which have nothing to do with those of the World Cup on one day.
pub(super) fn is_ski_classics(title: &str) -> bool {
    mentions(&fold(title), "ski classics")
}

/// Nordic combined has a cross-country race too, a studio has none, and "Atletik Bilbao"
/// is a football club.
const OTHERS: [&str; 7] = [
    "bilbao",
    "combined",
    "studio",
    "magasin",
    "magasinet",
    "magazin",
    "highlights",
];

/// The sport whose race has this folded title.
pub(super) fn sport(title: &str) -> Option<&'static str> {
    let (sport, _) = SPORTS
        .iter()
        .find(|(_, names)| names.iter().any(|name| mentions(title, name)))?;
    let other = |word: &str| word.starts_with("kombin") || OTHERS.contains(&word);
    (!title.split(' ').any(other)).then_some(sport)
}

/// The same for a title as the guide has it. Hardly any is about these sports, and
/// folding them all is slow.
pub(super) fn guide_sport(title: &str) -> Option<&'static str> {
    // A part of every name above, before folding.
    let part = |bytes: &[u8]| {
        matches!(
            bytes,
            b"skyt"
                | b"skyd"
                | b"biat"
                | b"hiih"
                | b"\xa4ngd"
                | b"lang"
                | b"ciar"
                | b"fond"
                | b" ski"
                | b"riid"
                | b"atle"
                | b"athl"
                | b"ylei"
                | b"diam"
                | b"dija"
        )
    };
    let possible = title.as_bytes().windows(4).any(part);
    possible.then(|| sport(&fold(title))).flatten()
}

/// One Programme about a race on one ordinary Channel. For tennis, `sport` is the
/// tournament.
#[derive(Clone)]
pub(super) struct Airing {
    pub sport: &'static str,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub channel: usize,
    pub programme: u32,
}

/// Leaves out the Channels that repeat old races all day, and sorts by start.
pub(super) fn without_loops(airings: Vec<Airing>) -> Vec<Airing> {
    let mut by_channel = HashMap::<_, Vec<Airing>>::new();
    for airing in airings {
        let shown = by_channel.entry((airing.sport, airing.channel));
        shown.or_default().push(airing);
    }
    let mut kept = Vec::new();
    for mut airings in by_channel.into_values() {
        airings.sort_by_key(|airing| airing.starts_at);
        let mut run = Vec::<Airing>::new();
        let mut ends_at = DateTime::<Utc>::MIN_UTC;
        let mut close = |run: &mut Vec<Airing>, ends_at: DateTime<Utc>| {
            let whole = run.first().map(|first| ends_at - first.starts_at);
            // A day of a championship can be one long Programme.
            if whole.is_some_and(|whole| whole < LOOP) || run.len() == 1 {
                kept.append(run);
            }
            run.clear();
        };
        for airing in airings {
            if airing.starts_at > ends_at + LOOP_GAP {
                close(&mut run, ends_at);
            }
            ends_at = ends_at.max(airing.ends_at);
            run.push(airing);
        }
        close(&mut run, ends_at);
    }
    kept.sort_by_key(|airing| (airing.starts_at, airing.channel));
    kept
}

/// The broadcasts of each live race. `airings` are sorted by start.
pub(super) fn live<'a>(
    airings: &[Airing],
    channel_name: impl Fn(usize) -> &'a str,
) -> Vec<Vec<Airing>> {
    let mut races = Vec::new();
    for (sport, _) in SPORTS {
        let mut rest: Vec<_> = airings.iter().filter(|a| a.sport == sport).collect();
        while let Some(first) = rest.first() {
            let until = first.starts_at + SAME_RACE;
            let later = rest.split_off(rest.partition_point(|a| a.starts_at <= until));
            let networks: HashSet<_> = rest
                .iter()
                .map(|a| network(channel_name(a.channel)))
                .collect();
            if networks.len() >= LIVE_NETWORKS {
                races.push(rest.into_iter().cloned().collect());
            }
            rest = later;
        }
    }
    races
}

/// Who runs a Channel, as far as its name tells: "eurosport" for "DE: EUROSPORT 1 HD".
pub(super) fn network(channel: &str) -> String {
    let name = match channel.split_once(':') {
        Some((country, name)) if country.trim().len() <= 3 => name,
        _ => channel,
    };
    let folded = fold(name);
    let mut words = folded.split(' ');
    let mut network = words.next().unwrap_or_default().to_owned();
    // "V Sport" and "TV 2" need both words, and "SVT1" is "SVT".
    if network.len() <= 2 {
        network.extend(words.next());
    }
    let letters = network.trim_end_matches(|character: char| character.is_ascii_digit());
    match letters {
        // The two have one owner and show the same replays.
        "tnt" => "eurosport".to_owned(),
        letters if letters.len() >= 3 => letters.to_owned(),
        _ => network,
    }
}

/// Who shows a race, and in which country. A Channel and the service of its owner give the
/// same.
pub(super) fn broadcaster(name: &str) -> Option<(String, String)> {
    let owner = match network(name) {
        network if network == "vsport" => "viaplay".to_owned(),
        network => network,
    };
    Some((owner, country_in(name)?.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_tells_a_race_from_other_programmes() {
        for (title, expected) in [
            ("Skidskytte (D) Sprint", Some("Biathlon")),
            ("Längd (H) 10km", Some("Cross-country skiing")),
            ("FIS Längdåkning: Världscupen", Some("Cross-country skiing")),
            ("Langlauf: Weltcup Davos", Some("Cross-country skiing")),
            ("Tour de Ski", Some("Cross-country skiing")),
            (
                "FIS World Cup Cross-Country Skiing",
                Some("Cross-country skiing"),
            ),
            (
                "Biegi narciarskie: Puchar Świata",
                Some("Cross-country skiing"),
            ),
            (
                "Copa del mundo de esquí de fondo",
                Some("Cross-country skiing"),
            ),
            ("Ampumahiihdon maailmancup", Some("Biathlon")),
            ("Skiskydning: Sprint (k), Annecy", Some("Biathlon")),
            ("Friidrott: Diamond League Stockholm", Some("Athletics")),
            ("Friidretts-VM", Some("Athletics")),
            ("Atletik: VM i Beijing", Some("Athletics")),
            ("Yleisurheilun MM-kisat", Some("Athletics")),
            ("Leichtathletik-EM", Some("Athletics")),
            ("Athlétisme : Championnats du monde", Some("Athletics")),
            ("World Athletics Championships", Some("Athletics")),
            ("Lekkoatletyka: Diamentowa Liga", Some("Athletics")),
            ("Atletika: Dijamantska liga", Some("Athletics")),
            ("European Athletics Indoor Championships", Some("Athletics")),
            ("Atletica leggera: Campionati mondiali", Some("Athletics")),
            ("Mistrzostwa świata w lekkoatletyce", Some("Athletics")),
            ("Diamentowa Liga: Chorzów", Some("Athletics")),
            ("Atletik Bilbao - Barcelona", None),
            ("Diamond League: Highlights", None),
            ("Athletics vs. Yankees", None),
            ("LaLiga: Athletic - Atlético Madrid", None),
            ("Nordisk kombination (H) Längd 10km", None),
            ("Skidskytte: Studio", None),
            ("Mitt liv som skidskytt", None),
            ("Alpint (D) Storslalom", None),
        ] {
            assert_eq!(sport(&fold(title)), expected, "{title}");
            assert_eq!(guide_sport(&title.to_lowercase()), expected, "{title}");
        }
    }

    #[test]
    fn channels_of_one_broadcaster_share_a_network() {
        for (channel, expected) in [
            ("DE: EUROSPORT 1 FHD", "eurosport"),
            ("PL : Eurosport 2 FHD", "eurosport"),
            ("TNT Sports 2 FHD UK", "eurosport"),
            ("SVT1 FHD SE", "svt"),
            ("TV2 Direkte HD NO", "tv2"),
            ("TV 2 Sport NO", "tv2"),
            ("V Sport Vinter HD SE", "vsport"),
        ] {
            assert_eq!(network(channel), expected, "{channel}");
        }
    }
}
