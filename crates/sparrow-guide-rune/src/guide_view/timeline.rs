mod cell;
mod rail;

use super::{
    channel_icon::{Plate, family_icon, plate},
    layout::GUTTER,
    *,
};
use chrono::TimeDelta;
use rune::{Color, Phase, Tx, el};
use sparrow_tv_guide::{
    guide_screen::ScreenFocus,
    time::{Timeline, timeline_day_label},
    timeline_focus::TimelineFocus,
};

const BOARD_X: f32 = GUTTER + rail::WIDTH + 16.;
const CHANNEL_WIDTH: f32 = 336.;
const RIGHT_FADE: f32 = 84.;

pub(crate) fn track_width(l: Layout) -> f32 {
    (l.width - BOARD_X - CHANNEL_WIDTH - GUTTER).max(1.)
}

fn button(rect: El, focus: ScreenFocus, tv: bool) -> El {
    let mut el = rect
        .role("button")
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.activate_control(focus, tx));
    if !tv {
        el = el.on_hover_change(|s: &mut Guide, inside, tx| {
            if inside && s.layout.focus_visible {
                s.layout.focus_visible = false;
            } else {
                tx.live_only();
            }
        });
    }
    el
}

pub(super) fn render(s: &Guide, axis: Timeline) -> El {
    let l = s.layout.region(s.layout.m.guide);
    let g = l.m.board.timeline;
    let track = track_width(l);
    let w = CHANNEL_WIDTH + track;
    let h = (l.height - g.top).max(0.);
    let screen = &s.screen;
    let focus = match l.shown_focus(screen.focus()) {
        ScreenFocus::TimelineBoard(focus) => Some(focus),
        _ => None,
    };
    let mut board = l
        .rect(BOARD_X, g.top, w, h)
        .key("timeline")
        .clip_soft(0.)
        .on_wheel(|s: &mut Guide, e, tx| {
            let (dx, dy) = if e.mods.shift && e.dx == 0. {
                (e.dy, 0.)
            } else {
                (e.dx, e.dy)
            };
            s.scroll_board(dx, dy, e.notch, tx)
        })
        .claims_drag_axis(true)
        .on_drag(|s: &mut Guide, d, tx| {
            if d.phase == Phase::Move {
                s.scroll_board(d.dx - d.data, 0., false, tx);
                d.data = d.dx;
            }
        });
    let solid_board = s.backdrop() != GuideBackdrop::AuroraDrift;
    if solid_board {
        board = board.fill(Color::srgb(INK));
    }
    let mut rows = l.rect(0., g.row_top, w, h - g.row_top).clip_soft(0.);
    if s.form == sparrow_guide_session::FormFactor::Handheld {
        rows = rows.claims_drag_axis(false).on_drag(Guide::drag_board);
    }
    let scroll = screen.scroll_offset();
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let rows_h = (h - g.row_top).max(0.);
    let content_h = (screen.families().len() as f32 * g.pitch + 128.).max(rows_h + scroll);
    let mut content = if tv {
        el().w(l.px(w)).h(l.px(content_h)).key("timeline-content")
    } else {
        l.rect(0., -scroll, w, content_h).key("timeline-content")
    };
    let overscan = usize::from(!tv);
    let last = screen.visible_families(0).len().saturating_sub(1);
    let settled = s.band.slide.is_settled() && s.band.arrival.is_none();
    let mut selected_row = None;
    for i in screen.visible_families(overscan) {
        let y = i as f32 * g.pitch;
        let target = focus.filter(|f| f.family() == Some(i));
        let row = l
            .rect(0., y, w, g.row_height)
            .key(format!("timeline-row-{i}"))
            .child(memo_channel(s, l, i, target))
            .child(cell::track(s, l, axis, i, target));
        let place = ((y - scroll).max(0.) / g.pitch) as usize;
        let slot = s.band.slide.row_item(&format!("slide-{i}"), place, row);
        let item = arrival::card(s, slot, place, last, target.is_some());
        if settled && target.is_some() {
            selected_row = Some(item);
        } else {
            content = content.child(item);
        }
    }
    if let Some(item) = selected_row {
        content = content.child(item);
    }
    if tv {
        rows = rows.child(
            l.rect(0., 0., w, rows_h)
                .key("timeline-scroll")
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(content),
        );
    } else {
        rows = rows.child(content);
    }
    let height = (screen.families().len() as f32 * g.pitch - scroll)
        .min(h - g.row_top)
        .max(0.);
    let offset = *s.now.offset();
    let now_x = axis
        .playhead_fraction(s.now.to_utc())
        .map(|at| at as f32 * track);
    if let Some(x) = now_x {
        rows = rows.child(
            minute::meter(
                s,
                l.rect(CHANNEL_WIDTH + x, 0., 28., height).key("playhead"),
            )
            .fill(Color::srgba(ACCENT << 8 | 0x1f))
            .child(
                l.rect(0., 0., 2., height)
                    .fill(Color::srgba(ACCENT << 8 | 0x99)),
            ),
        );
    }
    if !l.translucent {
        rows = rows.child(
            l.rect(w - RIGHT_FADE, 0., RIGHT_FADE, rows_h)
                .linear_gradient(
                    90_f32.to_radians(),
                    [(0., Color::srgb(INK).alpha(0.)), (1., Color::srgb(INK))],
                ),
        );
    }
    let day = timeline_day_label(axis.starts_at().with_timezone(&offset), s.now);
    board = board.child(
        l.rect(6., 12., CHANNEL_WIDTH - 6., 24.)
            .child(l.text(day, SAIRA, 18., 24., 600.)),
    );
    let mut ticks = l.rect(CHANNEL_WIDTH, 0., track, g.row_top).clip_soft(0.);
    for i in 0..4 {
        let Some(tick) = axis
            .first_tick()
            .checked_add_signed(TimeDelta::minutes(i * 30))
        else {
            break;
        };
        let Some(at) = axis.playhead_fraction(tick) else {
            break;
        };
        ticks = ticks.child(
            l.rect(at as f32 * track, 12., track / 4., 17.)
                .key(format!("tick-{}", tick.timestamp()))
                .pl(l.px(7.))
                .child(l.rect(0., 0., 1., 17.).fill(Color::srgba(FAINT)))
                .child(
                    l.text(clock_time_at(tick, offset), SAIRA, 17., 17., 400.)
                        .color(Color::srgba(DIM)),
                ),
        );
    }
    if let Some(x) = now_x {
        ticks = ticks.child(
            el().absolute(l.px(x), l.px(7.))
                .h(l.px(30.))
                .px(l.px(10.))
                .key("timeline-now")
                .radius(l.px(4.))
                .fill(Color::srgb(ACCENT))
                .center_y()
                .child(
                    l.text(
                        format!("Now {}", clock_time_at(s.now.to_utc(), offset)),
                        SAIRA,
                        15.,
                        30.,
                        700.,
                    )
                    .color(Color::srgb(ON_ACCENT)),
                ),
        );
    }
    board = board.child(ticks).child(rows);
    board = board::finish(board, s, w, h, focus == Some(TimelineFocus::Retry));
    el().w_full()
        .h_full()
        .child(rail::render(s, l))
        .child(board)
}

