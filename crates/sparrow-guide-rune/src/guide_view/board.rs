use super::layout::CARD_GAP;
use super::{
    channel_icon::{Plate, family_icon, plate},
    *,
};
use crate::Guide;
use chrono::{DateTime, Utc};
use rune::{Color, El, Tx, el};
use sparrow_core::{ChannelQuality, GuideProgramme};
use sparrow_tv_guide::{
    PageStatus,
    guide_screen::{NOW_MORE_HEIGHT, NOW_RETAINED_RETRY_HEIGHT, ScreenFocus, ScreenNotice},
    now_focus::NowFocus,
    time::{elapsed_fraction, minutes_left, next_after, programme_at},
};
const CONTENT_X: f32 = 96.;
const TITLE_HEIGHT: f32 = 35.65;
const LINE_GAP: f32 = 4.;
const QUALITY_CHIP_WIDTH: f32 = 48.;
const QUALITY_CHIP_HEIGHT: f32 = 28.;
const QUALITY_CHIP_GAP: f32 = 4.;
pub(super) const QUALITY_CHIP_PITCH: f32 = QUALITY_CHIP_WIDTH + QUALITY_CHIP_GAP;
/// Where a card's or row's Quality Variant chips sit, from its top right corner.
const QUALITY_TAGS_TOP: f32 = 10.;
const QUALITY_TAGS_RIGHT: f32 = 18.;
const NOTICE_HEIGHT: f32 = 285.;
const ACTION_HEIGHT: f32 = 54.;
const RETRY_WIDTH: f32 = 168.;
const NOTICE_COPY_HEIGHT: f32 = 47.2 + 12. + 31.5;
const NOTICE_RETRY_GAP: f32 = 24.;
/// The title, detail and Try again column sits centred in the notice panel.
const NOTICE_RETRY_TOP: f32 =
    (NOTICE_HEIGHT + NOTICE_COPY_HEIGHT + NOTICE_RETRY_GAP - ACTION_HEIGHT) / 2.;
const FOOTER_PADDING: f32 = 18.;

fn content_width(layout: Layout) -> f32 {
    layout.column_width() - CONTENT_X - 21.
}

/// A Now card's surface rectangle in layout units.
pub(crate) fn card_bounds(layout: Layout, index: usize, scroll: f32) -> [f32; 4] {
    let board = layout.m.board.now;
    let columns = board.columns;
    let column_width = layout.column_width();
    [
        layout.board_gutter() + (index % columns) as f32 * (column_width + CARD_GAP),
        board.top + board.row_top + (index / columns) as f32 * board.pitch - scroll,
        column_width,
        board.row_height,
    ]
}

/// Chip `chip` of a card's `count` Quality Variant chips, as `quality_tags`
/// paints them at the card's top right.
fn card_chip_bounds(card: [f32; 4], count: usize, chip: usize) -> [f32; 4] {
    let tags = count as f32 * QUALITY_CHIP_PITCH - QUALITY_CHIP_GAP;
    [
        card[0] + card[2] - QUALITY_TAGS_RIGHT - tags + chip as f32 * QUALITY_CHIP_PITCH,
        card[1] + QUALITY_TAGS_TOP,
        QUALITY_CHIP_WIDTH,
        QUALITY_CHIP_HEIGHT,
    ]
}

fn notice_retry_bounds([x, y, width, _]: [f32; 4]) -> [f32; 4] {
    [
        x + (width - RETRY_WIDTH) / 2.,
        y + NOTICE_RETRY_TOP,
        RETRY_WIDTH,
        ACTION_HEIGHT,
    ]
}

fn footer_retry_bounds([x, y, width, height]: [f32; 4]) -> [f32; 4] {
    [
        x + width - FOOTER_PADDING - RETRY_WIDTH,
        y + (height - ACTION_HEIGHT) / 2.,
        RETRY_WIDTH,
        ACTION_HEIGHT,
    ]
}

pub(super) fn remaining_at(
    programme: &GuideProgramme,
    instant: DateTime<Utc>,
    offset: FixedOffset,
    viewing: bool,
) -> String {
    if viewing {
        format!(
            "{}–{}",
            clock_time_at(programme.starts_at(), offset),
            clock_time_at(programme.ends_at(), offset)
        )
    } else {
        format!("{} min left", minutes_left(programme.ends_at(), instant))
    }
}

