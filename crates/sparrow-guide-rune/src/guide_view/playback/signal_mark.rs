use super::*;
use sparrow_guide_session::icons::{
    SIGNAL_INNER as INNER, SIGNAL_LOST, SIGNAL_OUTER as OUTER, SIGNAL_SLASH,
};
static ARCS: LazyLock<[Pixels; 2]> =
    LazyLock::new(|| [icons::mask(INNER, 192), icons::mask(OUTER, 192)]);
static LOST: LazyLock<[Pixels; 2]> = LazyLock::new(|| {
    [
        icons::mask(SIGNAL_LOST, 192),
        icons::mask(SIGNAL_SLASH, 192),
    ]
});
pub(super) fn dot(l: Layout, color: Color) -> El {
    el().size(l.px(14.), l.px(14.)).radius(l.px(7.)).fill(color)
}
/// The caption's mark. The tuning waves fold into its dot when the first picture arrives.
pub(super) fn caption(l: Layout, p: &PlaybackUi, focused: bool, reduced_motion: bool) -> El {
    const FOLD: &[Beat] = &[
        Beat::new(0.).opacity(0.75),
        Beat::new(0.36)
            .opacity(0.)
            .scale(0.35)
            .easing(Easing::cubic(0.25, 0.46, 0.45, 0.94)),
    ];
    const PULSE: &[Beat] = &[Beat::new(0.), Beat::new(0.19).scale(1.5), Beat::new(0.55)];
    let stage = p.stage();
    let mut mark = el().size(l.px(42.), l.px(24.));
    let searching = matches!(stage, Stage::Tuning | Stage::Reconnecting);
    if focused {
        let [x, y, w, h] = if searching {
            [0., 0., 42., 24.]
        } else {
            [11., 2., 20., 20.]
        };
        mark = mark.child(
            l.rect(x, y, w, h)
                .radius(l.px(h / 2.))
                .fill(Color::srgb(PANEL)),
        );
    }
    if searching {
        return mark.child(l.rect(1., 2., 40., 20.).child(waves(
            l,
            stage.color(),
            40. / 48.,
            !reduced_motion,
        )));
    }
    let dot = l
        .rect(16., 7., 10., 10.)
        .radius(l.px(5.))
        .fill(stage.color());
    if p.landing.is_none() {
        return mark.child(dot);
    }
    for (i, arc) in ARCS.iter().enumerate() {
        mark = mark.child(
            l.rect(1., 2., 40., 20.)
                .key(format!("land-{i}"))
                .pixels(arc)
                .pixels_tint(Color::srgb(ACCENT))
                .sequence(Sequence::new(FOLD)),
        );
    }
    mark.child(dot.key("land").sequence(Sequence::new(PULSE)))
}
pub(super) fn waves(l: Layout, color: Color, scale: f32, animate: bool) -> El {
    let w = 48. * scale;
    let h = 24. * scale;
    let mut mark = el().size(l.px(w), l.px(h)).center().child(dot(
        Layout {
            geometry: sparrow_guide_session::layout::Geometry {
                unit: l.unit * scale * 0.68,
                ..l.geometry
            },
            ..l
        },
        color,
    ));
    for (i, arc) in ARCS.iter().enumerate() {
        let arc = l.rect(0., 0., w, h).pixels(arc).pixels_tint(color);
        mark = mark.child(if animate {
            arc.looping(LoopSpec::opacity(1.1, i as f64 * 0.16, 0.2, 1.))
        } else {
            arc
        });
    }
    mark
}
/// The waves crossed out. It stays still, since a failed player can be left on for hours.
pub(super) fn lost(l: Layout, scale: f32) -> El {
    let size = 48. * scale;
    let [waves, slash] = &*LOST;
    l.icon(waves, size, Color::srgba(DIM))
        .child(l.icon(slash, size, Stage::Failed.color()).absolute(0., 0.))
}
