//! Drawings for events that have no teams.

use rune::Pixels;
use sparrow_core::SportsEvent;
use std::sync::LazyLock;

/// The largest that Rune uploads without a buffer of its own.
const CARD: u32 = 960;
const LINE: u32 = 240;

/// A television takes 40 ms to draw one for a card, and a day has up to sixteen sports.
struct Drawing {
    card: LazyLock<Pixels>,
    /// For a line in a list.
    line: LazyLock<Pixels>,
}

struct Sport {
    /// Parts of a title or competition, in lower case.
    words: &'static [&'static str],
    /// Places and terms that only decide when no word fits: some World Cups are listed
    /// with no more than the place.
    hints: &'static [&'static str],
    drawing: Drawing,
}

macro_rules! drawing {
    ($file:literal, $width:ident) => {
        LazyLock::new(|| {
            super::icons::mask(include_bytes!(concat!("sport_art/", $file, ".svg")), $width)
        })
    };
    ($file:literal) => {
        Drawing {
            card: drawing!($file, CARD),
            line: drawing!($file, LINE),
        }
    };
}

macro_rules! sport {
    ($file:literal, $words:expr) => {
        sport!($file, $words, [])
    };
    ($file:literal, $words:expr, $hints:expr) => {
        Sport {
            words: &$words,
            hints: &$hints,
            drawing: drawing!($file),
        }
    };
}

/// The first one that fits is the sport. This is only decoration, so a programme about a
/// sport gets its drawing too, which has no competition for the core.
#[rustfmt::skip]
static SPORTS: [Sport; 21] = [
    sport!("darts", ["darts"]),
    sport!("biathlon", ["biathlon", "skidskytte", "skiskyt"]),
    sport!("cross_country", [
        "cross-country", "langrenn", "langrend", "längd ", "längdskid", "langlauf", "tour de ski",
        "ski classics",
    ], ["gundersen"]),
    sport!("freestyle", [
        "snowboard", "halfpipe", "slopestyle", "big air", "skicross", "ski cross", "freestyle",
    ]),
    sport!("sliding", [
        "bobsleigh", "toerbob", "firerbob", "tvåmannabob", "fyrmannabob", "monobob", "skeleton",
        "i aking", "singel verdenscup", " luge", "rodel",
    ], ["yanqing", "cortina d"]),
    sport!("alpine", [
        "alpin", "slalom", "slalåm", "super-g", "störtlopp", "utfor", "downhill",
    ], ["val gardena", "st. moritz"]),
    sport!("ski_jumping", [
        "backhopp", "hopp (", "stor bakke", "storbakke", "storbacke", "normal bakke", "normalbakke",
        "normalbacke", "ski jumping", "skihop", "skispringen",
    ]),
    sport!("shooting", ["luftpistol", "luftgevär", "luftrifle", " trap ", "skeet", "champions league malta"]),
    sport!("tennis", ["tennis", "wimbledon", "roland garros", "davis cup"]),
    sport!("golf", ["golf", "pga", "ryder cup", "father and son challenge"]),
    sport!("powerboat", ["f1h2o"], ["vm förenade arabemiraten"]),
    sport!("horse_racing", ["v75", "v85", "v86", "travsport", "galopp", "ridsport"]),
    sport!("motorsport", [
        "formula", "formel 1", " f1", "grand prix", "motogp", "nascar", "indycar", "rally",
        "speedway", "motocross", "motorsport", "le mans",
    ]),
    sport!("cyclo_cross", [
        "cyclo-cross", "cyclocross", "cykel", "sykkel", "cycling", "tour de france",
    ], ["antwerp", "gavere", "hoogerheide", "koksijde", "namur", "zonhoven"]),
    sport!("fighting", ["ufc", "boxing", "boksing", "boxning", "oktagon", "cage warriors"]),
    sport!("american_football", [" nfl", "redzone", "super bowl", "american football"]),
    sport!("ice_hockey", ["hockey", " nhl", " hc "]),
    sport!("basketball", ["basket", " nba", " wnba"]),
    sport!("handball", ["handbal", "handbol", "håndbal", "håndbol"]),
    sport!("football", [
        "fotball", "fotboll", "fodbold", "football", "futsal", "soccer", "goalshow", "uecl",
        "premier league", "champions league", "generation xg",
    ]),
    sport!("studio", ["studio", "studiet", "magasin", "magazine", " wrap", "sport news"]),
];

static ANY: Drawing = drawing!("arena");

fn drawing(title: &str, competition: &str) -> &'static Drawing {
    // The spaces let a word in the table begin or end with one.
    let mut text = format!(" {title} {competition} ").to_lowercase();
    for other in ["boxing day", "utfordring"] {
        text = text.replace(other, "");
    }
    let fits = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let by_word = SPORTS.iter().find(|sport| fits(sport.words));
    let sport = by_word.or_else(|| SPORTS.iter().find(|sport| fits(sport.hints)));
    sport.map_or(&ANY, |sport| &sport.drawing)
}

fn drawing_of(event: &SportsEvent) -> &'static Drawing {
    drawing(&event.title, event.competition.unwrap_or_default())
}

pub(super) fn of(event: &SportsEvent, small: bool) -> &'static Pixels {
    let drawing = drawing_of(event);
    if small { &drawing.line } else { &drawing.card }
}

/// Draws what these events need ahead of time, the small ones first. One that is shown
/// before its turn is drawn at once.
pub(crate) fn prepare(events: &[SportsEvent]) {
    let events = events.iter().filter(|event| event.sides.is_none());
    let drawings: Vec<_> = events.map(drawing_of).collect();
    std::thread::spawn(move || {
        for drawing in &drawings {
            LazyLock::force(&drawing.line);
        }
        for drawing in &drawings {
            LazyLock::force(&drawing.card);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawing_can_be_drawn() {
        let drawings = SPORTS.iter().map(|sport| (sport.words[0], &sport.drawing));
        for (name, drawing) in drawings.chain([("any", &ANY)]) {
            assert_eq!(drawing.card.size(), (CARD, CARD * 9 / 16), "{name}");
            assert_eq!(drawing.line.size(), (LINE, LINE * 9 / 16), "{name}");
        }
    }

    #[test]
    fn a_title_that_fits_two_sports_gets_the_right_one() {
        for (title, first_word) in [
            ("Premier League Darts", "darts"),
            ("Storslalåm 1. omgang kvinner", "alpin"),
            ("Super-G damer Cortina d'Ampezzo", "alpin"),
            ("Utfor: Cortina d'Ampezzo", "alpin"),
            ("Utfordring", ""),
            ("World Cup Cortina d'Ampezzo", "bobsleigh"),
            ("Snowboard parallellslalom", "snowboard"),
            ("Nordisk kombination (D) Längd 5km", "cross-country"),
            ("Hopp (M) Gundersen stor bakke", "backhopp"),
            ("Hinzenbach", ""),
            ("European Champions League Malta Men", "luftpistol"),
            ("Sprint Race F1H2O World Championship", "f1h2o"),
            ("Ridsport: Grand Prix", "v75"),
            ("NHL magazine", "hockey"),
            ("Premier League Boxing Day Highlights", "fotball"),
            ("Studio: Vinter", "studio"),
        ] {
            let sport = SPORTS.iter().find(|sport| sport.words[0] == first_word);
            let expected = sport.map_or(&ANY, |sport| &sport.drawing);
            assert_eq!(sport.is_none(), first_word.is_empty(), "{first_word}");
            assert!(std::ptr::eq(drawing(title, ""), expected), "{title}");
        }
    }
}