fn memo_channel(s: &Guide, l: Layout, index: usize, focus: Option<TimelineFocus>) -> El {
    let family = &s.screen.families()[index];
    let preferred = family
        .preferred_variant(s.screen.variant_preferences())
        .channel()
        .id();
    let icon_id = family_icon(family)
        .and_then(|i| s.icons.get(i))
        .map(|i| i.id);
    let tint = s
        .marker
        .as_ref()
        .filter(|m| m.matches(family))
        .map(|m| (m.base, m.elapsed, m.edge));
    let header_focus = match focus {
        Some(f @ (TimelineFocus::Channel(_) | TimelineFocus::Variant { .. })) => Some(f),
        _ => None,
    };
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let solid_board = s.backdrop() != GuideBackdrop::AuroraDrift;
    let version = (
        s.screen.generation(),
        s.screen.selected_lane(),
        family.number(),
        preferred,
        index,
        header_focus,
        icon_id,
        tint,
        tv,
        solid_board,
        l.memo_key(),
    );
    rune::memo(format!("timeline-ch-hdr-{index}"), version, || {
        channel(s, l, index, header_focus, tv, solid_board)
    })
}

fn channel(
    s: &Guide,
    l: Layout,
    index: usize,
    focus: Option<TimelineFocus>,
    tv: bool,
    solid_board: bool,
) -> El {
    let family = &s.screen.families()[index];
    let icon = family_icon(family).and_then(|i| s.icons.get(i));
    let height = l.m.board.timeline.row_height;
    let mut row = l.rect(0., 0., CHANNEL_WIDTH, height);
    if icon.is_some() {
        row = row.child(
            l.rect(0., 0., 42., height).center_y().justify_end().child(
                l.text(family.number().to_string(), SAIRA, 24., 24., 400.)
                    .color(Color::srgba(DIM)),
            ),
        );
    }
    let focused = matches!(focus, Some(TimelineFocus::Channel(_)));
    let tint = s.marker.as_ref().filter(|m| m.matches(family));
    let count = family.quality_variants().count();
    let preferred = family
        .preferred_variant(s.screen.variant_preferences())
        .channel()
        .id();
    let width = CHANNEL_WIDTH - 52. - 16.;
    let mut ch_rect = l
        .rect(52., (height - 70.) / 2., width, 70.)
        .key(format!("timeline-channel-{index}"))
        .label(family.title().to_owned())
        .radius(l.px(8.));
    if !tv {
        ch_rect = ch_rect
            .border(l.px(1.), Color::TRANSPARENT)
            .hover_border(Color::srgba(HOVER_EDGE));
    }
    let mut channel = button(
        ch_rect,
        ScreenFocus::TimelineBoard(TimelineFocus::Channel(index)),
        tv,
    );
    if focused {
        channel = channel.fill(Color::srgb(ACCENT));
        if let Some(t) = tint {
            let r = l.px(8.);
            channel = channel.child(
                l.rect(0., 0., 5., 70.)
                    .corners([r, 0., 0., r])
                    .fill(Color::srgb(t.edge)),
            );
        }
    } else if let Some(t) = tint {
        channel = channel.fill(l.board_surface(t.base, solid_board));
    }
    channel = channel
        .child(
            plate(l, Plate::Timeline, family.number(), focused, icon).absolute(l.px(6.), l.px(6.5)),
        )
        .child(
            l.text(family.title(), SAIRA, 22., 24.2, 600.)
                .absolute(l.px(94.), l.px(if count > 0 { 8.8 } else { 22.9 }))
                .size(l.px(width - 106.), l.px(24.2))
                .color(Color::srgb(if focused { ON_ACCENT } else { TEXT }))
                .truncate(),
        );
    let chip_bg = if solid_board {
        Some(if focused {
            Color::srgb(ACCENT)
        } else if let Some(t) = tint {
            l.board_surface(t.base, true)
        } else {
            Color::srgb(INK)
        })
    } else {
        None
    };
    for (chip, variant) in family.quality_variants().enumerate() {
        let Some(quality) = variant.channel().variant().map(|v| v.quality()) else {
            continue;
        };
        let target = TimelineFocus::Variant {
            family: index,
            chip,
        };
        let mut tag = board::quality_chip_on(
            l,
            quality,
            variant.channel().id() == preferred,
            focused,
            focus == Some(target),
            count == 1,
            chip_bg,
        )
        .absolute(
            l.px(94. + chip as f32 * board::QUALITY_CHIP_PITCH),
            l.px(37.),
        );
        if count > 1 {
            tag = button(
                tag.key(format!("timeline-variant-{index}-{chip}")),
                ScreenFocus::TimelineBoard(target),
                tv,
            );
        }
        channel = channel.child(tag);
    }
    if matches!(focus, Some(TimelineFocus::Variant { .. })) {
        row = row.child(
            l.rect(0., 0., CHANNEL_WIDTH, height)
                .border(l.px(2.), Color::srgb(ACCENT)),
        );
    }
    row.child(channel)
}
