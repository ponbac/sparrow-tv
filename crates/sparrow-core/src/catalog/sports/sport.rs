//! Which sport a text is about. A wrong answer can hide an event that the viewer wants,
//! so a word that is only a hint is not here.

use crate::domain::Sport;

/// Folded parts of a text. A space is the start or the end of a word. The first sport
/// that fits counts, so "Premier League Darts" is no football.
#[rustfmt::skip]
const WORDS: [(Sport, &[&str]); 24] = [
    (Sport::Darts, &[" darts", " dart "]),
    (Sport::Biathlon, &["biathlon", "biatlon", "skidskytte", "skiskyt"]),
    // Before skiing: "längd" is the long jump too.
    (Sport::Athletics, &[
        "friidrott", "friidrett", " atletik ", " atletika ", "leichtathlet", "yleisurheil", "lekkoatlet",
        "atletismo", "athletisme", "atletica leggera", "world athletics", "european athletics",
        "athletics championships", "track and field", "diamond league", "diamentowa liga",
    ]),
    (Sport::CrossCountry, &[
        "cross country ski", "langrenn", "langrend", " langd ", "langdskid", "langdakning", "langlauf",
        "tour de ski", "ski classics",
    ]),
    (Sport::Freestyle, &[
        "snowboard", "halfpipe", "slopestyle", " big air ", "skicross", "ski cross", "freestyle",
    ]),
    (Sport::Sliding, &[
        "bobsleigh", "toerbob", "firerbob", "tvamannabob", "fyrmannabob", "monobob", " skeleton ",
        " i aking ", " luge ", " rodel",
    ]),
    (Sport::Alpine, &[" alpin", "slalom", "slalam", " super g ", "stortlopp", "styrtlob", " utfor "]),
    (Sport::SkiJumping, &["backhopp", "skihop", "ski jump", "skispring", " stor bakke ", "storbakke", " hopp "]),
    (Sport::Shooting, &["luftpistol", "luftgevar", "luftrifle", " skeet "]),
    (Sport::Tennis, &[" tennis", "wimbledon", "roland garros", "davis cup"]),
    (Sport::Golf, &[" golf", " pga ", "ryder cup"]),
    (Sport::Powerboat, &["f1h2o"]),
    (Sport::HorseRacing, &[" v75 ", " v85 ", " v86 ", "travsport", " galopp", "ridsport"]),
    (Sport::Motorsport, &[
        "formula 1", "formel 1", " f1 ", "motogp", "nascar", "indycar", "speedway", "motocross",
        "motorsport", "le mans",
    ]),
    (Sport::Cycling, &["cyclo cross", "cyclocross", "cyklecross", " cykel", "sykkel", " cycling", "tour de france"]),
    (Sport::Fighting, &[" ufc ", " boxing ", " boksing", " boxning", "oktagon", "cage warriors"]),
    (Sport::AmericanFootball, &[" nfl ", "redzone", "super bowl", "american football", "amerikansk fot"]),
    (Sport::Floorball, &["innebandy", "floorball", "salibandy", " f liiga "]),
    (Sport::IceHockey, &[
        "ishockey", "ice hockey", "eishockey", "jaakiekko", "hockeyettan", "hockeyallsvenskan", "svensk hockey",
        " nhl ", " shl ", " khl ", " liiga ",
    ]),
    (Sport::Basketball, &["basket", "korisliiga", " nba ", " wnba "]),
    (Sport::Handball, &["handball", "handboll", "handbold", "handbal ", "rukomet"]),
    (Sport::Bandy, &[" bandy"]),
    (Sport::Volleyball, &["volleyb"]),
    (Sport::Football, &["fotball", "veikkausliiga", "fotboll", "fodbold", " football ", "fussball", " soccer"]),
];

/// It has a race that is like those of another sport.
const NORDIC_COMBINED: [&str; 2] = ["nordisk kombin", "nordic combined"];

pub(super) fn mentioned(folded: &str) -> Option<Sport> {
    let mut text = format!(" {folded} ");
    // The second is how Turkish channels write the football club.
    for other in ["boxing day", "atletik bilbao"] {
        text = text.replace(other, "");
    }
    let fits = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if fits(&NORDIC_COMBINED) {
        return None;
    }
    let mut sports = WORDS.iter();
    sports
        .find(|(_, words)| fits(words))
        .map(|(sport, _)| *sport)
}

/// Leagues that a cup, a label or a Channel Group names, folded. The guide has none of
/// them for a match without two known teams.
const LEAGUES: [(&str, &str); 4] = [
    ("Hockeyettan", "hockeyettan"),
    ("HockeyAllsvenskan", "hockeyallsvenskan"),
    ("Liiga", "liiga"),
    ("SHL", "shl"),
];

pub(super) fn league(folded: &str) -> Option<&'static str> {
    let named = |(_, word): &&(&str, &str)| super::text::mentions(folded, word);
    LEAGUES.iter().find(named).map(|(league, _)| *league)
}

#[cfg(test)]
mod tests {
    use super::{super::text::fold, *};

    #[test]
    fn only_a_clear_word_tells_the_sport() {
        for (text, sport) in [
            ("Premier League Darts", Some(Sport::Darts)),
            ("Storslalåm 1. omgang kvinner", Some(Sport::Alpine)),
            ("Snowboard parallellslalom", Some(Sport::Freestyle)),
            ("Hopp (K) Storbakke", Some(Sport::SkiJumping)),
            (
                "Sprint Race F1H2O World Championship",
                Some(Sport::Powerboat),
            ),
            ("Friidrotts-VM: Dag 2", Some(Sport::Athletics)),
            ("Friidrott: Längd, damer, final", Some(Sport::Athletics)),
            ("Atletik Bilbao - Barcelona", None),
            ("Athletics vs. Yankees", None),
            ("NHL magazine", Some(Sport::IceHockey)),
            ("Ishockey: SM-liiga", Some(Sport::IceHockey)),
            ("Innebandy F-liiga", Some(Sport::Floorball)),
            ("Veikkausliiga", Some(Sport::Football)),
            ("Korisliiga", Some(Sport::Basketball)),
            ("Rukomet - Liga", Some(Sport::Handball)),
            // Nordic combined is no cross-country race, and these say too little.
            ("Nordisk kombination (D) Längd 5km", None),
            ("European Champions League Malta Men", None),
            ("Premier League Boxing Day Highlights", None),
            ("World Cup Cortina d'Ampezzo", None),
            ("Utfordring", None),
        ] {
            assert_eq!(mentioned(&fold(text)), sport, "{text}");
        }
    }

    #[test]
    fn every_sport_is_found_by_its_saved_name() {
        for (sport, _) in WORDS {
            assert_eq!(Sport::from_name(sport.name()), Some(sport));
        }
    }
}
