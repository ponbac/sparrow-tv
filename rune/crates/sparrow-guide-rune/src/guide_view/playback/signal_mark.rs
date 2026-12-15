use super::*;
use sparrow_guide_session::icons::{SIGNAL_INNER as INNER, SIGNAL_OUTER as OUTER};
static ARCS: LazyLock<[Pixels; 2]> =
    LazyLock::new(|| [icons::mask(INNER, 192), icons::mask(OUTER, 192)]);
pub(super) fn dot(l: Layout, color: Color) -> El {
    el().size(l.px(14.), l.px(14.)).radius(l.px(7.)).fill(color)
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
