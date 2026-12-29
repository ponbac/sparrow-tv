//! The Interests page: what to put first on Home, and what to leave out.

use super::{home, *};
use rune::{Color, ScrollFade, ScrollSpec, Tx, col, el, row};
use sparrow_core::{Interest, Sport, SportsTeam};
use sparrow_guide_session::FormFactor;
use sparrow_tv_guide::{
    home::Topic,
    interests::{
        EventsToday, InterestChange, InterestPlace, InterestRow, InterestSection, Interests,
    },
};

mod league;

const HEADING: f32 = 68.;
const INSET: f32 = 20.;
const EDGE: f32 = 8.;
const ROW_GAP: f32 = 2.;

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
    let single = stacked(s.layout);
    let compact = width < 1150.;
    let top = home::HEAD + if compact { 118. } else { 92. };
    let height = (g.height - top - home::GAP).max(0.);
    // Fit whole rows between the section header and the end of the scroll area.
    let room = height - HEADING - 2. * EDGE + ROW_GAP;
    let pitch = if single { 78. } else { 90. };
    let visible = (room / pitch).round().max(1.);
    let row_height = (room / visible).clamp(pitch - 4., pitch + 10.) - ROW_GAP;
    let section_width = if single {
        width
    } else {
        (width - 3. * home::GAP) / 4.
    };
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
                row_height,
            )
        });
        let teams = name == InterestSection::Teams;
        let body = col()
            .w_full()
            .px(g.px(EDGE))
            .py(g.px(EDGE))
            .gap(g.px(ROW_GAP))
            .children(lines)
            .children(
                (teams && (!single || rows.is_empty())).then(|| team_tip(g, rows.is_empty())),
            );
        let group = col().fill(Color::srgb(CELL)).radius(g.px(home::RADIUS));
        let header = heading(
            g,
            name,
            rows.len(),
            section_width,
            !single && rows.len() as f32 > visible,
        );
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
            group
                .w(g.px(section_width))
                .child(header)
                .child(scrolling(body, g, key).max_h(g.px((height - HEADING).max(0.))))
        }
    });
    let sections = sections
        .absolute(g.px(gutter), g.px(top))
        .size(g.px(width), g.px(height))
        .gap(g.px(home::GAP))
        .children(columns);
    let title = g.text("Interests", SAIRA_TITLE, 40., 48., 700.);
    let key = legend(s, g, width);
    let intro = if compact {
        col().gap(g.px(8.)).child(title).child(key)
    } else {
        row()
            .center_y()
            .gap(g.px(24.))
            .child(title)
            .child(
                g.text("Choose what appears on Home", SAIRA, 24., 32., 500.)
                    .color(Color::srgba(DIM))
                    .grow(1.),
            )
            .child(key)
    };
    let content = el()
        .w_full()
        .h_full()
        .child(home::toolbar(s, g).absolute(0., 0.))
        .child(
            intro
                .absolute(g.px(gutter), g.px(home::HEAD + 10.))
                .w(g.px(width)),
        )
        .child(sections);
    el().key("interests-page")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(Color::srgb(INK))
        .on_backdrop_press(|_: &mut Guide| {})
        .child(g.place(content))
}

fn legend(s: &Guide, l: Layout, width: f32) -> El {
    let change = match s.form {
        FormFactor::Handheld => "Tap to change",
        FormFactor::Television => "OK to change",
        FormFactor::Desktop => "Click to change",
    };
    let caption = |text| l.text(text, SAIRA, 22., 30., 550.).color(Color::srgba(DIM));
    let states = [
        (&icons::STAR, Color::srgba(DIM), "Default"),
        (&icons::STAR_FILLED, Color::srgb(home::STAR), "Following"),
        (&icons::HIDDEN, Color::srgba(DIM), "Hidden"),
    ];
    row()
        .center_y()
        .gap(l.px(if width < 600. { 16. } else { 24. }))
        .children((width >= 558.).then(|| caption(change)))
        .children(states.map(|(icon, color, name)| {
            row()
                .center_y()
                .gap(l.px(8.))
                .child(l.icon(icon, 24., color))
                .child(caption(name))
        }))
}

fn team_tip(l: Layout, empty: bool) -> El {
    let title = if empty {
        "Follow your first team"
    } else {
        "Add teams from Home"
    };
    col()
        .w_full()
        .px(l.px(INSET - EDGE))
        .py(l.px(22.))
        .gap(l.px(8.))
        .children(empty.then(|| l.icon(&icons::STAR_FILLED, 60., Color::srgb(home::STAR))))
        .child(l.text(title, SAIRA, 26., 34., 650.).wrap())
        .child(
            l.text(
                "Open a match on Home. Select the star beside a team to put its matches first.",
                SAIRA,
                22.,
                32.,
                500.,
            )
            .color(Color::srgba(DIM))
            .w_full()
            .wrap(),
        )
}

fn scrolling(list: El, l: Layout, key: &'static str) -> El {
    let fade = l.px(28.);
    list.key(key)
        .scroll(ScrollSpec::default())
        .scroll_margin(fade)
        .scroll_fade(ScrollFade::strength(fade).below_sticky())
}

