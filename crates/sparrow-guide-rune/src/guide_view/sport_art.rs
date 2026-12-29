//! Drawings for events that have no teams.

use super::{El, Layout};
use rune::{Color, Pixels, el};
use sparrow_core::{Sport, SportsEvent, SportsSide};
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

struct Art {
    /// None for artwork matched only by title or competition.
    sport: Option<Sport>,
    /// Parts of a title or competition in lower case, for an event of which the sport is
    /// not known. They can be wrong, which costs nothing here.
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

macro_rules! art {
    ($file:literal, $sport:ident, $hints:expr) => {
        Art {
            sport: Some(Sport::$sport),
            hints: &$hints,
            drawing: drawing!($file),
        }
    };
}

/// Without a sport, the first one with a hint that fits.
#[rustfmt::skip]
static ARTS: [Art; 23] = [
    art!("darts", Darts, []),
    art!("biathlon", Biathlon, []),
    art!("freestyle", Freestyle, []),
    art!("athletics", Athletics, []),
    // Nordic combined has the races of these two sports.
    art!("ski_jumping", SkiJumping, ["hopp (", "backhopp", "bakke", "backe", "skihop"]),
    art!("cross_country", CrossCountry, ["langrenn", "langrend", "längd ", "langlauf", "cross-country", "gundersen"]),
    art!("sliding", Sliding, ["yanqing", "cortina d", "skeleton", "singel verdenscup"]),
    art!("alpine", Alpine, ["val gardena", "st. moritz", "downhill"]),
    art!("shooting", Shooting, ["champions league malta", " trap "]),
    art!("tennis", Tennis, []),
    art!("golf", Golf, ["father and son challenge"]),
    art!("powerboat", Powerboat, ["vm förenade arabemiraten"]),
    art!("horse_racing", HorseRacing, []),
    art!("motorsport", Motorsport, ["formula", "grand prix", "rally"]),
    art!("cyclo_cross", Cycling, ["antwerp", "gavere", "hoogerheide", "koksijde", "namur", "zonhoven"]),
    art!("fighting", Fighting, []),
    art!("american_football", AmericanFootball, []),
    art!("ice_hockey", IceHockey, ["hockey", " hc "]),
    art!("basketball", Basketball, []),
    art!("handball", Handball, []),
    art!("floorball", Floorball, []),
    art!("football", Football, [
        "football", "futsal", "goalshow", "uecl", "premier league", "champions league", "generation xg",
    ]),
    Art {
        sport: None,
        hints: &["studio", "studiet", "magasin", "magazine", " wrap", "sport news"],
        drawing: drawing!("studio"),
    },
];

static ANY: Drawing = drawing!("arena");
static SNOOKER: Drawing = drawing!("snooker");

fn snooker(text: &str) -> bool {
    // The Home Nations events share names with golf tournaments.
    let mentions = |words: &[&str]| words.iter().any(|word| text.contains(word));
    text.contains("snooker")
        || (!text.contains("golf")
            && mentions(&[
                "scottish open",
                "english open",
                "welsh open",
                "northern ireland open",
            ])
            && mentions(&[
                "semifinal",
                "semi-final",
                "quarterfinal",
                "quarter-final",
                "best of ",
            ]))
}

fn drawing(sport: Option<Sport>, title: &str, competition: &str) -> &'static Drawing {
    let art = if sport.is_some() {
        ARTS.iter().find(|art| art.sport == sport)
    } else {
        // The spaces let a hint begin or end with one.
        let text = format!(" {title} {competition} ").to_lowercase();
        if snooker(&text) {
            return &SNOOKER;
        }
        let fits = |art: &&Art| art.hints.iter().any(|hint| text.contains(hint));
        ARTS.iter().find(fits)
    };
    art.map_or(&ANY, |art| &art.drawing)
}

fn drawing_of(event: &SportsEvent) -> &'static Drawing {
    let competition = event.competition.unwrap_or_default();
    drawing(event.sport, &event.title, competition)
}

static BOARD: LazyLock<Pixels> = LazyLock::new(|| {
    let square = include_str!("sport_art/darts.svg").replace("-58 0 384 216", "85 -45 280 280");
    super::icons::mask(square.as_bytes(), LINE)
});

