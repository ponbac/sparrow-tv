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
    let programmes = s.screen.families()[family].programmes(s.screen.variant_preferences());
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
        let h = height - 8.;
        let fade = if l.translucent { 0. } else { RIGHT_FADE };
        let w = appearance.width.min(width - x + fade);
        let now = s.now.to_utc();
        let live = p.starts_at() <= now && now < p.ends_at();
        let base = match (focused, live) {
            (true, _) => Color::srgb(ACCENT),
            (false, true) => l.surface(CELL_ELAPSED),
            (false, false) => l.surface(CELL),
        };
        let mut tile = button(
            l.rect(x, 4., w, h)
                .key(format!("programme-{family}-{cell}"))
                .frame_motion(motion())
                .label(programme_title(p))
                .radius(l.px(8.))
                .clip_rounded(l.px(8.)),
            ScreenFocus::TimelineBoard(target),
        );
        tile = if placement.cut_at_start {
            tile.hover_brightness(1.16)
        } else {
            tile.border(1., Color::TRANSPARENT)
                .hover_border(Color::srgba(HOVER_EDGE))
        };
        let fill = |color| {
            let rect = l.rect(0., 0., w, h);
            if placement.cut_at_start {
                let tip = 12_f32.min(w / 2.);
                rect.shape(
                    Shape::new()
                        .view_box(w, h)
                        .fill([[0., h / 2.], [tip, 0.], [w, 0.], [w, h], [tip, h]], color),
                )
            } else {
                rect.fill(color)
            }
        };
        tile = tile.child(fill(base));
        if live && let Some(fraction) = axis.elapsed_fraction(p, now) {
            let elapsed = (fraction as f32 * appearance.width).min(w);
            let color = if focused {
                Color::srgb(ACCENT_ELAPSED)
            } else {
                l.surface(WASH)
            };
            tile = tile.child(
                l.rect(0., 0., elapsed, h)
                    .key(format!("elapsed-{family}-{cell}"))
                    .frame_motion(motion())
                    .clip_soft(0.)
                    .child(fill(color)),
            );
        }
        let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
        tile = match appearance.content {
            ProgrammeCellContent::Chevron => tile.child(
                l.icon(
                    &icons::CHEVRON_LEFT,
                    21.,
                    if focused { ink } else { Color::srgba(DIM) },
                )
                .absolute(l.px((w - 21.) / 2. + 4.), l.px((h - 21.) / 2.)),
            ),
            ProgrammeCellContent::Text => {
                let y = (h - 44.3) / 2.;
                tile.child(
                    l.rect(14., y, w - 28., 15.).child(
                        l.text(clock_time(p.starts_at()), SAIRA, 15., 15., 400.)
                            .color(Color::srgba(if focused { ON_ACCENT_DIM } else { DIM }))
                            .truncate(),
                    ),
                )
                .child(
                    l.rect(14., y + 19., w - 28., 25.3).child(
                        l.text(programme_title(p), "Sparrow Guide 82", 22., 25.3, 650.)
                            .color(ink)
                            .truncate(),
                    ),
                )
            }
        };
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
