//! The Interests page: what to put first on Home, and what to leave out.

use super::{home, *};
use rune::{Color, ScrollFade, ScrollSpec, Tx, col, el, row};
use sparrow_core::{Interest, Sport, SportsTeam};
use sparrow_guide_session::FormFactor;
use sparrow_tv_guide::{
    home::Topic,
    interests::{EventsToday, InterestPlace, InterestRow, InterestSection, Interests},
};

const TITLE: f32 = 72.;
const HEADING: f32 = 58.;
const ROW: f32 = 54.;
const INSET: f32 = 16.;
const FOOTER: [f32; 2] = [72., 96.];

fn team_crest(row: &InterestRow) -> Option<&str> {
    let InterestRow::Team(name) = row else {
        return None;
    };
    Some(SportsTeam::from_saved_name(name)?.crest())
}

pub(crate) fn crests(page: &Interests) -> impl Iterator<Item = &str> {
    page.sections()
        .flat_map(|(_, rows)| rows.iter().filter_map(team_crest))
}

pub(crate) fn row_key((section, row): InterestPlace) -> String {
    format!("interest-{section}-{row}")
}

/// Whether the page has room only for one column.
pub(crate) fn stacked(l: Layout) -> bool {
    home::columns(l) < 3
}

pub(super) fn render(s: &Guide, page: &Interests) -> El {
    let g = home::canvas(s.layout);
    let gutter = home::gutter(g);
    let width = g.width - 2. * gutter;
    let top = home::HEAD + TITLE;
    let single = stacked(s.layout);
    let foot = FOOTER[usize::from(single)];
    let height = (g.height - top - foot).max(0.);
    let sections = if single {
        scrolling(col(), g, "interests-list")
    } else {
        row().items_start()
    };
    let today = EventsToday::new(&s.home.state);
    let columns = page.sections().map(|(name, rows)| {
        let lines = rows.iter().enumerate().map(|(index, item)| {
            line(
                s,
                g,
                page,
                (name as usize, index),
                item,
                item.events_today(&today),
            )
        });
        let none = rows.is_empty().then(|| {
            g.text(
                "Choose a match on Home and select the star beside a team to follow it.",
                SAIRA,
                22.,
                30.,
                500.,
            )
            .color(Color::srgba(DIM))
            .w_full()
            .wrap()
            .px(g.px(INSET))
            .py(g.px(12.))
        });
        let body = col().w_full().gap(g.px(2.)).children(lines).children(none);
        let mut group = col()
            .fill(Color::srgb(CELL))
            .radius(g.px(home::RADIUS))
            .pb(g.px(8.));
        let header = heading(g, name, !rows.is_empty());
        if single {
            group.w_full().child(header.sticky_top(0.)).child(body)
        } else {
            // Keep the other columns in place while browsing a long league or sport list.
            let key = match name {
                InterestSection::Teams => "interests-teams",
                InterestSection::Football => "interests-football",
                InterestSection::IceHockey => "interests-hockey",
                InterestSection::Others => "interests-others",
            };
            group = group.w(g.px((width - 3. * home::GAP) / 4.));
            group
                .child(header)
                .child(scrolling(body, g, key).max_h(g.px((height - HEADING - 8.).max(0.))))
        }
    });
    let sections = sections
        .absolute(g.px(gutter), g.px(top))
        .size(g.px(width), g.px(height))
        .gap(g.px(home::GAP))
        .children(columns);
    let hint = if page.on_tabs() || !s.layout.focus_visible {
        let verb = if page.on_tabs() {
            "Select"
        } else if s.form == FormFactor::Handheld {
            "Tap"
        } else {
            "Click"
        };
        format!(
            "{verb} a team to follow or unfollow. For sports and leagues, cycle through Follow, Hide and Default."
        )
    } else {
        explained(s, page.row())
    };
    let footer = g
        .rect(gutter, g.height - foot, width, foot)
        .center_y()
        .child(g.rect(0., 0., width, 1.).fill(Color::srgba(FAINT)))
        .child(
            g.text(hint, SAIRA, 22., 28., 500.)
                .color(Color::srgba(DIM))
                .w_full()
                .wrap(),
        );
    let content = el()
        .w_full()
        .h_full()
        .child(home::toolbar(s, g).absolute(0., 0.))
        .child(
            g.text("Interests", SAIRA_TITLE, 40., 46., 700.)
                .absolute(g.px(gutter), g.px(home::HEAD + 6.)),
        )
        .child(sections)
        .child(footer);
    el().key("interests-page")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(Color::srgb(INK))
        .on_backdrop_press(|_: &mut Guide| {})
        .child(g.place(content))
}

fn scrolling(list: El, l: Layout, key: &'static str) -> El {
    let fade = l.px(16.);
    list.key(key)
        .scroll(ScrollSpec::default())
        .scroll_margin(fade)
        .scroll_fade(ScrollFade::strength(fade).below_sticky())
}

fn heading(l: Layout, section: InterestSection, populated: bool) -> El {
    let mark = match section {
        InterestSection::Teams => l.icon(&icons::STAR_FILLED, 26., Color::srgb(home::STAR)),
        InterestSection::Football => sport_badge(l, Sport::Football),
        InterestSection::IceHockey => sport_badge(l, Sport::IceHockey),
        InterestSection::Others => l.icon(&icons::NOW, 26., Color::srgb(ACCENT)),
    };
    row()
        .w_full()
        .h(l.px(HEADING))
        .center_y()
        .px(l.px(INSET))
        .gap(l.px(12.))
        .fill(Color::srgb(CELL_ELAPSED))
        .radius(l.px(home::RADIUS))
        .child(el().size(l.px(36.), l.px(36.)).center().child(mark))
        .child(l.text(section.name(), SAIRA, 26., 34., 650.).grow(1.))
        .children(populated.then(|| {
            l.text("Today", SAIRA, 21., 28., 550.)
                .color(Color::srgba(DIM))
        }))
}

