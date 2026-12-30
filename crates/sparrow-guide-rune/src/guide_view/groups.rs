use super::*;
use rune::{Color, Key, Tx};
use sparrow_tv_guide::{
    PageStatus,
    group_chooser::{GroupChooserFocus as Focus, GroupChooserIntent as Intent, Step},
    guide_screen::GuideScreen,
};

/// Names one control of a group's row. The key follows the group, so a press that began
/// before the rows moved still acts on the group it began on.
pub(crate) fn key(control: &str, name: &str) -> String {
    // Rune reads a slash as a path between keys.
    let name = name.replace('%', "%25").replace('/', "%2F");
    format!("group-{control}-{name}")
}

pub(crate) fn row_key(screen: &GuideScreen, row: usize) -> String {
    let group = screen
        .group_chooser()
        .and_then(|chooser| chooser.matches().get(row.checked_sub(1)?))
        .map(|index| screen.group_roster()[*index].name());
    group.map_or_else(|| "group-all".into(), |name| key("row", name))
}

fn button(rect: El, focus: Focus, selected: bool, base: u32) -> El {
    let mut button = rect.on_press(move |s: &mut Guide, tx: &mut Tx| {
        tx.blur();
        s.choose(Intent::Activate(focus), tx);
    });
    if selected {
        button = button.fill(Color::srgb(ACCENT));
    } else {
        button = button.fill(Color::srgb(base)).control_hover();
    }
    button.pressable()
}

fn filter(s: &Guide, l: Layout) -> El {
    l.text_field(&s.band.filter, text("Find a group", "Sök grupp"), 21., 28.)
        .input_mode(rune::InputMode::Search)
        .key("group-filter")
        .grow(1.)
        .shrink()
        .on_edit(|s: &mut Guide| &mut s.band.filter)
        .on_focus_change(|s: &mut Guide, on, tx| {
            if on {
                s.choose(Intent::Activate(Focus::Filter), tx);
            }
        })
        .on_input_change(Guide::filter_changed)
        .on_key_preview(|s: &mut Guide, event, tx| match event.key {
            Key::Enter | Key::Escape if !tx.key_repeat() => {
                tx.blur();
                true
            }
            Key::Up | Key::Down => {
                tx.blur();
                s.key(event, tx)
            }
            _ => false,
        })
}

