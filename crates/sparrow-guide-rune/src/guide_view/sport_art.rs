//! Drawings for sports that have no teams.

use rune::Pixels;
use sparrow_core::SportsEvent;
use std::sync::LazyLock;

/// The largest that Rune uploads without a buffer of its own.
const WIDTH: u32 = 960;

struct Sport {
    /// Parts of a title or competition, in lower case.
    words: &'static [&'static str],
    drawing: LazyLock<Pixels>,
}

macro_rules! sport {
    ($file:literal, $words:expr) => {
        Sport {
            words: &$words,
            drawing: LazyLock::new(|| {
                super::icons::mask(include_bytes!(concat!("sport_art/", $file, ".svg")), WIDTH)
            }),
        }
    };
}

/// The first one that fits is the sport. This is only decoration, so a programme about a
/// sport gets its drawing too, which has no competition for the core.
static SPORTS: [Sport; 5] = [
    sport!("darts", ["darts"]),
    sport!("biathlon", ["biathlon", "skidskytte", "skiskyt"]),
    sport!(
        "cross_country",
        [
            "cross-country",
            "langrenn",
            "längdskid",
            "langlauf",
            "tour de ski"
        ]
    ),
    sport!(
        "alpine",
        [
            "alpin",
            "slalom",
            "super-g",
            "störtlopp",
            "utfor",
            "downhill"
        ]
    ),
    sport!(
        "ski_jumping",
        [
            "backhopp",
            "stor bakke",
            "normal bakke",
            "ski jumping",
            "skihop",
            "skispringen"
        ]
    ),
];

pub(super) fn of(event: &SportsEvent) -> Option<&'static Pixels> {
    let competition = event.competition.unwrap_or_default();
    let title = format!("{} {competition}", event.title).to_lowercase();
    let mut sports = SPORTS.iter();
    let sport = sports.find(|sport| sport.words.iter().any(|word| title.contains(word)))?;
    Some(&sport.drawing)
}