pub(crate) fn render(s: &Guide) -> El {
    let l = s.layout.region(s.layout.m.guide);
    let screen = &s.screen;
    let top = l.m.board.now.top;
    let left = l.board_gutter();
    let w = l.width - 2. * left;
    let h = (l.height - top).max(0.);
    let mut board = l
        .rect(left, top, w, h)
        .key("board")
        .clip_soft(0.)
        .on_wheel(|s: &mut Guide, event, tx| s.wheel(event.dy, tx));
    let solid_board = s.backdrop() != GuideBackdrop::AuroraDrift;
    if solid_board {
        board = board.fill(Color::srgb(INK));
    }
    if l.pocket().is_some() {
        board = board.claims_drag_axis(false).on_drag(Guide::drag_board);
    }
    let focus = match l.shown_focus(screen.focus()) {
        ScreenFocus::Board(target) => Some(target),
        _ => None,
    };
    let retry = focus == Some(NowFocus::Retry);
    let columns = l.columns();
    let pitch = l.m.board.now.pitch;
    let row_height = l.m.board.now.row_height;
    let row_count = screen.families().len().div_ceil(columns);
    let scroll = screen.scroll_offset();
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let content_h =
        (l.m.board.now.row_top + row_count as f32 * pitch + NOW_MORE_HEIGHT + 64.).max(h + scroll);
    let mut content = if tv {
        el().w(l.px(w)).h(l.px(content_h)).key("board-content")
    } else {
        l.rect(0., -scroll, w, content_h).key("board-content")
    };
    let overscan = usize::from(!tv);
    let visible = screen.visible_families(overscan);
    if s.band.slide.is_settled() && s.band.arrival.is_none() {
        // Paint the focused card last (cards are non-overlapping) so changing focus during
        // vertical scrolling never breaks Rune's monotonic two-pointer ScrollBlit matcher.
        let mut selected = None;
        for i in visible {
            let [x, y, cw, ch] = card_bounds(l, i, 0.);
            let card_focus = focus.filter(|target| target.family() == Some(i));
            let el = memo_card(s, l, i, [x - left, y - top, cw, ch], card_focus);
            if card_focus.is_some() {
                selected = Some(el);
            } else {
                content = content.child(el);
            }
        }
        if let Some(el) = selected {
            content = content.child(el);
        }
    } else if !s.band.slide.is_settled() && s.band.arrival.is_none() {
        let mut iter = visible.peekable();
        while let Some(&first) = iter.peek() {
            let row_idx = first / columns;
            let row_y = l.m.board.now.row_top + row_idx as f32 * pitch;
            let vis_row = ((row_y - scroll).max(0.) / pitch) as usize;
            let mut row_el = l.rect(0., row_y, w, row_height);
            while let Some(&i) = iter.peek() {
                if i / columns != row_idx {
                    break;
                }
                iter.next();
                let [x, _, cw, ch] = card_bounds(l, i, 0.);
                row_el = row_el.child(memo_card(
                    s,
                    l,
                    i,
                    [x - left, 0., cw, ch],
                    focus.filter(|target| target.family() == Some(i)),
                ));
            }
            content = content.child(s.band.slide.row_item(
                &format!("slide-row-{row_idx}"),
                vis_row,
                row_el,
            ));
        }
    } else {
        let last = (screen.visible_families(0).len().div_ceil(columns) + columns).saturating_sub(2);
        for i in visible {
            let [x, y, cw, ch] = card_bounds(l, i, 0.);
            let card_el = memo_card(
                s,
                l,
                i,
                [x - left, y - top, cw, ch],
                focus.filter(|target| target.family() == Some(i)),
            );
            let vis_row = ((y - top - scroll).max(0.) / pitch) as usize;
            let focused = focus.is_some_and(|target| target.family() == Some(i));
            content = content.child(arrival::card(
                s,
                card_el,
                vis_row + i % columns,
                last,
                focused,
            ));
        }
    }
    if tv {
        board = board.child(
            l.rect(0., 0., w, h)
                .key("board-scroll")
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(content),
        );
    } else {
        board = board.child(content);
    }
    finish(board, s, w, h, retry)
}

