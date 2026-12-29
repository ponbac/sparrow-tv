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
        "Premier League" | "Championship" | "FA Cup" | "League Cup" => cross(15.5, WHITE, 0xcf142b),
        "Allsvenskan" | "Svenska cupen" | "SHL" | "HockeyAllsvenskan" | "Hockeyettan" => {
            cross(11., 0x006aa7, 0xfecd00)
        }
        "Liiga" => cross(10., WHITE, 0x003580),
        "La Liga" | "Copa del Rey" => flag()
            .fill(Color::srgb(0xc60b1e))
            .child(band(0., 6., 36., 12., 0xffc400)),
        "Bundesliga" | "2. Bundesliga" | "DFB-Pokal" => flag()
            .fill(Color::srgb(0xdd0000))
            .child(band(0., 0., 36., 8., 0x050505))
            .child(band(0., 16., 36., 8., 0xffce00)),
        "Serie A" | "Coppa Italia" | "Ligue 1" => {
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
        "NHL" => emblem!("hockey"),
        _ => sport_art::badge(l, sport, 40.),
    }
}
