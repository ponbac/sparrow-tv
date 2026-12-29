//! The Interests page: what to put first on Home, and what to leave out.

use super::{home, layout::BAND_TOP, *};
use rune::{Color, ScrollSpec, Tx, col, el, row};
use sparrow_core::{Interest, Sport};
use sparrow_guide_session::FormFactor;
use sparrow_tv_guide::{
    home::Topic,
    interests::{EventsToday, InterestPlace, InterestRow, InterestSection, Interests},
};

pub(crate) const LIST: &str = "interests-list";
const TITLE: f32 = 64.;
const HEADING: f32 = 46.;
const ROW: f32 = 60.;
const ROW_GAP: f32 = 4.;
/// The words at the bottom need up to three lines on a phone.
const FOOTER: [f32; 2] = [72., 104.];
/// The room for the mark before a name.
const MARK: f32 = 56.;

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
    let foot = FOOTER[usize::from(stacked(s.layout))];
    let sections = if stacked(s.layout) {
        col()
    } else {
        row().items_start().gap(g.px(home::GAP))
    };
    let sections = sections
        .key(LIST)
        .absolute(g.px(gutter), g.px(top))
        .size(g.px(width), g.px(g.height - top - foot))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_margin(g.px(HEADING))
        .scroll_edge_fade(g.px(22.));
    let today = EventsToday::new(&s.home.state);
    let columns = page.sections().map(|(name, rows)| {
        let rows = section(s, g, page, name, rows, &today);
        if stacked(s.layout) {
            rows.w_full()
        } else {
            rows.w(g.px((width - 3. * home::GAP) / 4.))
        }
    });
    let footer = g
        .rect(gutter + 18., g.height - foot, width - 36., foot)
        .center_y()
        .child(
            g.text(explained(s, page.row()), SAIRA, 21., 28., 500.)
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
                .absolute(g.px(gutter + 18.), g.px(home::HEAD)),
        )
        .child(sections.children(columns))
        .child(footer);
    el().key("interests-page")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(Color::srgb(INK))
        .on_backdrop_press(|_: &mut Guide| {})
        .child(g.place(content))
}

fn section(
    s: &Guide,
    l: Layout,
    page: &Interests,
    section: InterestSection,
    rows: &[InterestRow],
    today: &EventsToday,
) -> El {
    let lines = rows.iter().enumerate().map(|(index, row)| {
        let place = (section as usize, index);
        line(s, l, page, place, row, row.events_today(today))
    });
    let none = (section == InterestSection::Teams && rows.is_empty()).then(|| {
        l.text(
            "Choose a match on Home to follow a team.",
            SAIRA,
            21.,
            28.,
            500.,
        )
        .color(Color::srgba(MUTE))
        .wrap()
        .px(l.px(18.))
    });
    col()
        .gap(l.px(ROW_GAP))
        .pb(l.px(BAND_TOP))
        .child(
            row()
                .w_full()
                .h(l.px(HEADING - ROW_GAP))
                .px(l.px(18.))
                .justify_between()
                .child(
                    l.text(section.name(), SAIRA, 23., 30., 600.)
                        .color(Color::srgba(DIM)),
                )
                .children((!rows.is_empty()).then(|| {
                    l.text("Today", SAIRA, 19., 30., 500.)
                        .color(Color::srgba(MUTE))
                })),
        )
        .children(lines)
        .children(none)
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
    let (mark, state) = match interest {
        Some(Interest::Follow) => {
            let gold = Color::srgb(if focused { ON_ACCENT } else { home::STAR });
            (Some((&icons::STAR_FILLED, gold)), "followed")
        }
        Some(Interest::Hide) => (Some((&icons::HIDDEN, quiet)), "hidden"),
        None if with_sport => (None, "hidden with its sport"),
        None => (None, "not chosen"),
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
    let line = row()
        .key(row_key(place))
        .role("button")
        .label(format!("{name}, {state}"))
        .w_full()
        .h(l.px(ROW))
        .pr(l.px(18.))
        .radius(l.px(12.))
        .center_y()
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_interest(place, tx))
        .child(
            el().size(l.px(MARK), l.px(ROW))
                .center()
                .children(mark.map(|(icon, colour)| l.icon(icon, 23., colour))),
        )
        .child(text)
        .children((today > 0).then(|| {
            l.text(today.to_string(), SAIRA, 21., 28., 500.)
                .color(quiet)
        }));
    if focused {
        line.fill(Color::srgb(ACCENT))
    } else {
        line.control_hover()
    }
}

/// What the choice for a row means, and what a press does to it.
fn explained(s: &Guide, row: &InterestRow) -> String {
    let press = match (s.layout.focus_visible, s.form) {
        (true, FormFactor::Television) => "Press OK",
        (true, _) => "Press Enter",
        // It is about the row that was pressed last.
        (false, _) => "Press again",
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
        (None, None) if !s.layout.focus_visible => {
            "Press a sport or a league to follow it, and again to hide it.".into()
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
