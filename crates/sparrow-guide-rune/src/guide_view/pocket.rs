use super::{
    band::TOOLBAR_HEIGHT,
    layout::{BAND_TOP, POCKET_GUTTER, POCKET_ROW_INSET},
    *,
};
use crate::guide_surface::source_flow::SourceFocus;
use rune::{Color, Tx, el};
use sparrow_guide_session::icons::APPEARANCE;
use sparrow_tv_guide::{
    guide_screen::{LaneFocus, ScreenFocus, ToolbarFocus},
    time::{elapsed_fraction, next_after, programme_at},
};
use std::sync::LazyLock;

const GAP: f32 = 12.;
const CLOCK: f32 = 80.;
const TRAILING: f32 = 3. * TOOLBAR_HEIGHT + 4. * GAP + CLOCK;

fn show_clock(width: f32) -> bool {
    width - 2. * POCKET_GUTTER - TRAILING >= 150.
}

pub(super) fn toolbar(s: &Guide, l: Layout, still: bool) -> El {
    static PALETTE: LazyLock<rune::Pixels> = LazyLock::new(|| icons::mask(APPEARANCE, 96));
    let focus = l.shown_focus(s.screen.focus());
    let search = ScreenFocus::Toolbar(ToolbarFocus::Search);
    let sources = ScreenFocus::Toolbar(ToolbarFocus::Sources);
    let groups = ScreenFocus::GroupLane(LaneFocus::ChooseGroups);
    let dim = l.secondary(DIM);
    let mut bar = l
        .rect(
            POCKET_GUTTER,
            BAND_TOP,
            l.width - 2. * POCKET_GUTTER,
            TOOLBAR_HEIGHT,
        )
        .key("toolbar")
        .center_y()
        .gap(l.px(GAP));
    let field = el()
        .grow(1.)
        .min_w(0.)
        .h_full()
        .key(band::toolbar_action(ToolbarFocus::Search))
        .radius(l.px(29.))
        .center_y()
        .pl(l.px(20.))
        .gap(l.px(12.))
        .clip_soft(0.)
        .fill(l.surface(CELL))
        .border(
            l.px(3.),
            if focus == search {
                Color::srgb(ACCENT)
            } else {
                Color::srgba(0)
            },
        )
        .control_hover()
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.activate_control(search, tx))
        .child(l.icon(&icons::SEARCH, 24., dim))
        .child(
            l.text("Search", SAIRA, 22., 28., 400.)
                .color(dim)
                .truncate()
                .shrink(),
        );
    let home = ScreenFocus::Toolbar(ToolbarFocus::Home);
    let round = |(name, target, appearance): (&'static str, ScreenFocus, bool)| {
        let active = focus == target && !appearance;
        let ink = if active {
            Color::srgb(ON_ACCENT)
        } else {
            l.guide_text()
        };
        let icon = if appearance {
            l.icon(&PALETTE, 26., ink)
        } else if target == groups {
            l.icon(&icons::CHOOSE_GROUPS, 26., ink)
        } else if target == home {
            l.icon(&icons::HOME, 26., ink)
        } else {
            sources_mark::render(
                l,
                if s.band.refresh && !active {
                    Color::srgb(ACCENT)
                } else {
                    ink
                },
                s.band.refresh,
                still,
            )
        };
        let mut button = el()
            .key(name)
            .role("button")
            .label(name)
            .size(l.px(TOOLBAR_HEIGHT), l.px(TOOLBAR_HEIGHT))
            .radius(l.px(29.))
            .center()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.activate_control(target, tx);
                if appearance && let Some(sheet) = &mut s.source.sheet {
                    sheet.focus = SourceFocus::Backdrop;
                }
            })
            .child(icon);
        if active {
            button = button.fill(Color::srgb(ACCENT));
        } else {
            button = button.fill(l.surface(CELL_ELAPSED)).control_hover();
        }
        if target == sources && !appearance && s.update.shows_indicator() {
            button = button.child(
                l.rect(42., 6., 10., 10.)
                    .radius(l.px(5.))
                    .fill(Color::srgb(if active { ON_ACCENT } else { ACCENT })),
            );
        }
        button
    };
    let shows_home = s.screen.home_toolbar_visible();
    let home_button = shows_home.then_some((band::toolbar_action(ToolbarFocus::Home), home, false));
    bar = bar.children(home_button.map(round)).child(field).children(
        [
            ("choose-groups", groups, false),
            ("appearance", sources, true),
            (band::toolbar_action(ToolbarFocus::Sources), sources, false),
        ]
        .map(&round),
    );
    let home_width = if shows_home { TOOLBAR_HEIGHT + GAP } else { 0. };
    if show_clock(l.width - home_width) {
        bar = bar.child(
            l.text(
                s.now.format("%H:%M").to_string(),
                SAIRA_CLOCK,
                26.,
                36.,
                600.,
            )
            .w(l.px(CLOCK))
            .color(l.guide_text()),
        );
    }
    bar.instant_changes()
}

pub(super) fn hour_label(hour: Option<DateTime<Utc>>) -> String {
    hour.map_or_else(|| "Now".into(), clock_time)
}

