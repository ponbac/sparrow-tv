use super::*;
use sparrow_core::ChannelDirection;

const OUT_QUINT: Easing = Easing::cubic(0.22, 1., 0.36, 1.);

fn roll(el: El, p: &PlaybackUi, distance: f32) -> El {
    let el = el.instant_changes();
    let Some((direction, _)) = p.roll else {
        return el
            .transition(Transition::identity())
            .transition_motion(Anim::INSTANT, Anim::INSTANT);
    };
    let y = if direction == ChannelDirection::Next {
        distance
    } else {
        -distance
    };
    el.transition(
        Transition::asymmetric(Transition::offset(0., y), Transition::offset(0., -y))
            .combined(Transition::opacity()),
    )
    .transition_motion(Curve::tween(0.34, OUT_QUINT), Curve::tween(0.34, OUT_QUINT))
}
pub(super) fn number(l: Layout, p: &PlaybackUi, n: u32, font: f32, h: f32, ink: Color) -> El {
    let value = n.to_string();
    let width = (value.len() as f32 * font * 0.63).min(font * 3.);
    let label = l
        .text(value, SAIRA_CLOCK, font, h, 600.)
        .color(ink)
        .key(format!("station-{n}"))
        .truncate();
    // The caption gains and loses its mark. Without a key the number would roll again.
    el().key("station-number")
        .size(l.px(width), l.px(h))
        .center()
        .clip_soft(0.)
        .animated_changes()
        .child(roll(label, p, l.px(h)))
}
pub(super) fn neighbour(l: Layout, p: &PlaybackUi, i: usize) -> El {
    let mut line = row().center_y().gap(l.px(16.));
    if let Some((n, title)) = p.station().and_then(|s| s.reel[i].as_ref()) {
        line = line
            .child(
                l.text(
                    if i == 0 { "▲" } else { "▼" }.to_owned(),
                    SAIRA,
                    24.,
                    32.,
                    500.,
                )
                .color(Color::srgb(ACCENT)),
            )
            .child(l.text(n.to_string(), SAIRA_CLOCK, 26., 32., 600.))
            .child(
                l.text(title.clone(), SAIRA, 26., 38., 500.)
                    .truncate()
                    .shrink()
                    .color(Color::srgba(DIM)),
            );
    }
    line
}