fn heading(l: Layout, section: InterestSection, count: usize, width: f32, overflow: bool) -> El {
    let title = if overflow {
        format!("{} ({count})", section.name())
    } else {
        section.name().to_owned()
    };
    let tint = match section {
        InterestSection::Teams => 0x493648,
        InterestSection::Football => 0x174440,
        InterestSection::IceHockey => 0x213f61,
        InterestSection::Others => 0x403667,
    };
    row()
        .w_full()
        .h(l.px(HEADING))
        .center_y()
        .px(l.px(INSET))
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0., Color::srgb(tint)), (1., Color::srgb(CELL_ELAPSED))],
        )
        .radius(l.px(home::RADIUS))
        .child(
            l.text(
                title,
                SAIRA_TITLE,
                if width < 388. { 26. } else { 30. },
                38.,
                700.,
            )
            .grow(1.),
        )
        .children((count > 0).then(|| {
            l.text(
                if width < 360. {
                    "Today"
                } else {
                    "Events today"
                },
                SAIRA,
                21.,
                28.,
                550.,
            )
            .color(Color::srgba(DIM))
        }))
}

fn line(
    s: &Guide,
    l: Layout,
    page: &Interests,
    place: InterestPlace,
    item: &InterestRow,
    today: usize,
    height: f32,
) -> El {
    let taste = s.home.state.taste();
    let interest = item.interest(taste);
    let inherited = item.hidden_sport(taste);
    let focused = s.layout.focus_visible && !page.on_tabs() && page.place() == place;
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let quiet = Color::srgba(if focused { ON_ACCENT_DIM } else { MUTE });
    let (icon, tint, state) = match interest {
        Some(Interest::Follow) => (&icons::STAR_FILLED, Color::srgb(home::STAR), "followed"),
        Some(Interest::Hide) => (&icons::HIDDEN, quiet, "hidden"),
        None if inherited.is_some() => (&icons::HIDDEN, quiet, "hidden with its sport"),
        None => (&icons::STAR, quiet, "default"),
    };
    let hidden = interest == Some(Interest::Hide) || (interest.is_none() && inherited.is_some());
    let all = matches!(
        item,
        InterestRow::Topic(Topic::Sport(Sport::Football | Sport::IceHockey))
    );
    let name = if all {
        &format!("All {}", item.name().to_lowercase())
    } else {
        item.name()
    };
    let single = stacked(s.layout);
    let team = matches!(item, InterestRow::Team(_));
    let size = if team && !single { 56. } else { 40. };
    let art = match item {
        InterestRow::Team(_) => home::team_badge(
            l,
            team_crest(item).and_then(|crest| s.icons.at(crest)),
            size,
        ),
        InterestRow::Topic(Topic::Sport(sport)) => sport_art::badge(l, *sport, size),
        InterestRow::Topic(Topic::League(sport, league)) => league::badge(l, *sport, league),
    };
    let hint = if focused {
        let key = if s.form == FormFactor::Television {
            "OK"
        } else {
            "Enter"
        };
        let action = match page.activate(taste) {
            InterestChange::Team { follow: false, .. } => "unfollow",
            InterestChange::Topic {
                interest: Some(Interest::Hide),
                ..
            } => "hide",
            InterestChange::Topic { interest: None, .. } if inherited.is_some() => {
                "use sport setting"
            }
            InterestChange::Topic { interest: None, .. } => "restore",
            _ => "follow",
        };
        Some(format!("{key} to {action}"))
    } else if hidden {
        Some(
            if interest.is_none() {
                "Sport hidden"
            } else {
                "Hidden"
            }
            .into(),
        )
    } else {
        None
    };
    let label = col()
        .grow(1.)
        .shrink()
        .child(
            l.text(name, SAIRA, 25., 27., if all { 750. } else { 600. })
                .color(if hidden { quiet } else { ink })
                .w_full()
                .wrap_anywhere()
                .max_lines(2),
        )
        .children(hint.map(|text| {
            l.text(text, SAIRA, 20., 22., 550.)
                .color(quiet)
                .w_full()
                .max_lines(2)
        }));
    let mut mark = el()
        .size(l.px(36.), l.px(36.))
        .center()
        .child(l.icon(icon, 26., tint));
    if focused && interest == Some(Interest::Follow) {
        mark = mark.fill(Color::srgb(ON_ACCENT)).radius(l.px(18.));
    }
    let line = row()
        .key(row_key(place))
        .role("button")
        .label(format!("{name}, {state}"))
        .w_full()
        .min_h(l.px(height))
        .py(l.px(4.))
        .px(l.px(INSET - EDGE))
        .gap(l.px(12.))
        .radius(l.px(12.))
        .center_y()
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_interest(place, tx))
        .child(
            el().size(l.px(size), l.px(size))
                .center()
                .child(art)
                .opacity(if hidden { 0.45 } else { 1. }),
        )
        .child(label)
        .child(mark)
        .child(row().w(l.px(38.)).justify_end().child(
            l.text(today.to_string(), SAIRA, 24., 32., 600.).color(
                if focused || hidden || today == 0 {
                    quiet
                } else {
                    Color::srgba(DIM)
                },
            ),
        ));
    if focused {
        line.fill(Color::srgb(ACCENT))
    } else {
        line.control_hover()
    }
}
