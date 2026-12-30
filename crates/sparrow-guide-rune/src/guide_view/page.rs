//! Shared page sizing, spacing and scroll indicators.
use super::{
    ACCENT, Layout,
    layout::{self, GUTTER, POCKET_GUTTER},
};
use rune::{Color, El, el};

pub(super) use layout::{BAND_TOP as HEAD, PAGE_GAP as GAP};
pub(super) const RADIUS: f32 = 16.;

/// The page, drawn larger in windows wider than a television's canvas.
pub(super) fn canvas(l: Layout) -> Layout {
    let mut page = l.region(l.m.safe);
    let scale = layout::page_scale(page.width);
    let geometry = &mut page.geometry;
    geometry.unit *= scale;
    geometry.origin = geometry.origin.map(|length| length / scale);
    geometry.width /= scale;
    geometry.height /= scale;
    page
}

pub(super) fn gutter(l: Layout) -> f32 {
    if l.compact_pocket() {
        POCKET_GUTTER
    } else {
        GUTTER
    }
}

/// The thumb follows the actual scroll offset, including pointer and wheel input.
pub(super) fn scroll_marker(
    g: Layout,
    key: &str,
    list: El,
    top: f32,
    inset: f32,
    centre_x: f32,
) -> (El, El) {
    let bounds = rune::Live::new([0.; 4]);
    let indicator = el()
        .key(format!("{key}-position"))
        .absolute(0., 0.)
        .inert()
        .live_rect(&bounds)
        .radius(g.px(3.))
        .fill(Color::srgb(ACCENT).alpha(0.74));
    let list = list.on_scroll_offset(move |pos| {
        let overflow = pos.max[1];
        let track = (pos.viewport[1] - g.px(2. * inset)).max(0.);
        if overflow < 1. || track == 0. {
            bounds.set([0.; 4]);
            return;
        }
        let fraction = pos.viewport[1] / (pos.viewport[1] + overflow);
        let length = (track * fraction).max(g.px(24.)).min(track);
        let progress = (pos.offset[1] / overflow).clamp(0., 1.);
        bounds.set([
            g.px(centre_x - 3.),
            g.px(top + inset) + progress * (track - length),
            g.px(6.),
            length,
        ]);
    });
    (list, indicator)
}
