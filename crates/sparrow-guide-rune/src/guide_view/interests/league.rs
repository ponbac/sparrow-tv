//! League identifiers. National flags for domestic competitions and original
//! emblems for leagues played across borders.
use super::*;

pub(super) fn badge(l: Layout, sport: Sport, league: &str) -> El {
    let flag = || el().size(l.px(36.), l.px(24.)).clip_rounded(l.px(4.));
    let band = |x, y, w, h, color| l.rect(x, y, w, h).fill(Color::srgb(color));
    let cross = |x, field, color| {
        flag()
            .fill(Color::srgb(field))
            .child(band(x, 0., 5., 24., color))
            .child(band(0., 9.5, 36., 5., color))
    };
    macro_rules! emblem {
        ($name:literal) => {{
            static ART: std::sync::LazyLock<rune::Pixels> = std::sync::LazyLock::new(|| {
                icons::mask(include_bytes!(concat!($name, ".svg")), 120)
            });
            el().size(l.px(40.), l.px(40.)).pixels(&ART)
        }};
    }
    const WHITE: u32 = 0xffffff;
    match league {
        "Premier League" | "Championship" | "League One" | "FA Cup" | "League Cup" => {
            cross(15.5, WHITE, 0xcf142b)
        }
        "Allsvenskan" | "Svenska cupen" | "SHL" | "HockeyAllsvenskan" | "Hockeyettan" => {
            cross(11., 0x006aa7, 0xfecd00)
        }
        "Superligaen" => cross(10., 0xc8102e, WHITE),
        "Eliteserien" => cross(10., 0xba0c2f, WHITE)
            .child(band(11., 0., 3., 24., 0x00205b))
            .child(band(0., 10.5, 36., 3., 0x00205b)),
        "Eredivisie" => flag()
            .fill(Color::srgb(WHITE))
            .child(band(0., 0., 36., 8., 0xae1c28))
            .child(band(0., 16., 36., 8., 0x21468b)),
        "Pro League" => flag()
            .fill(Color::srgb(0xfdda24))
            .child(band(0., 0., 12., 24., 0x080808))
            .child(band(24., 0., 12., 24., 0xef3340)),
        "Scottish Premiership" => flag()
            .fill(Color::srgb(0x005eb8))
            .child(band(-4., 10., 44., 4., WHITE).rotate(0.588))
            .child(band(-4., 10., 44., 4., WHITE).rotate(-0.588)),
        "Primeira Liga" => flag()
            .fill(Color::srgb(0xda291c))
            .child(band(0., 0., 14., 24., 0x046a38))
            .child(band(9., 7., 10., 10., 0xffd100).radius(l.px(5.)))
            .child(band(11., 9., 6., 6., WHITE).radius(l.px(2.))),
        "Süper Lig" => flag()
            .fill(Color::srgb(0xe30a17))
            .child(band(7., 5., 14., 14., WHITE).radius(l.px(7.)))
            .child(band(11., 6., 12., 12., 0xe30a17).radius(l.px(6.)))
            .child(
                l.icon(&icons::STAR_FILLED, 8., Color::srgb(WHITE))
                    .absolute(l.px(19.), l.px(8.)),
            ),
        "Liiga" => cross(10., WHITE, 0x003580),
        "La Liga" | "La Liga 2" | "Copa del Rey" => flag()
            .fill(Color::srgb(0xc60b1e))
            .child(band(0., 6., 36., 12., 0xffc400)),
        "Bundesliga" | "2. Bundesliga" | "DFB-Pokal" => flag()
            .fill(Color::srgb(0xdd0000))
            .child(band(0., 0., 36., 8., 0x050505))
            .child(band(0., 16., 36., 8., 0xffce00)),
        "Serie A" | "Serie B" | "Coppa Italia" | "Ligue 1" => {
            let first = if league == "Ligue 1" {
                0x002395
            } else {
                0x009246
            };
            flag()
                .fill(Color::srgb(WHITE))
                .child(band(0., 0., 12., 24., first))
                .child(band(24., 0., 12., 24., 0xce2b37))
        }
        "Champions League" => emblem!("champions"),
        "Europa League" => emblem!("europa"),
        "Conference League" => emblem!("conference"),
        "Nations League" => emblem!("nations"),
        "MLS" => emblem!("soccer"),
        "NHL" => emblem!("hockey"),
        _ => sport_art::badge(l, sport, 40.),
    }
}

#[test]
fn competition_marks_are_square() {
    for svg in [
        include_bytes!("champions.svg").as_slice(),
        include_bytes!("conference.svg"),
        include_bytes!("europa.svg"),
        include_bytes!("hockey.svg"),
        include_bytes!("nations.svg"),
        include_bytes!("soccer.svg"),
    ] {
        assert_eq!(icons::mask(svg, 120).size(), (120, 120));
    }
}