// Frame the athlete or equipment in the square, keeping the landscape aspect ratio.
fn sport_badge(l: Layout, sport: Sport) -> El {
    let [x, y, height] = match sport {
        Sport::SkiJumping => [-20., -3., 46.],
        Sport::Basketball | Sport::Tennis | Sport::Cycling => [-23., 0., 36.],
        _ => [-27., 0., 36.],
    };
    el().size(l.px(36.), l.px(36.))
        .clip_rounded(l.px(10.))
        .fill(Color::srgb(PLATE))
        .child(
            l.rect(x, y, height * 16. / 9., height)
                .pixels(sport_art::thumbnail(sport)),
        )
}

fn line(
    s: &Guide,
    l: Layout,
    page: &Interests,
    place: InterestPlace,
    interest_row: &InterestRow,
    today: usize,
) -> El {
    let taste = s.home.state.taste();
    let interest = interest_row.interest(taste);
    let with_sport = interest.is_none() && interest_row.hidden_sport(taste).is_some();
    let focused = s.layout.focus_visible && !page.on_tabs() && page.place() == place;
    let hidden = interest == Some(Interest::Hide);
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let quiet = Color::srgba(if focused { ON_ACCENT_DIM } else { MUTE });
    let (icon, tint, state) = match interest {
        Some(Interest::Follow) => {
            let gold = Color::srgb(if focused { ON_ACCENT } else { home::STAR });
            (&icons::STAR_FILLED, gold, "followed")
        }
        Some(Interest::Hide) => (&icons::HIDDEN, quiet, "hidden"),
        None if with_sport => (&icons::HIDDEN, quiet, "hidden with its sport"),
        None => (&icons::STAR, quiet, "not chosen"),
    };
    let name = match interest_row {
        InterestRow::Topic(Topic::Sport(sport @ (Sport::Football | Sport::IceHockey))) => {
            &format!("All {}", sport.name().to_lowercase())
        }
        row => row.name(),
    };
    let mut text = l
        .text(name, SAIRA, 24., 32., 600.)
        .color(if hidden || with_sport { quiet } else { ink })
        .grow(1.)
        .shrink()
        .truncate();
    if hidden {
        text = text.strike(0, name.len(), None);
    }
    let art = match interest_row {
        InterestRow::Team(_) => Some(home::team_badge(
            l,
            team_crest(interest_row).and_then(|crest| s.icons.at(crest)),
            36.,
        )),
        InterestRow::Topic(Topic::Sport(sport)) if place.0 == InterestSection::Others as usize => {
            Some(sport_badge(l, *sport))
        }
        InterestRow::Topic(_) => None,
    };
    let line = row()
        .key(row_key(place))
        .role("button")
        .label(format!("{name}, {state}"))
        .w_full()
        .h(l.px(if stacked(s.layout) { 60. } else { ROW }))
        .px(l.px(INSET))
        .gap(l.px(12.))
        .radius(l.px(12.))
        .center_y()
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_interest(place, tx))
        .children(art)
        .child(text)
        .child(l.icon(icon, 22., tint))
        .child(
            row().w(l.px(38.)).justify_end().child(
                l.text(
                    if today > 0 {
                        today.to_string()
                    } else {
                        "–".into()
                    },
                    SAIRA,
                    22.,
                    28.,
                    550.,
                )
                .color(if focused || hidden || with_sport || today == 0 {
                    quiet
                } else {
                    Color::srgba(DIM)
                }),
            ),
        );
    if focused {
        line.fill(Color::srgb(ACCENT))
    } else {
        line.control_hover()
    }
}

/// What the choice for a row means, and what a press does to it.
fn explained(s: &Guide, row: &InterestRow) -> String {
    let press = if s.form == FormFactor::Television {
        "Press OK"
    } else {
        "Press Enter"
    };
    let name = match row {
        InterestRow::Topic(Topic::Sport(sport)) => &sport.name().to_lowercase(),
        row => row.name(),
    };
    let taste = s.home.state.taste();
    let interest = row.interest(taste);
    if let InterestRow::Team(_) = row {
        return match interest {
            None => format!("{name} is not followed. {press} to follow it again."),
            Some(_) => {
                format!("The matches of {name} come first on Home. {press} to stop following.")
            }
        };
    }
    let sport = row.hidden_sport(taste);
    let sport = sport.map(|sport| sport.name().to_lowercase());
    match (interest, sport) {
        (None, Some(sport)) => {
            format!("Home leaves out {sport}, and {name} with it. {press} to follow {name}.")
        }
        (None, None) => format!("Home shows the biggest events in {name}. {press} to follow it."),
        (Some(Interest::Follow), _) => {
            format!("Home shows more of {name}, and puts it higher. {press} to hide it.")
        }
        (Some(Interest::Hide), Some(sport)) => format!(
            "Home leaves out {name}, except for what you follow. {press} to treat it like the rest of {sport}."
        ),
        (Some(Interest::Hide), None) => format!(
            "Home leaves out {name}, except for what you follow. The Guide and Search still have it. {press} to bring it back."
        ),
    }
}
