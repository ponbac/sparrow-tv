use super::Layout;
use rune::{Color, El, Pixels, SurfaceFit};
pub(super) fn picture(l: Layout, pixels: &Pixels) -> El {
    let [x, y, w, h] = l.m.dock;
    l.rect(x, y, w, h)
        .key("picture")
        .fill(Color::BLACK)
        .clip_rounded(l.px(8.))
        .pixels_fit(pixels, SurfaceFit::Fit)
}