pub(super) fn finish(mut board: El, s: &Guide, w: f32, h: f32, retry: bool) -> El {
    let l = s.layout.region(s.layout.m.guide);
    let screen = &s.screen;
    if let Some(notice) = screen.notice() {
        let top = l.m.board.board(screen.mode()).row_top;
        board = board.child(panel(l, w, top, notice, retry));
    }
    if !l.translucent && s.form != sparrow_guide_session::FormFactor::Television {
        board = board.child(
            l.rect(0., h - 12., w, 12.)
                .gradient(Color::srgb(INK).alpha(0.), Color::srgb(INK)),
        );
    }
    let y = screen.footer_top();
    if !screen.families().is_empty() && y < h {
        if screen.retry_available() {
            let height = NOW_RETAINED_RETRY_HEIGHT;
            let button = footer_retry_bounds([0., 0., w, height]);
            board = board.child(
                l.rect(0., y, w, height)
                    .radius(l.px(8.))
                    .fill(l.surface(PANEL))
                    .center_y()
                    .pl(l.px(FOOTER_PADDING))
                    .child(
                        l.text(
                            "The guide could not update. These are the last loaded channels.",
                            SAIRA,
                            18.,
                            26.,
                            400.,
                        )
                        .color(Color::srgba(DIM)),
                    )
                    .child(retry_button(l, button, retry)),
            );
        } else if let Some(status @ (PageStatus::Loading | PageStatus::Ready)) =
            screen.page_status()
        {
            let label = if status == PageStatus::Loading {
                "Loading more channels…"
            } else {
                "More channels"
            };
            board = board.child(
                l.rect(0., y, w, NOW_MORE_HEIGHT)
                    .justify_center()
                    .child(action(l, el(), label, false)),
            );
        }
    }
    board
}

fn memo_card(s: &Guide, l: Layout, index: usize, bounds: [f32; 4], focus: Option<NowFocus>) -> El {
    let screen = &s.screen;
    let family = &screen.families()[index];
    let (preferred, source) = family.preferred_with_schedule(screen.variant_preferences());
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let hovered = !tv && s.hover.and_then(NowFocus::family) == Some(index) && focus.is_none();
    let tint = s
        .marker
        .as_ref()
        .filter(|m| m.matches(family))
        .map(|m| (m.base, m.elapsed, m.edge));
    let icon_id = family_icon(family)
        .and_then(|i| s.icons.get(i))
        .map(|i| i.id);
    let starting = s
        .rollover
        .as_ref()
        .is_some_and(|(r, _)| r.includes(source.channel().id()));
    let version = (
        (
            screen.generation(),
            screen.selected_lane(),
            family.number(),
            preferred.channel().id(),
            index,
            bounds[0].to_bits(),
            bounds[1].to_bits(),
        ),
        (
            focus,
            hovered,
            tint,
            icon_id,
            screen.viewing_instant().map(|t| t.timestamp()),
            s.now.timestamp().div_euclid(60),
            s.now.offset().local_minus_utc(),
        ),
        (
            s.minute_turn.is_some(),
            starting,
            tv,
            s.backdrop() != GuideBackdrop::AuroraDrift,
            l.memo_key(),
        ),
    );
    rune::memo(format!("card-{index}"), version, || {
        let rect = l.rect(bounds[0], bounds[1], bounds[2], bounds[3]);
        card(s, l, index, rect, focus)
    })
}

fn card(s: &Guide, l: Layout, index: usize, rect: El, focus: Option<NowFocus>) -> El {
    let screen = &s.screen;
    let family = &screen.families()[index];
    let focused = matches!(focus, Some(NowFocus::Channel(_)));
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let hovered = !tv && s.hover.and_then(NowFocus::family) == Some(index) && focus.is_none();
    let mut card = rect
        .radius(l.px(8.))
        .role("button")
        .label(family.title().to_owned())
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.click(NowFocus::Channel(index), tx));
    if !tv {
        card = card.on_hover_change(move |s: &mut Guide, inside, _| {
            if inside {
                s.layout.focus_visible = false;
                s.hover = Some(NowFocus::Channel(index));
            } else if s.hover == Some(NowFocus::Channel(index)) {
                s.hover = None;
            }
        });
    }
    card = if l.compact_pocket() {
        pocket::channel(s, l, index, focused, hovered, card)
    } else {
        wide_card(s, l, index, focused, hovered, card)
    };
    quality_tags(s, l, index, focus, hovered, card)
}