// Frame the athlete or equipment in the square, keeping the landscape aspect ratio.
pub(super) fn badge(l: Layout, sport: Sport, edge: f32) -> El {
    // The landscape card crops the rim. Use the same drawing with the
    // board centred and the entire double ring visible on square badges.
    if sport == Sport::Darts {
        return el()
            .size(l.px(edge), l.px(edge))
            .clip_rounded(l.px((edge / 4.).min(28.)))
            .fill(Color::srgb(0x116456))
            .pixels(&BOARD);
    }
    let [x, y, height] = match sport {
        Sport::SkiJumping => [-20., -3., 46.],
        Sport::Basketball | Sport::Tennis | Sport::Cycling => [-23., 0., 36.],
        _ => [-27., 0., 36.],
    };
    let scale = edge / 36.;
    let drawing = drawing(Some(sport), "", "");
    let image = if height * scale > LINE as f32 * 9. / 16. {
        &drawing.card
    } else {
        &drawing.line
    };
    el().size(l.px(edge), l.px(edge))
        .clip_rounded(l.px((edge / 4.).min(28.)))
        .fill(Color::srgb(super::PLATE))
        .child(
            l.rect(
                x * scale,
                y * scale,
                height * scale * 16. / 9.,
                height * scale,
            )
            .pixels(image),
        )
}

/// A dash can split a programme title into two unrecognised sides.
pub(super) fn matchup(event: &SportsEvent) -> Option<&[SportsSide; 2]> {
    event
        .sides
        .as_ref()
        .filter(|sides| event.sport.is_some() || sides.iter().any(|side| side.team.is_some()))
}

pub(super) fn of(event: &SportsEvent, small: bool) -> &'static Pixels {
    let drawing = drawing_of(event);
    if small { &drawing.line } else { &drawing.card }
}

/// Draws what these events need ahead of time, the small ones first. One that is shown
/// before its turn is drawn at once.
pub(crate) fn prepare(events: &[SportsEvent]) {
    let events = events.iter().filter(|event| matchup(event).is_none());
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
        assert_eq!(BOARD.size(), (LINE, LINE));
        let drawings = ARTS.iter().map(|art| (art.sport, &art.drawing));
        for (sport, drawing) in drawings.chain([(None, &ANY), (None, &SNOOKER)]) {
            assert_eq!(drawing.card.size(), (CARD, CARD * 9 / 16), "{sport:?}");
            assert_eq!(drawing.line.size(), (LINE, LINE * 9 / 16), "{sport:?}");
        }
    }

    #[test]
    fn a_title_gives_a_hint_only_when_the_sport_is_not_known() {
        let of = |sport: Sport| {
            let art = ARTS.iter().find(|art| art.sport == Some(sport));
            &art.unwrap().drawing
        };
        let studio = &ARTS.last().unwrap().drawing;
        for (sport, title, expected) in [
            (Some(Sport::IceHockey), "NHL magazine", of(Sport::IceHockey)),
            (Some(Sport::Bandy), "Studio: Bandy", &ANY),
            (None, "World Cup Cortina d'Ampezzo", of(Sport::Sliding)),
            (
                None,
                "Nordisk kombination (D) Längd 5km",
                of(Sport::CrossCountry),
            ),
            (None, "Nordisk kombination Hopp (M)", of(Sport::SkiJumping)),
            (
                None,
                "European Champions League Malta Men",
                of(Sport::Shooting),
            ),
            (
                None,
                "Premier League Boxing Day Highlights",
                of(Sport::Football),
            ),
            (None, "Studio: Vinter", studio),
            (
                None,
                "10 km individuell Gundersen menn",
                of(Sport::CrossCountry),
            ),
            (None, "Hinzenbach", &ANY),
            (None, "Scottish Open - Final Round", &ANY),
            (None, "Golf: Scottish Open Semifinal", &ANY),
            (None, "World Snooker Championship", &SNOOKER),
            (
                Some(Sport::Golf),
                "Scottish Open Semifinal",
                of(Sport::Golf),
            ),
            (None, "Welsh Open quarter-final", &SNOOKER),
        ] {
            assert!(std::ptr::eq(drawing(sport, title, ""), expected), "{title}");
        }
    }
}
