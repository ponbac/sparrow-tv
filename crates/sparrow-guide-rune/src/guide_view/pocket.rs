use super::{layout::POCKET_ROW_INSET, *};
use crate::guide_surface::source_flow::SourceFocus;
use rune::{Color, Tx, el};
use sparrow_guide_session::icons::APPEARANCE;
use sparrow_tv_guide::{
    guide_screen::{LaneFocus, ScreenFocus, ToolbarFocus},
    time::{elapsed_fraction, next_after, programme_at},
};
use std::sync::LazyLock;

/// These two Guide actions share the compact group lane with the time selector.
pub(super) const ACTIONS_WIDTH: f32 = 124.;

pub(super) fn actions(l: Layout, x: f32, y: f32, focused: bool) -> El {
    static PALETTE: LazyLock<rune::Pixels> = LazyLock::new(|| icons::mask(APPEARANCE, 96));
    let button = |key: &'static str, name: Text, icon: &rune::Pixels, active, target| {
        let ink = if active {
            Color::srgb(ON_ACCENT)
        } else {
            l.guide_text()
        };
        let button = el()
            .key(key)
            .role("button")
            .label(name.get(l.language))
            .size(l.px(54.), l.px(54.))
            .radius(l.px(27.))
            .center()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.activate_control(target, tx);
                if target == ScreenFocus::Toolbar(ToolbarFocus::Sources)
                    && let Some(sheet) = &mut s.source.sheet
                {
                    sheet.focus = SourceFocus::Backdrop;
                }
            })
            .child(l.icon(icon, 24., ink));
        if active {
            button.fill(Color::srgb(ACCENT))
        } else {
            button.fill(l.surface(CELL_ELAPSED)).control_hover()
        }
    };
    l.rect(x, y, ACTIONS_WIDTH, 54.)
        .justify_end()
        .gap(l.px(8.))
        .child(button(
            "choose-groups",
            CHOOSE_GROUPS,
            &icons::CHOOSE_GROUPS,
            focused,
            ScreenFocus::GroupLane(LaneFocus::ChooseGroups),
        ))
        .child(button(
            "appearance",
            text("Appearance", "Utseende"),
            &PALETTE,
            false,
            ScreenFocus::Toolbar(ToolbarFocus::Sources),
        ))
}

pub(super) fn hour_label(hour: Option<DateTime<Utc>>, language: Language) -> String {
    hour.map_or_else(|| lane::NOW.get(language).to_owned(), clock_time)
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
                l.text(hour_label(hour, l.language), SAIRA, font, 28., 600.)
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
        None if programmes.is_empty() => NO_GUIDE_DATA.get(l.language).to_owned(),
        None => say!(
            l.language,
            "Nothing listed at {}",
            "Inget program klockan {}",
            clock_time(instant)
        ),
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
                board::remaining(p, instant, viewing.is_some(), l.language),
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
                    l.text(family.title().to_owned(), SAIRA, 22., 28., 600.)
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