fn wide_card(s: &Guide, l: Layout, index: usize, focused: bool, hovered: bool, mut card: El) -> El {
    let screen = &s.screen;
    let family = &screen.families()[index];
    let tint = s.marker.as_ref().filter(|m| m.matches(family));
    let (base, meter) = if focused {
        (ACCENT, ACCENT_ELAPSED)
    } else if let Some(t) = tint {
        (t.base, t.elapsed)
    } else if hovered {
        (CARD_HOVER, CELL_ELAPSED)
    } else {
        (CELL, CELL_ELAPSED)
    };
    let (_, source) = family.preferred_with_schedule(screen.variant_preferences());
    let programmes = source.programmes();
    let viewing = screen.viewing_instant();
    let instant = viewing.unwrap_or(s.now.to_utc());
    let offset = *s.now.offset();
    let live = programme_at(programmes, instant);
    let subtitle = next_after(programmes, instant)
        .map(|p| {
            format!(
                "{} {}",
                clock_time_at(p.starts_at(), offset),
                programme_title(p)
            )
        })
        .or_else(|| programmes.is_empty().then(|| "No guide data.".into()));
    let icon = family_icon(family).and_then(|i| s.icons.get(i));
    let caption = if live.is_some() || icon.is_some() {
        28.
    } else {
        0.
    };
    let last = if live.is_some() || subtitle.is_some() {
        26.
    } else {
        0.
    };
    let height = l.m.board.now.row_height;
    let top = (height - caption - TITLE_HEIGHT - last - LINE_GAP * 2.) / 2.;
    let title_y = top + caption + LINE_GAP;
    let count = family.quality_variants().count();
    let ink = Color::srgba(if focused { ON_ACCENT_DIM } else { DIM });
    let r = l.px(8.);
    let solid_board = s.backdrop() != GuideBackdrop::AuroraDrift;
    card = card.fill(l.board_surface(base, solid_board));
    let mut needs_clip = false;
    if let Some(p) = live.filter(|_| viewing.is_none()) {
        let col_w = l.column_width();
        let width = col_w * elapsed_fraction(p, instant) as f32;
        if width < 8. {
            needs_clip = true;
        }
        let right_r = if width >= col_w - 8. { r } else { 0. };
        card = card.child(
            minute::meter(
                s,
                l.rect(0., 0., width, height)
                    .key(format!("progress-{index}"))
                    .corners([r, right_r, right_r, r]),
            )
            .fill(l.board_surface(meter, solid_board)),
        );
    }
    if focused && let Some(t) = tint {
        needs_clip = true;
        card = card.child(l.rect(0., 0., 5., height).fill(Color::srgb(t.edge)));
    }
    let starting = s
        .rollover
        .as_ref()
        .is_some_and(|(r, _)| r.includes(source.channel().id()));
    if starting {
        needs_clip = true;
        card = card.child(minute::sweep(l, focused, index));
    }
    if needs_clip {
        card = card.clip_rounded(r);
    }
    if caption > 0. {
        let mut line = l
            .rect(
                CONTENT_X,
                top,
                content_width(l) - (count.max(1) as f32 * QUALITY_CHIP_PITCH + 6.),
                28.,
            )
            .center_y()
            .gap(l.px(10.));
        if icon.is_some() {
            line = line.child(
                l.text(family.number().to_string(), SAIRA, 18., 28., 600.)
                    .color(if focused { Color::srgb(ON_ACCENT) } else { ink }),
            );
        }
        if live.is_some() {
            line = line.child(
                l.text(family.title(), SAIRA, 18., 28., 400.)
                    .color(ink)
                    .truncate(),
            );
        }
        if starting {
            line = line.child(minute::badge(l, focused, index));
        }
        card = card.child(line);
    }
    let title = live.map_or_else(|| family.title().to_owned(), programme_title);
    let color = if focused {
        Color::srgb(ON_ACCENT)
    } else if live.is_some() {
        Color::srgb(TEXT)
    } else {
        ink
    };
    card = card
        .child(plate(l, Plate::Now, family.number(), focused, icon).absolute(l.px(14.), l.px(23.)))
        .child(
            l.text(
                title,
                SAIRA_TITLE,
                31.,
                TITLE_HEIGHT,
                if live.is_some() { 650. } else { 600. },
            )
            .absolute(l.px(CONTENT_X), l.px(title_y))
            .size(l.px(content_width(l)), l.px(TITLE_HEIGHT))
            .color(color)
            .truncate(),
        );
    if last > 0. {
        let mut line = l
            .rect(
                CONTENT_X,
                title_y + TITLE_HEIGHT + LINE_GAP,
                content_width(l),
                26.,
            )
            .center_y()
            .gap(l.px(12.));
        if let Some(label) = subtitle {
            line = line.child(
                l.text(label, SAIRA, 18., 26., 400.)
                    .color(ink)
                    .truncate()
                    .grow(1.),
            );
        } else {
            line = line.child(el().grow(1.));
        }
        if let Some(p) = live {
            line = line.child(
                l.text(
                    remaining_at(p, instant, offset, viewing.is_some()),
                    SAIRA,
                    18.,
                    26.,
                    400.,
                )
                .color(ink),
            );
        }
        card = card.child(line);
    }
    card
}

