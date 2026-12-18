use super::*;
use rune::Shape;
use sparrow_tv_guide::time::ProgrammeCellContent;

pub(super) fn track(
    s: &Guide,
    l: Layout,
    axis: Timeline,
    family: usize,
    focus: Option<TimelineFocus>,
) -> El {
    let width = track_width(l);
    let height = l.m.board.timeline.row_height;
    let mut track = l.rect(CHANNEL_WIDTH, 0., width, height).clip_soft(0.);
    let (_, source) =
        s.screen.families()[family].preferred_with_schedule(s.screen.variant_preferences());
    let source_id = source.channel().id();
    let programmes = source.programmes();
    if programmes.is_empty() {
        return track.child(
            l.rect(0., 4., width - 6., height - 8.)
                .radius(l.px(8.))
                .border(l.px(1.), Color::srgba(FAINT))
                .pl(l.px(13.))
                .center_y()
                .child(
                    l.text(
                        "No guide data. The channel still plays.",
                        SAIRA,
                        18.,
                        26.,
                        400.,
                    )
                    .color(Color::srgba(MUTE))
                    .truncate(),
                ),
        );
    }
    let tv = s.form == sparrow_guide_session::FormFactor::Television;
    let solid_board = s.backdrop() != GuideBackdrop::AuroraDrift;
    let now = s.now.to_utc();
    let offset = *s.now.offset();
    let fade = if l.translucent { 0. } else { RIGHT_FADE };
    let h = height - 8.;
    let r = l.px(8.);
    let generation = s.screen.generation();
    let lane = s.screen.selected_lane();
    let family_num = s.screen.families()[family].number();
    let mut selected = None;
    for (cell, p) in programmes.iter().enumerate() {
        let target = TimelineFocus::Programme { family, cell };
        let focused = focus == Some(target);
        let Some(placement) = axis.placement(p) else {
            continue;
        };
        let Some(appearance) = placement.cell_appearance(width, focused) else {
            continue;
        };
        let x = placement.left_fraction as f32 * width;
        // Keep tile width independent of horizontal pan position `x` for cells that extend
        // past the right viewport edge (`track` already clips at `width`), so panning reuses
        // memoized text shaping instead of re-shaping every right-edge cell on every step.
        let w = appearance.width.min(width + fade);
        let live = p.starts_at() <= now && now < p.ends_at();
        let elapsed = if live {
            axis.elapsed_fraction(p, now)
                .map(|fraction| (fraction as f32 * appearance.width).min(w))
        } else {
            None
        };
        let mut tile_rect = l
            .rect(x, 4., w, h)
            .key(format!("programme-{family}-{cell}"))
            .label(programme_title(p))
            .radius(r);
        if !tv {
            tile_rect = tile_rect
                .border(l.px(1.), Color::TRANSPARENT)
                .hover_border(Color::srgba(HOVER_EDGE));
        }
        let tile_outer = button(tile_rect, ScreenFocus::TimelineBoard(target), tv);
        let content_kind: u8 = match appearance.content {
            ProgrammeCellContent::Chevron => 0,
            ProgrammeCellContent::Text => 1,
        };
        let w_tenths = (w * 10.).round() as i32;
        let elapsed_tenths = elapsed.map(|e| (e * 10.).round() as i32);
        let version = (
            (
                generation,
                lane,
                family_num,
                source_id,
                p.starts_at().timestamp(),
                p.ends_at().timestamp(),
                focused,
                live,
            ),
            (
                placement.cut_at_start,
                content_kind,
                w_tenths,
                elapsed_tenths,
                s.minute_turn.is_some(),
                offset.local_minus_utc(),
                solid_board,
                l.memo_key(),
            ),
        );
        let body = rune::memo(format!("prog-body-{family}-{cell}"), version, || {
            let base = match (focused, live) {
                (true, _) => Color::srgb(ACCENT),
                (false, true) => l.board_surface(CELL_ELAPSED, solid_board),
                (false, false) => l.board_surface(CELL, solid_board),
            };
            let mut body = l.rect(0., 0., w, h).radius(r);
            if placement.cut_at_start {
                let tip = 12_f32.min(w / 2.);
                let cut_shape = |color| {
                    l.rect(0., 0., w, h).shape(
                        Shape::new()
                            .view_box(w, h)
                            .fill([[0., h / 2.], [tip, 0.], [w, 0.], [w, h], [tip, h]], color),
                    )
                };
                body = body.clip_rounded(r).child(cut_shape(base));
                if let Some(el_w) = elapsed {
                    let color = if focused {
                        Color::srgb(ACCENT_ELAPSED)
                    } else {
                        l.board_surface(WASH, solid_board)
                    };
                    body = body.child(
                        minute::meter(
                            s,
                            l.rect(0., 0., el_w, h)
                                .key(format!("elapsed-{family}-{cell}")),
                        )
                        .clip_soft(0.)
                        .child(cut_shape(color)),
                    );
                }
            } else {
                body = body.fill(base);
                if let Some(el_w) = elapsed {
                    let color = if focused {
                        Color::srgb(ACCENT_ELAPSED)
                    } else {
                        l.board_surface(WASH, solid_board)
                    };
                    if el_w < 8. {
                        body = body.clip_rounded(r);
                    }
                    let right_r = if el_w >= w - 8. { r } else { 0. };
                    body = body.child(
                        minute::meter(
                            s,
                            l.rect(0., 0., el_w, h)
                                .key(format!("elapsed-{family}-{cell}"))
                                .corners([r, right_r, right_r, r]),
                        )
                        .fill(color),
                    );
                }
            }
            let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
            match appearance.content {
                ProgrammeCellContent::Chevron => body.child(
                    l.icon(
                        &icons::CHEVRON_LEFT,
                        21.,
                        if focused { ink } else { Color::srgba(DIM) },
                    )
                    .absolute(l.px((w - 21.) / 2. + 4.), l.px((h - 21.) / 2.)),
                ),
                ProgrammeCellContent::Text => {
                    let y = (h - 44.3) / 2.;
                    body.child(
                        l.text(clock_time(p.starts_at()), SAIRA, 15., 15., 400.)
                            .absolute(l.px(14.), l.px(y))
                            .size(l.px((w - 28.).max(0.)), l.px(15.))
                            .color(Color::srgba(if focused { ON_ACCENT_DIM } else { DIM }))
                            .truncate(),
                    )
                    .child(
                        l.text(programme_title(p), "Sparrow Guide 82", 22., 25.3, 650.)
                            .absolute(l.px(14.), l.px(y + 19.))
                            .size(l.px((w - 28.).max(0.)), l.px(25.3))
                            .color(ink)
                            .truncate(),
                    )
                }
            }
        });
        let tile = tile_outer.child(body);
        if focused {
            selected = Some(tile);
        } else {
            track = track.child(tile);
        }
    }
    if let Some(tile) = selected {
        track = track.child(tile);
    }
    track
}
