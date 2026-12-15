use super::Layout;
use rune::{Color, El, LoopSpec, Pixels, el};
use sparrow_guide_session::icons::{
    SOURCES_INNER as INNER, SOURCES_MAST as MAST, SOURCES_OUTER as OUTER, UPDATE as UPDATE_ICON,
};
use std::sync::LazyLock;
fn mask(bytes: &[u8]) -> Pixels {
    super::icons::mask(bytes, 96)
}
pub(super) static UPDATE: LazyLock<Pixels> = LazyLock::new(|| mask(UPDATE_ICON));
pub(super) fn render(l: Layout, ink: Color, refresh: bool, still: bool) -> El {
    static GLYPHS: LazyLock<[Pixels; 3]> = LazyLock::new(|| [MAST, INNER, OUTER].map(mask));
    let mut tower = el().size(l.px(22.), l.px(22.));
    for (i, pixels) in GLYPHS.iter().enumerate() {
        let mut glyph = l.icon(pixels, 22., ink).absolute(0., 0.);
        if refresh && i > 0 {
            glyph = if still {
                glyph.opacity(if i == 1 { 0.85 } else { 0.55 })
            } else {
                glyph.key(format!("signal-{i}")).looping(LoopSpec::opacity(
                    1.1,
                    (i - 1) as f64 * 0.18,
                    0.22,
                    1.,
                ))
            };
        }
        tower = tower.child(glyph);
    }
    tower
}