fn quality_tags(
    s: &Guide,
    l: Layout,
    index: usize,
    focus: Option<NowFocus>,
    hovered: bool,
    mut card: El,
) -> El {
    let screen = &s.screen;
    let family = &screen.families()[index];
    let (preferred, source) = family.preferred_with_schedule(screen.variant_preferences());
    let count = family.quality_variants().count();
    let height = l.m.board.now.row_height;
    let focused = matches!(focus, Some(NowFocus::Channel(_))) && !l.compact_pocket();
    let solid_board = s.backdrop() != GuideBackdrop::AuroraDrift && !l.compact_pocket();
    let (base_bg, meter_bg, progress_w) = if solid_board {
        let tint = s.marker.as_ref().filter(|m| m.matches(family));
        let (base, meter) = if focused {
            (ACCENT, ACCENT_ELAPSED)
        } else if let Some(t) = tint {
            (t.base, t.elapsed)
        } else if hovered {
            (CARD_HOVER, CELL_ELAPSED)
        } else {
            (CELL, CELL_ELAPSED)
        };
        let viewing = screen.viewing_instant();
        let instant = viewing.unwrap_or(s.now.to_utc());
        let pw = if viewing.is_none() {
            programme_at(source.programmes(), instant).map_or(0., |p| {
                l.column_width() * elapsed_fraction(p, instant) as f32
            })
        } else {
            0.
        };
        (
            Some(l.board_surface(base, true)),
            Some(l.board_surface(meter, true)),
            pw,
        )
    } else {
        (None, None, 0.)
    };
    for (chip, row) in family.quality_variants().enumerate() {
        let Some(quality) = row.channel().variant().map(|v| v.quality()) else {
            continue;
        };
        let chip_focus = focus
            == Some(NowFocus::Variant {
                family: index,
                chip,
            });
        let [x, y, _, _] = card_chip_bounds([0., 0., l.column_width(), height], count, chip);
        let chip_bg = if x + QUALITY_CHIP_WIDTH * 0.5 < progress_w {
            meter_bg
        } else {
            base_bg
        };
        let mut tag = quality_chip_on(
            l,
            quality,
            row.channel().id() == preferred.channel().id(),
            focused,
            chip_focus,
            count == 1,
            chip_bg,
        )
        .absolute(l.px(x), l.px(y));
        if count > 1 {
            if s.form != sparrow_guide_session::FormFactor::Television {
                tag = tag.control_hover();
            }
            tag = tag.pressable().on_press(move |s: &mut Guide, tx: &mut Tx| {
                s.click(
                    NowFocus::Variant {
                        family: index,
                        chip,
                    },
                    tx,
                );
            });
        }
        card = card.child(tag);
    }
    if matches!(focus, Some(NowFocus::Variant { .. })) {
        card = card.border(l.px(2.), Color::srgb(ACCENT));
    }
    if hovered {
        card = card.border(1., Color::srgba(HOVER_EDGE));
    }
    card
}