pub(super) fn hours(s: &Guide, l: Layout, focus: usize) -> El {
    let hours = s.hours();
    let gutter = l.lane_gutter();
    let font = ((l.width - 2. * gutter) / hours.len() as f32 / 3.5).min(20.);
    let mut lane = l
        .rect(
            gutter,
            l.band_bottom(),
            l.width - 2. * gutter,
            l.lane_height(),
        )
        .center_y()
        .gap(l.px(6.));
    for (i, hour) in hours.into_iter().enumerate() {
        let selected = hour == s.screen.viewing_instant();
        let active = l.focus_visible && focus == i;
        let mut chip = el()
            .key(format!("hour-{i}"))
            .grow(1.)
            .w(0.)
            .h(l.px(50.))
            .center()
            .radius(l.px(25.))
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| s.choose_hour(hour, tx))
            .child(
                l.text(hour_label(hour), SAIRA, font, 28., 600.)
                    .color(if active {
                        Color::srgb(ON_ACCENT)
                    } else {
                        l.guide_text()
                    }),
            );
        chip = if active {
            chip.fill(Color::srgb(ACCENT))
        } else {
            chip.fill(l.surface(if selected { WASH } else { CELL }))
                .control_hover()
        };
        lane = lane.child(chip);
    }
    lane
}

pub(super) fn channel(
    s: &Guide,
    l: Layout,
    index: usize,
    focused: bool,
    hovered: bool,
    mut card: El,
) -> El {
    let family = &s.screen.families()[index];
    let (preferred, source) = family.preferred_with_schedule(s.screen.variant_preferences());
    let programmes = source.programmes();
    let viewing = s.screen.viewing_instant();
    let instant = viewing.unwrap_or(s.now.to_utc());
    let live = programme_at(programmes, instant);
    let tint = s.marker.as_ref().filter(|t| t.matches(family));
    if let Some(t) = tint {
        card = card.fill(l.surface(t.base));
    } else if hovered {
        card = card.fill(l.surface(CARD_HOVER));
    }
    let x = POCKET_ROW_INSET + 82.;
    let w = l.column_width() - x - POCKET_ROW_INSET;
    let h = l.m.board.now.row_height;
    let r = l.px(8.);
    let dim = l.secondary(DIM);
    let mut meter = l
        .rect(x, h - 5., w, 3.)
        .radius(l.px(1.5))
        .fill(Color::srgba(FAINT));
    if let Some(slot) = live.filter(|_| viewing.is_none()) {
        let fraction = elapsed_fraction(slot, instant) as f32;
        if let Some(t) = tint {
            let pw = l.column_width() * fraction;
            let right_r = if pw >= l.column_width() - 8. { r } else { 0. };
            card = card.child(
                l.rect(0., 0., pw, h)
                    .corners([r, right_r, right_r, r])
                    .fill(l.surface(t.elapsed)),
            );
        }
        meter = meter.child(
            minute::meter(
                s,
                l.rect(0., 0., w * fraction, 3.)
                    .key(format!("progress-{index}")),
            )
            .fill(Color::srgb(tint.map_or(PROGRESS, |t| t.edge))),
        );
    }
    if let Some(t) = tint {
        card = card.child(
            l.rect(0., 0., 5., h)
                .corners([r, 0., 0., r])
                .fill(Color::srgb(t.edge)),
        );
    }
    let title = match live {
        Some(p) => programme_title(p),
        None if programmes.is_empty() => "No guide data. The channel still plays.".into(),
        None => format!("Nothing listed at {}", clock_time(instant)),
    };
    let mut line = l.rect(x, 80., w, 26.).center_y().gap(l.px(7.));
    if let Some(next) = next_after(programmes, instant) {
        line = line.child(l.icon(&icons::SKIP_FORWARD, 15., dim)).child(
            l.text(
                format!("{} {}", clock_time(next.starts_at()), programme_title(next)),
                SAIRA,
                19.,
                26.,
                400.,
            )
            .color(dim)
            .truncate()
            .min_w(0.)
            .grow(1.),
        );
    } else {
        line = line.child(el().grow(1.));
    }
    if let Some(p) = live {
        line = line.child(
            l.text(
                board::remaining(p, instant, viewing.is_some()),
                SAIRA,
                19.,
                26.,
                400.,
            )
            .color(dim),
        );
    }
    let icon = channel_icon::family_icon(family).and_then(|i| s.icons.get(i));
    card = card
        .child(
            channel_icon::plate(l, channel_icon::Plate::Now, family.number(), focused, icon)
                .absolute(l.px(POCKET_ROW_INSET), l.px((h - 54.) / 2.)),
        )
        .child(
            l.rect(x, 12., w, 28.)
                .center_y()
                .gap(l.px(10.))
                .child(
                    l.text(family.number().to_string(), SAIRA, 20., 28., 600.)
                        .color(dim),
                )
                .child(
                    l.text(family.title(), SAIRA, 22., 28., 600.)
                        .truncate()
                        .shrink()
                        .grow(1.)
                        .color(l.guide_text()),
                )
                .children(board::quality_label(l, preferred.channel(), false)),
        )
        .child(
            l.rect(x, 42., w, 36.).child(
                l.text(title, SAIRA_TITLE, 29., 36., 650.)
                    .truncate()
                    .shrink()
                    .color(if live.is_some() { l.guide_text() } else { dim }),
            ),
        )
        .child(line)
        .child(meter);
    if focused {
        card = card.child(board::outline(l, 3., Color::srgb(ACCENT)));
    }
    card
}
