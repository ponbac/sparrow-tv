use super::layout::CARD_GAP;
use super::{
    channel_icon::{Plate, family_icon, plate},
    *,
};
use crate::Guide;
use chrono::{DateTime, Utc};
use rune::{Color, El, Tx, el};
use sparrow_core::{ChannelQuality, ChannelSummary, GuideProgramme};
use sparrow_guide_session::playback::quality_name;
use sparrow_tv_guide::{
    PageStatus,
    guide_screen::{NOW_MORE_HEIGHT, NOW_RETAINED_RETRY_HEIGHT, ScreenFocus, ScreenNotice},
    now_focus::NowFocus,
    time::{elapsed_fraction, minutes_left, next_after, programme_at},
};
const CONTENT_X: f32 = 96.;
const TITLE_HEIGHT: f32 = 35.65;
const LINE_GAP: f32 = 4.;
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

pub(super) fn remaining(
    programme: &GuideProgramme,
    instant: DateTime<Utc>,
    viewing: bool,
    language: Language,
) -> String {
    if viewing {
        format!(
            "{}–{}",
            clock_time(programme.starts_at()),
            clock_time(programme.ends_at())
        )
    } else {
        minutes_left_label(minutes_left(programme.ends_at(), instant), language)
    }
}

pub(super) fn minutes_left_label(minutes: i64, language: Language) -> String {
    say!(language, "{minutes} min left", "{minutes} min kvar")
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
    if s.band.slide.is_settled() {
        // Paint the focused card last (cards are non-overlapping) so changing focus during
        // vertical scrolling never breaks Rune's monotonic two-pointer ScrollBlit matcher.
        let mut selected = None;
        for i in visible {
            let [x, y, cw, ch] = card_bounds(l, i, 0.);
            let focused = focus == Some(NowFocus::Channel(i));
            let el = memo_card(s, l, i, [x - left, y - top, cw, ch], focused);
            if focused {
                selected = Some(el);
            } else {
                content = content.child(el);
            }
        }
        if let Some(el) = selected {
            content = content.child(el);
        }
    } else {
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
                    focus == Some(NowFocus::Channel(i)),
                ));
            }
            content = content.child(s.band.slide.row_item(
                &format!("slide-row-{row_idx}"),
                vis_row,
                row_el,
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
                            text(
"The guide could not update. These are the last loaded channels.",
"Guiden kunde inte uppdateras. Det här är de senast hämtade kanalerna.",
),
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
                text("Loading more channels…", "Hämtar fler kanaler…")
            } else {
                text("More channels", "Fler kanaler")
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

fn memo_card(s: &Guide, l: Layout, index: usize, bounds: [f32; 4], focused: bool) -> El {
    let screen = &s.screen;
    let family = &screen.families()[index];
    let (preferred, source) = family.preferred_with_schedule(screen.variant_preferences());
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let hovered = !tv && s.hover == Some(NowFocus::Channel(index)) && !focused;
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
            focused,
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
        card(s, l, index, rect, focused)
    })
}

fn card(s: &Guide, l: Layout, index: usize, rect: El, focused: bool) -> El {
    let screen = &s.screen;
    let family = &screen.families()[index];
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let hovered = !tv && s.hover == Some(NowFocus::Channel(index)) && !focused;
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
    if hovered {
        card = card.child(outline(l, 1., Color::srgba(HOVER_EDGE)));
    }
    card
}