pub(super) fn quality_chip(
    layout: Layout,
    quality: ChannelQuality,
    selected: bool,
    card_focus: bool,
    chip_focus: bool,
    lone: bool,
) -> El {
    quality_chip_on(
        layout, quality, selected, card_focus, chip_focus, lone, None,
    )
}

pub(super) fn quality_chip_on(
    layout: Layout,
    quality: ChannelQuality,
    selected: bool,
    card_focus: bool,
    chip_focus: bool,
    lone: bool,
    opaque_bg: Option<Color>,
) -> El {
    let (ink, mut fill, mut rim) = match (chip_focus, card_focus, selected) {
        (true, _, _) => (Color::srgb(ON_ACCENT), Color::srgb(ACCENT), Color::srgba(0)),
        (false, true, true) => (
            Color::srgb(ON_ACCENT),
            Color::srgba(ON_ACCENT << 8 | 0x1a),
            Color::srgba(ON_ACCENT_DIM),
        ),
        (false, true, false) => (
            Color::srgba(ON_ACCENT_DIM),
            Color::srgba(0),
            Color::srgba(ON_ACCENT << 8 | 0x4d),
        ),
        (false, false, true) => (
            Color::srgb(TEXT),
            Color::srgba(TEXT << 8 | 0x24),
            Color::srgba(TEXT << 8 | 0x99),
        ),
        (false, false, false) => (
            Color::srgba(TEXT << 8 | 0xbd),
            Color::srgba(0),
            Color::srgba(TEXT << 8 | 0x42),
        ),
    };
    let label = match quality {
        ChannelQuality::Sd => "SD",
        ChannelQuality::Hd => "HD",
        ChannelQuality::Fhd => "FHD",
        ChannelQuality::Uhd => "UHD",
    };
    let mut tag = el()
        .size(
            layout.px(QUALITY_CHIP_WIDTH),
            layout.px(QUALITY_CHIP_HEIGHT),
        )
        .center()
        .pt(layout.px(2.))
        .radius(layout.px(5.));
    if !lone {
        if let Some(bg) = opaque_bg {
            fill = layout::blend_over(fill, bg);
            if rim.a > 0. {
                rim = layout::blend_over(rim, bg);
                tag = tag.border(layout.px(1.5), rim).fill(fill);
            } else {
                tag = tag.fill(fill);
            }
        } else {
            tag = tag.border(layout.px(1.5), rim).fill(fill);
        }
    }
    tag.child(layout.text(label, SAIRA, 16., 16., 700.).color(ink))
}

fn panel(l: Layout, width: f32, top: f32, notice: ScreenNotice, focused: bool) -> El {
    use ScreenNotice::*;
    let (title, detail) = match notice {
        Loading => ("Opening the guide", "Loading channels and programme times."),
        NotConfigured => (
            "Add your sources",
            "Open Sources to set up this device before browsing.",
        ),
        CatalogUnavailable => (
            "Waiting for the first catalog",
            "The sources have not loaded yet.",
        ),
        Empty => ("No channels here", "This group has no channels right now."),
        AllGroupsHidden => (
            "Every group is hidden",
            "Open Choose groups and show a group to fill the guide.",
        ),
        ReadFailed => (
            "The guide is unavailable",
            "Zippa could not reach the guide.",
        ),
    };
    let retry = notice == ReadFailed;
    let y = if retry {
        NOTICE_RETRY_TOP - NOTICE_RETRY_GAP - NOTICE_COPY_HEIGHT
    } else {
        (NOTICE_HEIGHT - NOTICE_COPY_HEIGHT) / 2.
    };
    let mut panel = l
        .rect(0., top, width, NOTICE_HEIGHT)
        .child(l.rect(0., y, width, 47.2).center().child(l.text(
            title,
            SAIRA_NOTICE,
            30.,
            47.2,
            700.,
        )))
        .child(
            l.rect(0., y + 59.2, width, 31.5).center().child(
                l.text(detail, SAIRA, 21., 31.5, 400.)
                    .color(Color::srgba(DIM)),
            ),
        );
    if retry {
        panel = panel.child(retry_button(
            l,
            notice_retry_bounds([0., 0., width, NOTICE_HEIGHT]),
            focused,
        ));
    }
    panel
}