pub(super) fn render(s: &Guide, l: Layout) -> El {
    let screen = &s.screen;
    let Some(chooser) = screen.group_chooser() else {
        return rune::el();
    };
    let focus = chooser.focus();
    let w = l.sheet_width();
    // Room for the title beside Reset order, and for names beside the arrows.
    let narrow = w < 490.;
    let dim = Color::srgba(DIM);
    let ink = |target| Color::srgb(if focus == target { ON_ACCENT } else { TEXT });
    let pill = |rect: El, target, label: Text| {
        button(rect, target, focus == target, PLATE)
            .radius(l.px(22.))
            .center()
            .child(l.text(label, SAIRA, 18., 24., 600.).color(ink(target)))
    };
    let arrow = |rect: El, step, row, name: &str| {
        let target = Focus::Move(step, row);
        let focused = focus == target;
        let (control, way, icon) = match step {
            Step::Up => ("up", text("up", "upp"), &icons::CHEVRON_UP),
            Step::Down => ("down", text("down", "ner"), &icons::CHEVRON_DOWN),
        };
        let (group, way) = (group_name(name, l.language), way.get(l.language));
        let rect = rect.label(say!(
            l.language,
            "Move {group} {way}",
            "Flytta {group} {way}"
        ));
        let (rect, color) = if chooser.neighbour(step, row).is_some() {
            (button(rect, target, focused, PLATE), ink(target))
        } else if focused {
            (
                rect.fill(Color::srgb(ACCENT)),
                Color::srgba(ON_ACCENT << 8 | 0x66),
            )
        } else {
            (rect, Color::srgba(TEXT << 8 | 0x38))
        };
        rect.key(key(control, name))
            .radius(l.px(22.))
            .center()
            .child(l.icon(icon, 22., color))
    };
    let restore = screen.group_chooser_can_show_all();
    let fw = w - 60. - if restore { 248. } else { 136. };
    let counts = screen.group_roster_counts();
    let mut tally = say!(l.language, "{} shown", "{} visas", counts.shown);
    match counts.hidden {
        0 => {}
        1 => tally += text("\n1 hidden", "\n1 dold").get(l.language),
        hidden => tally += &say!(l.language, "\n{hidden} hidden", "\n{hidden} dolda"),
    }
    let active = focus == Focus::Filter;
    let mut sheet = l
        .rect(l.width - w, 0., w, l.height)
        .key("group-sheet")
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .on_backdrop_press(|_: &mut Guide| {})
        .child(
            l.rect(30., 30., w - 130., 48.).child(
                l.text(
                    if narrow {
                        text("Groups", "Grupper")
                    } else {
                        text("Channel groups", "Kanalgrupper")
                    },
                    SAIRA_TITLE,
                    40.,
                    42.,
                    700.,
                )
                .key("group-title"),
            ),
        )
        .child(
            l.rect(30., 81., w - 130., 28.).child(
                l.text(
                    text(
                        "Pick a group to watch, order them with the arrows, or hide the rest.",
                        "Välj en grupp att titta på, ordna dem med pilarna eller dölj resten.",
                    ),
                    SAIRA,
                    17.,
                    24.,
                    400.,
                )
                .truncate()
                .color(dim),
            ),
        )
        .child(
            button(
                l.rect(w - 78., 30., 48., 48.)
                    .label(text("Close groups", "Stäng grupper").get(l.language)),
                Focus::Close,
                focus == Focus::Close,
                PLATE,
            )
            .key("chooser-Close")
            .radius(l.px(24.))
            .center()
            .child(l.icon(&icons::CLOSE, 22., ink(Focus::Close))),
        )
        .child(
            l.rect(30., 116., fw, 56.)
                .pressable()
                .cursor(rune::Cursor::Text)
                .hover_border(Color::srgba(HOVER_EDGE))
                .radius(l.px(28.))
                .fill(Color::srgb(INK))
                .border(
                    l.px(if active { 3. } else { 2. }),
                    if active {
                        Color::srgb(ACCENT)
                    } else {
                        Color::srgba(FAINT)
                    },
                )
                .on_press(|s: &mut Guide, tx: &mut Tx| {
                    s.choose(Intent::Activate(Focus::Filter), tx);
                })
                .px(l.px(20.))
                .gap(l.px(12.))
                .center_y()
                .child(l.icon(&icons::SEARCH, 22., dim))
                .child(filter(s, l)),
        )
        .child(
            l.rect(46. + fw, 122., 120., 44.)
                .center_y()
                .clip_soft(0.)
                .child(
                    l.text(tally, SAIRA, 16., 22., 500.)
                        .w_full()
                        .wrap()
                        .color(dim),
                ),
        );
    if restore {
        sheet = sheet.child(
            pill(
                l.rect(w - 126., 122., 96., 44.),
                Focus::ShowAll,
                text("Show all", "Visa alla"),
            )
            .key("chooser-ShowAll"),
        );
    }
    if screen.group_chooser_can_reset_order() {
        sheet = sheet.child(
            pill(
                l.rect(w - 218., 32., 124., 44.),
                Focus::ResetOrder,
                text("Reset order", "Återställ"),
            )
            .key("chooser-ResetOrder"),
        );
    }
    let width = w - 60.;
    let mut list = rune::col()
        .absolute(l.px(30.), l.px(190.))
        .size(l.px(width), l.px(l.height - 190.))
        .gap(l.px(4.))
        .key("group-list")
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .clip_soft(0.);
    let rows = chooser.matches().len() + 1;
    for row in 0..rows {
        let group = row
            .checked_sub(1)
            .map(|i| &screen.group_roster()[chooser.matches()[i]]);
        let hidden = group.is_some_and(|g| screen.exclusions().contains(g.name()));
        let selected = screen.selected_group().map(|g| g.as_str()) == group.map(|g| g.name());
        let target = Focus::Pick(row);
        let picked = focus == target;
        let label = group.map_or(text("All channels", "Alla kanaler").get(l.language), |g| {
            group_name(g.name(), l.language)
        });
        let arrows = chooser.has_arrows(row);
        let hide_all = group.is_none() && screen.group_chooser_can_hide_all();
        let controls = match (group, arrows) {
            (None, _) if !hide_all => 0.,
            (_, false) => 108.,
            (_, true) => 204.,
        };
        let mut pick = button(l.rect(0., 0., width - controls, 60.), target, picked, CELL)
            .key(group.map_or_else(|| "group-all-pick".into(), |g| key("pick", g.name())))
            .center_y()
            .px(l.px(16.))
            .gap(l.px(16.))
            .child(
                l.text(label.to_owned(), SAIRA, 20., 24., 700.)
                    .color(if hidden && !picked {
                        Color::srgba(MUTE)
                    } else {
                        ink(target)
                    })
                    .grow(1.)
                    .shrink()
                    .truncate(),
            );
        let mut tile = rune::el()
            .size(l.px(width), l.px(60.))
            .key(row_key(screen, row))
            .radius(l.px(8.))
            .clip_rounded(l.px(8.))
            .fill(Color::srgb(CELL));
        if let Some(group) = group {
            if !narrow {
                pick = pick.child(
                    l.text(group.channel_count().to_string(), SAIRA, 16., 22., 500.)
                        .color(if picked { ink(target) } else { dim }),
                );
            }
            tile = tile.child(
                pill(
                    l.rect(width - 100., 8., 92., 44.),
                    Focus::Toggle(row),
                    if hidden {
                        text("Show", "Visa")
                    } else {
                        text("Hide", "Dölj")
                    },
                )
                .key(key("toggle", group.name())),
            );
            if arrows {
                for (step, x) in [(Step::Up, width - 196.), (Step::Down, width - 148.)] {
                    tile = tile.child(arrow(l.rect(x, 8., 44., 44.), step, row, group.name()));
                }
            }
        }
        if hide_all {
            tile = tile.child(
                pill(
                    l.rect(width - 100., 8., 92., 44.),
                    Focus::HideAll,
                    text("Hide all", "Dölj alla"),
                )
                .key("chooser-HideAll"),
            );
        }
        tile = tile.child(pick);
        if selected && !picked {
            tile = tile.child(l.rect(0., 0., 4., 60.).fill(Color::srgb(ACCENT)));
        }
        if hidden && row == chooser.shown() + 1 {
            list = list.child(
                rune::el()
                    .key("group-hidden-heading")
                    .w_full()
                    .h(l.px(44.))
                    .center_y()
                    .px(l.px(16.))
                    .child(
                        l.text(text("Hidden", "Dolda"), SAIRA, 17., 24., 600.)
                            .color(dim),
                    ),
            );
        }
        list = list.child(tile);
    }
    let status = match screen.group_roster_status() {
        Some(PageStatus::Loading | PageStatus::Ready) if rows == 1 => {
            Some(text("Loading channel groups…", "Läser in kanalgrupper…"))
        }
        Some(PageStatus::Failed) => Some(text(
            "Couldn’t load channel groups.",
            "Kunde inte läsa in kanalgrupperna.",
        )),
        _ if rows == 1 && chooser.is_filtered() => Some(text(
            "No group matches that search.",
            "Ingen grupp matchar sökningen.",
        )),
        _ => None,
    };
    if let Some(message) = status {
        list = list.child(
            rune::el()
                .w_full()
                .h(l.px(44.))
                .center_y()
                .pl(l.px(16.))
                .child(l.text(message, SAIRA, 18., 24., 400.).color(dim)),
        );
    }
    l.rect(0., 0., l.width, l.height)
        .key("groups")
        .fill(Color::srgba(SCRIM << 8 | 0xb3))
        .on_backdrop_press(|s: &mut Guide, tx: &mut Tx| s.choose(Intent::Close, tx))
        .child(sheet.child(list))
}
