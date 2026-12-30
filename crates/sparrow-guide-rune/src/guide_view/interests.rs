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
const EDGE: f32 = 12.;
const ROW_GAP: f32 = 2.;
/// Space beside each column for the scroll thumb, even when it appears after a resize.
const TRACK: f32 = 12.;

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
    let g = page::canvas(s.layout);
    let gutter = page::gutter(g);
    let width = g.width - 2. * gutter;
    let single = stacked(s.layout);
    let compact = width < 1150.;
    let top = page::HEAD + if compact { 118. } else { 92. };
    let height = (g.height - top - page::GAP).max(0.);
    // Fit whole rows between the section header and the end of the scroll area.
    let room = height - HEADING - 2. * EDGE + ROW_GAP;
    // Narrow columns need room for two name lines and the focus hint.
    let pitch = if single {
        78.
    } else if g.width < 1860. {
        100.
    } else {
        90.
    };
    let visible = (room / pitch).round().max(1.);
    let row_height = (room / visible).clamp(pitch - 4., pitch + 10.) - ROW_GAP;
    let section_width = if single {
        width
    } else {
        (width - 3. * page::GAP) / 4.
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
        let track = if single { 0. } else { TRACK };
        let body = col()
            .w_full()
            .pl(g.px(EDGE))
            .pr(g.px(EDGE + track))
            .py(g.px(EDGE))
            .gap(g.px(ROW_GAP))
            .children(lines)
            .children(
                (teams && (single || rows.len() + 3 <= visible as usize || rows.is_empty()))
                    .then(|| team_tip(g, rows.is_empty(), single)),
            );
        let group = col().radius(g.px(page::RADIUS));
        let show_count =
            name == InterestSection::Others || (!single && rows.len() as f32 > visible);
        let header = heading(g, name, rows.len(), section_width, track, show_count);
        if single {
            group
                .w_full()
                .fill(Color::srgb(CELL))
                .child(header.sticky_top(0.))
                .child(body)
        } else {
            // Keep the other columns in place while browsing a long league or sport list.
            let key = match name {
                InterestSection::Teams => "interests-teams",
                InterestSection::Football => "interests-football",
                InterestSection::IceHockey => "interests-hockey",
                InterestSection::Others => "interests-others",
            };
            column(g, key, [section_width, height], group, header, body)
        }
    });
    let sections = sections
        .absolute(g.px(gutter), g.px(top))
        .size(g.px(width), g.px(height))
        .gap(g.px(page::GAP))
        .children(columns);
    let title = g.text(home::INTERESTS, SAIRA_TITLE, 40., 48., 700.);
    let key = legend(s, g, width);
    let intro = if compact {
        col().gap(g.px(8.)).child(title).child(key)
    } else {
        row()
            .center_y()
            .gap(g.px(24.))
            .child(title)
            .child(
                g.text(
                    text("Choose what appears on Home", "Välj vad som visas på Hem"),
                    SAIRA,
                    24.,
                    32.,
                    500.,
                )
                .color(Color::srgba(DIM))
                .grow(1.),
            )
            .child(key)
    };
    let content = el()
        .w_full()
        .h_full()
        .child(
            navigation::render(s, g, sparrow_tv_guide::home::HomeTab::Interests).absolute(0., 0.),
        )
        .child(
            intro
                .absolute(g.px(gutter), g.px(page::HEAD + 10.))
                .w(g.px(width)),
        );
    let content = if single {
        // The list starts one gutter in. Centre the thumb in the opposite gutter.
        let (sections, marker) = page::scroll_marker(
            g,
            "interests-list",
            sections,
            top,
            EDGE,
            g.width - gutter / 2.,
        );
        content.child(sections).child(marker)
    } else {
        content.child(sections)
    };
    el().key("interests-page")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(Color::srgb(INK))
        .on_backdrop_press(|_: &mut Guide| {})
        .child(g.place(content))
}

/// The scroll position comes from the viewport, including wheel movement
/// and extra height from wrapped rows. The marker stays in the outer inset.
fn column(
    g: Layout,
    key: &'static str,
    [width, height]: [f32; 2],
    group: El,
    header: El,
    body: El,
) -> El {
    let list = scrolling(body, g, key).h(g.px((height - HEADING).max(0.)));
    let (list, indicator) = page::scroll_marker(g, key, list, HEADING, EDGE, width - 10.);
    group
        .w(g.px(width))
        .gradient(Color::srgb(CELL), Color::srgb(PANEL))
        .child(header)
        .child(list)
        .child(indicator)
}