/// A card edge painted above the programme progress fill. The card's own border
/// sits below its children, so the fill would cover part of it.
pub(super) fn outline(l: Layout, width: f32, color: Color) -> El {
    l.rect(0., 0., l.column_width(), l.m.board.now.row_height)
        .radius(l.px(8.))
        .border(l.px(width), color)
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
    let (preferred, source) = family.preferred_with_schedule(screen.variant_preferences());
    let quality = quality_label(l, preferred.channel(), focused);
    let programmes = source.programmes();
    let viewing = screen.viewing_instant();
    let instant = viewing.unwrap_or(s.now.to_utc());
    let live = programme_at(programmes, instant);
    let subtitle = next_after(programmes, instant)
        .map(|p| format!("{} {}", clock_time(p.starts_at()), programme_title(p)))
        .or_else(|| {
            programmes.is_empty().then(|| {
                let none = text("No guide data.", "Ingen programinformation.");
                none.get(l.language).to_owned()
            })
        });
    let icon = family_icon(family).and_then(|i| s.icons.get(i));
    let caption = if live.is_some() || icon.is_some() || quality.is_some() {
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
            .rect(CONTENT_X, top, content_width(l), 28.)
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
                l.text(family.title().to_owned(), SAIRA, 18., 28., 400.)
                    .color(ink)
                    .truncate()
                    .shrink(),
            );
        }
        if starting {
            line = line.child(minute::badge(l, focused, index));
        }
        if let Some(quality) = quality {
            line = line.child(el().grow(1.)).child(quality);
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
                    remaining(p, instant, viewing.is_some(), l.language),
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

/// The quality a Channel plays in, as plain text.
pub(super) fn quality_label(l: Layout, channel: &ChannelSummary, on_accent: bool) -> Option<El> {
    let quality = channel.variant()?.quality();
    Some(
        l.text(quality_name(quality).to_owned(), SAIRA, 16., 28., 700.)
            .color(Color::srgb(if on_accent { ON_ACCENT } else { TEXT })),
    )
}

/// The qualities a Channel comes in: chips with the selected one filled, or
/// plain text when there is no choice.
pub(super) fn quality_tags<'a>(
    l: Layout,
    channels: impl Iterator<Item = &'a ChannelSummary>,
    selected: &ChannelSummary,
    on_accent: bool,
) -> Option<El> {
    let channels: Vec<_> = channels.collect();
    if let [only] = channels[..] {
        return quality_label(l, only, on_accent);
    }
    let chips = channels.into_iter().filter_map(|channel| {
        let quality = channel.variant()?.quality();
        let selected = channel.id() == selected.id();
        Some(quality_chip(l, quality, selected, on_accent))
    });
    Some(el().gap(l.px(4.)).children(chips))
}

/// One of several Quality Variants, outlined, with the selected one filled.
pub(super) fn quality_chip(
    l: Layout,
    quality: ChannelQuality,
    selected: bool,
    on_accent: bool,
) -> El {
    let (ink, fill, rim) = match (on_accent, selected) {
        (true, true) => (
            Color::srgb(ON_ACCENT),
            Color::srgba(ON_ACCENT << 8 | 0x1a),
            Color::srgba(ON_ACCENT_DIM),
        ),
        (true, false) => (
            Color::srgba(ON_ACCENT_DIM),
            Color::srgba(0),
            Color::srgba(ON_ACCENT << 8 | 0x4d),
        ),
        (false, true) => (
            Color::srgb(TEXT),
            Color::srgba(TEXT << 8 | 0x24),
            Color::srgba(TEXT << 8 | 0x99),
        ),
        (false, false) => (
            Color::srgba(TEXT << 8 | 0xbd),
            Color::srgba(0),
            Color::srgba(TEXT << 8 | 0x42),
        ),
    };
    el().size(l.px(48.), l.px(28.))
        .center()
        .pt(l.px(2.))
        .radius(l.px(5.))
        .border(l.px(1.5), rim)
        .fill(fill)
        .child(
            l.text(quality_name(quality).to_owned(), SAIRA, 16., 16., 700.)
                .color(ink),
        )
}

fn panel(l: Layout, width: f32, top: f32, notice: ScreenNotice, focused: bool) -> El {
    use ScreenNotice::*;
    let (title, detail) = match notice {
        Loading => (
            arrival::OPENING,
            text(
                "Loading channels and programme times.",
                "Hämtar kanaler och programtider.",
            ),
        ),
        NotConfigured => (
            text("Add your sources", "Lägg till dina källor"),
            text(
                "Open Settings to set up this device before browsing.",
                "Öppna Inställningar för att komma igång.",
            ),
        ),
        CatalogUnavailable => (
            text("Waiting for the first catalog", "Väntar på kanalerna"),
            text(
                "The sources have not loaded yet.",
                "Källorna har inte hämtats än.",
            ),
        ),
        Empty => (
            text("No channels here", "Inga kanaler här"),
            text(
                "This group has no channels right now.",
                "Den här gruppen har inga kanaler just nu.",
            ),
        ),
        AllGroupsHidden => (
            text("Every group is hidden", "Alla grupper är dolda"),
            text(
                "Open Choose groups and show a group to fill the guide.",
                "Öppna Välj grupper och visa en grupp för att fylla guiden.",
            ),
        ),
        ReadFailed => (
            text("The guide is unavailable", "Guiden är inte tillgänglig"),
            text(
                "Zippa could not reach the guide.",
                "Zippa kunde inte nå guiden.",
            ),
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
    action(l, l.rect(x, y, w, h), TRY_AGAIN, focused)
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

fn action(l: Layout, rect: El, label: Text, focused: bool) -> El {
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
        }
    }
}