fn retry_button(l: Layout, [x, y, w, h]: [f32; 4], focused: bool) -> El {
    action(l, l.rect(x, y, w, h), "Try again", focused)
        .key("retry")
        .on_press(|s: &mut Guide, tx: &mut Tx| {
            let target = if s.screen.timeline().is_some() {
                ScreenFocus::TimelineBoard(sparrow_tv_guide::timeline_focus::TimelineFocus::Retry)
            } else {
                ScreenFocus::Board(NowFocus::Retry)
            };
            s.activate_control(target, tx);
        })
}

fn action(l: Layout, rect: El, label: &str, focused: bool) -> El {
    rect.pressable()
        .control_hover()
        .h(l.px(ACTION_HEIGHT))
        .px(l.px(24.))
        .radius(l.px(27.))
        .center()
        .fill(l.surface(if focused { ACCENT } else { CELL_ELAPSED }))
        .child(
            l.text(label, SAIRA, 20., 28., 600.)
                .color(Color::srgb(if focused { ON_ACCENT } else { TEXT })),
        )
}

#[cfg(test)]
mod tests {
    use super::super::layout::{DesktopClass, PocketClass, Pointer, Profile};
    use super::*;

    #[test]
    fn card_text_contrasts_across_both_progress_fills() {
        let check = |bg: Color, ink: Color| {
            let a = bg.luminance();
            // Rune's default SDR surface composites in sRGB before decoding to linear light.
            let [r, g, b, _] = bg.premul_srgb(1.);
            let [ir, ig, ib, alpha] = ink.premul_srgb(1.);
            let blend = |base: f32, top: f32| ((top + base * (1. - alpha)) * 255.).round() as u8;
            let b = Color::srgb_u8(blend(r, ir), blend(g, ig), blend(b, ib)).luminance();
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(
                ratio >= 4.5,
                "Adjust programme text or fill for 4.5:1 contrast, got {ratio:.2}:1"
            );
        };
        for bg in [ACCENT, ACCENT_ELAPSED] {
            check(Color::srgb(bg), Color::srgb(ON_ACCENT));
            check(Color::srgb(bg), Color::srgba(ON_ACCENT_DIM));
        }
        for bg in [CELL, CELL_ELAPSED, CARD_HOVER, WASH] {
            check(Color::srgb(bg), Color::srgb(TEXT));
            check(Color::srgb(bg), Color::srgba(DIM));
        }
    }

    #[test]
    fn now_cards_keep_the_television_grid_and_tile_desktop_columns() {
        let tv = Layout::new(Profile::Tv, (1920., 1080.));
        assert_eq!(card_bounds(tv, 0, 0.), [40., 526., 606., 100.]);
        assert_eq!(card_bounds(tv, 4, 11.), [657., 626., 606., 100.]);

        let wide = Layout::new(Profile::Desktop(DesktopClass::Wide), (1920., 1080.));
        let first = card_bounds(wide, 0, 0.);
        let last = card_bounds(wide, 3, 0.);
        assert_eq!(first[1], last[1]);
        assert!((last[0] + last[2] - (wide.width - 40.)).abs() < 0.01);
        assert_eq!(card_bounds(wide, 4, 0.)[1], first[1] + 111.);
    }

    #[test]
    fn compact_rows_span_the_toolbar_plus_their_inset() {
        for (class, width, height) in [
            (PocketClass::Portrait, 412., 915.),
            (PocketClass::ShortLandscape, 915., 412.),
        ] {
            let layout = Layout::new(Profile::Pocket(class, Pointer::Coarse), (width, height));
            let guide = layout.region(layout.m.guide);
            let row = card_bounds(guide, 0, 0.);
            assert_eq!(row[0], 9.);
            assert!((row[0] + row[2] - (guide.width - 9.)).abs() < 0.01);
            // The chips end on the toolbar's right edge.
            let chip = card_chip_bounds(row, 3, 2);
            assert!((chip[0] + chip[2] - (guide.width - 27.)).abs() < 0.01);
        }
    }
}