fn legend(s: &Guide, l: Layout, width: f32) -> El {
    let change = if width < 900. {
        text("Sports & leagues", "Sporter och ligor")
    } else {
        match s.form {
            FormFactor::Handheld => text("Tap a sport or league", "Tryck på en sport eller liga"),
            FormFactor::Television => text("OK on a sport or league", "OK på en sport eller liga"),
            FormFactor::Desktop => text("Click a sport or league", "Klicka på en sport eller liga"),
        }
    };
    let tight = width < 656.;
    let size = if tight {
        21.
    } else if width >= 1500. {
        26.
    } else {
        24.
    };
    let caption = |words: Text| {
        l.text(words, SAIRA, size, 32., 600.)
            .color(Color::srgba(SECONDARY))
    };
    let states = [
        (&icons::STAR, Color::srgba(DIM), text("Default", "Standard")),
        (
            &icons::STAR_FILLED,
            Color::srgb(home::STAR),
            text("Following", "Följer"),
        ),
        (&icons::HIDDEN, Color::srgba(DIM), text("Hidden", "Dold")),
    ];
    row()
        .center_y()
        .gap(l.px(if tight { 10. } else { 16. }))
        .children((width >= 578.).then(|| caption(change).mr(l.px(8.))))
        .children(
            states
                .into_iter()
                .enumerate()
                .map(|(i, (icon, color, name))| {
                    row()
                        .center_y()
                        .gap(l.px(8.))
                        .children((i > 0).then(|| {
                            l.icon(&icons::CHEVRON_LEFT, 20., Color::srgba(DIM))
                                .rotate(std::f32::consts::PI)
                        }))
                        .child(l.icon(icon, 24., color))
                        .child(caption(name))
                }),
        )
}

fn team_tip(l: Layout, empty: bool, single: bool) -> El {
    if single && !empty {
        return l
            .text(
                text(
                    "Star teams on Home. Select a team here to unfollow.",
                    "Stjärnmärk lag på Hem. Välj ett lag här för att sluta följa det.",
                ),
                SAIRA,
                23.,
                30.,
                550.,
            )
            .color(Color::srgba(DIM))
            .px(l.px(INSET - EDGE))
            .py(l.px(10.))
            .wrap();
    }
    let title = if empty {
        text("Follow your first team", "Följ ditt första lag")
    } else {
        text("How to add teams", "Så lägger du till lag")
    };
    col()
        .w_full()
        .mt(if empty { 0. } else { l.px(EDGE) })
        .px(l.px(INSET))
        .py(l.px(20.))
        .radius(l.px(12.))
        .fill(Color::srgb(CELL_ELAPSED))
        .gap(l.px(8.))
        .children(empty.then(|| l.icon(&icons::STAR, 48., Color::srgb(home::STAR))))
        .child(l.text(title, SAIRA_TITLE, 30., 36., 700.).wrap())
        .child(
            l.text(
                text(
"Open a match on Home and select the star beside a team. Select it again to unfollow.",
"Öppna en match på Hem och välj stjärnan bredvid ett lag. Välj den igen för att sluta följa.",
),
                SAIRA,
                24.,
                32.,
                500.,
            )
            .color(Color::srgba(DIM))
            .w_full()
            .wrap(),
        )
}

fn scrolling(list: El, l: Layout, key: &'static str) -> El {
    let fade = l.px(if stacked(l) { 24. } else { 38. });
    list.key(key)
        .scroll(ScrollSpec::default())
        .scroll_margin(fade)
        .scroll_fade(ScrollFade::strength(fade).below_sticky())
}

