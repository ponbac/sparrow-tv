use super::*;
use rune::{Color, Key, Tx};
use sparrow_tv_guide::{
    PageStatus,
    group_chooser::{GroupChooserFocus as Focus, GroupChooserIntent as Intent},
};

fn button(rect: El, focus: Focus, selected: bool, base: u32) -> El {
    let mut button =
        rect.key(format!("chooser-{focus:?}"))
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                tx.blur();
                s.choose(Intent::Activate(focus), tx)
            });
    if selected {
        button = button.fill(Color::srgb(ACCENT));
    } else {
        button = button
            .fill(Color::srgb(base))
            .hover_fill(Color::srgb(CELL_HOVER));
    }
    button.press_fill(Color::srgb(WASH))
}

fn filter_field(s: &Guide, l: Layout) -> El {
    use rune::{Family, TextStyle, text_input};
    text_input(
        &s.band.filter,
        TextStyle::new(l.px(21.), 400.)
            .family(Family::Named(SAIRA))
            .lh(l.px(28.)),
    )
    .single_line()
    .label("Find a group")
    .placeholder("Find a group", Color::srgba(MUTE))
    .color(Color::srgb(TEXT))
    .h(l.px(28.))
}

fn filter(s: &Guide, l: Layout) -> El {
    filter_field(s, l)
        .key("group-filter")
        .grow(1.)
        .shrink()
        .on_edit(|s: &mut Guide| &mut s.band.filter)
        .on_focus_change(|s: &mut Guide, on, tx| {
            if on {
                s.choose(Intent::Activate(Focus::Filter), tx)
            }
        })
        .on_input_change(|s: &mut Guide, tx| {
            s.choose(Intent::Filter(s.band.filter.text.clone()), tx)
        })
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
    let chooser = screen.group_chooser().unwrap();
    let focus = chooser.focus();
    let w = l.sheet_width();
    let dim = Color::srgba(DIM);
    let ink = |target| Color::srgb(if focus == target { ON_ACCENT } else { TEXT });
    let pill = |rect: El, target, label: &'static str| {
        button(rect, target, focus == target, PLATE)
            .radius(l.px(22.))
            .center()
            .child(l.text(label, SAIRA, 18., 24., 600.).color(ink(target)))
    };
    let restore = screen.group_chooser_can_show_all();
    let fw = w - 60. - if restore { 248. } else { 136. };
    let counts = screen.group_roster_counts();
    let tally = if counts.hidden == 0 {
        format!("{} shown", counts.shown)
    } else {
        format!("{} shown, {} hidden", counts.shown, counts.hidden)
    };
    let active = focus == Focus::Filter;
    let mut sheet = l
        .rect(l.width - w, 0., w, l.height)
        .key("group-sheet")
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .on_press(|_: &mut Guide| {})
        .child(l.rect(30., 30., w - 130., 48.).child(l.text(
            "Channel groups",
            SAIRA_TITLE,
            40.,
            42.,
            700.,
        )))
        .child(
            l.rect(30., 81., w - 130., 28.).child(
                l.text(
                    "Pick a group to show in the guide, or hide the ones you never watch.",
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
                l.rect(w - 78., 30., 48., 48.),
                Focus::Close,
                focus == Focus::Close,
                PLATE,
            )
            .radius(l.px(24.))
            .center()
            .child(l.icon(&icons::CLOSE, 22., ink(Focus::Close))),
        )
        .child(
            l.rect(30., 116., fw, 56.)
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
                    s.choose(Intent::Activate(Focus::Filter), tx)
                })
                .px(l.px(20.))
                .gap(l.px(12.))
                .center_y()
                .child(l.icon(&icons::SEARCH, 22., dim))
                .child(filter(s, l)),
        )
        .child(
            l.rect(46. + fw, 133., 128., 24.)
                .child(l.text(tally, SAIRA, 16., 22., 500.).color(dim)),
        );
    if restore {
        sheet = sheet.child(pill(
            l.rect(w - 126., 122., 96., 44.),
            Focus::ShowAll,
            "Show all",
        ));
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
        let label = group.map_or("All channels", |g| {
            if g.name().is_empty() {
                "Ungrouped"
            } else {
                g.name()
            }
        });
        let mut pick = button(
            l.rect(0., 0., width - if group.is_some() { 108. } else { 0. }, 60.),
            target,
            picked,
            CELL,
        )
        .center_y()
        .px(l.px(16.))
        .gap(l.px(16.))
        .child(
            l.text(label, SAIRA, 20., 24., 700.)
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
            .key(format!("group-row-{row}"))
            .radius(l.px(8.))
            .clip_rounded(l.px(8.))
            .fill(Color::srgb(CELL));
        if let Some(group) = group {
            pick = pick.child(
                l.text(group.channel_count().to_string(), SAIRA, 16., 22., 500.)
                    .color(if picked { ink(target) } else { dim }),
            );
            tile = tile.child(pill(
                l.rect(width - 100., 8., 92., 44.),
                Focus::Toggle(row),
                if hidden { "Show" } else { "Hide" },
            ));
        }
        tile = tile.child(pick);
        if selected && !picked {
            tile = tile.child(l.rect(0., 0., 4., 60.).fill(Color::srgb(ACCENT)));
        }
        list = list.child(tile);
    }
    let status = match screen.group_roster_status() {
        Some(PageStatus::Loading | PageStatus::Ready) if rows == 1 => {
            Some("Loading channel groups…")
        }
        Some(PageStatus::Failed) => Some("Couldn’t load channel groups."),
        _ if rows == 1 && !chooser.filter().trim().is_empty() => {
            Some("No group matches that search.")
        }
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
        .on_press(|s: &mut Guide, tx: &mut Tx| s.choose(Intent::Close, tx))
        .child(sheet.child(list))
}