fn heading(
    l: Layout,
    section: InterestSection,
    count: usize,
    width: f32,
    track: f32,
    show_count: bool,
) -> El {
    let name = section.name().get(l.language);
    let title = if show_count {
        format!("{name} ({count})")
    } else {
        name.to_owned()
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
        .pl(l.px(INSET))
        .pr(l.px(INSET + track))
        .gap(l.px(8.))
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0., Color::srgb(tint)), (1., Color::srgb(CELL_ELAPSED))],
        )
        .radius(l.px(page::RADIUS))
        .child(
            l.text(
                title,
                SAIRA_TITLE,
                if width < 388. { 26. } else { 30. },
                38.,
                700.,
            )
            .grow(1.)
            .shrink()
            .truncate(),
        )
        .children((count > 0).then(|| {
            l.text(
                if width < 420. {
                    text("Today", "Idag")
                } else {
                    text("Events today", "Sändningar idag")
                },
                SAIRA,
                23.,
                30.,
                600.,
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
    let quiet = if focused { ink } else { Color::srgba(DIM) };
    let (icon, tint, state) = match interest {
        Some(Interest::Follow) => (
            &icons::STAR_FILLED,
            Color::srgb(home::STAR),
            text("followed", "följs"),
        ),
        Some(Interest::Hide) => (&icons::HIDDEN, quiet, text("hidden", "dold")),
        None if matches!(item, InterestRow::Team(_)) => {
            (&icons::STAR, quiet, text("not followed", "följs inte"))
        }
        None if inherited.is_some() => (
            &icons::HIDDEN,
            quiet,
            text("hidden with its sport", "sporten är dold"),
        ),
        None => (&icons::STAR, quiet, text("default", "standard")),
    };
    let hidden = interest == Some(Interest::Hide) || (interest.is_none() && inherited.is_some());
    let all = matches!(
        item,
        InterestRow::Topic(Topic::Sport(Sport::Football | Sport::IceHockey))
    );
    let name = if all {
        &say!(
            l.language,
            "All {}",
            "All {}",
            item.name(l.language).to_lowercase()
        )
    } else {
        item.name(l.language)
    };
    let single = stacked(s.layout);
    let narrow = !single && l.width < 1700.;
    let size = 40.;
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
            InterestChange::Team { follow: false, .. } => text("unfollow", "sluta följa"),
            InterestChange::Topic {
                interest: Some(Interest::Hide),
                ..
            } => text("hide", "dölja"),
            InterestChange::Topic { interest: None, .. } if inherited.is_some() => {
                text("use sport setting", "använda sportens val")
            }
            InterestChange::Topic { interest: None, .. } => text("restore", "återställa"),
            _ => text("follow", "följa"),
        };
        let action = action.get(l.language);
        Some(say!(
            l.language,
            "{key} to {action}",
            "{key} för att {action}"
        ))
    } else if hidden {
        let hidden = if interest.is_none() {
            text("Sport hidden", "Sporten är dold")
        } else {
            text("Hidden", "Dold")
        };
        Some(hidden.get(l.language).to_owned())
    } else {
        None
    };
    let label = col()
        .grow(1.)
        .shrink()
        .child(
            l.text(
                name.to_owned(),
                if narrow { SAIRA_TITLE } else { SAIRA },
                if narrow { 25. } else { 26. },
                30.,
                if all { 750. } else { 600. },
            )
            .color(if hidden { quiet } else { ink })
            .w_full()
            .wrap_anywhere()
            .max_lines(2),
        )
        .children(hint.map(|text| {
            l.text(
                text,
                if narrow { SAIRA_TITLE } else { SAIRA },
                22.,
                26.,
                600.,
            )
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
        .label(format!("{name}, {}", state.get(l.language)))
        .w_full()
        .min_h(l.px(height))
        .py(l.px(4.))
        .px(l.px(INSET - EDGE))
        .gap(l.px(if narrow { 8. } else { 12. }))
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
        .child(
            row()
                .min_w(l.px(if narrow { 30. } else { 38. }))
                .justify_end()
                .child(
                    l.text(today.to_string(), SAIRA, 24., 32., 600.)
                        .color(if focused {
                            ink
                        } else if hidden || today == 0 {
                            Color::srgba(MUTE)
                        } else {
                            Color::srgba(SECONDARY)
                        }),
                ),
        );
    if focused {
        line.fill(Color::srgb(ACCENT))
    } else if all {
        line.border_sides([0., 0., l.px(2.), 0.], Color::srgb(TEXT).alpha(0.20))
            .control_hover()
    } else {
        line.control_hover()
    }
}
