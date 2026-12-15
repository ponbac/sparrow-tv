const MAST: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 18h5 M8 22l4-11 4 11"/><circle cx="12" cy="9" r="2"/></svg>"#;
const INNER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7.8 4.7a6.14 6.14 0 0 0-.8 7.5 M16.2 4.8c2 2 2.26 5.11.8 7.47"/></svg>"#;
const OUTER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4.9 16.1C1 12.2 1 5.8 4.9 1.9 M19.1 1.9a9.96 9.96 0 0 1 0 14.1"/></svg>"#;
const UPDATE_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="m7 10 5 5 5-5"/><path d="M5 21h14"/></svg>"#;
use super::Layout;
use rune::{Color, El, LoopSpec, Pixels, el};
use std::sync::LazyLock;
fn mask(bytes: &[u8]) -> Pixels {
    let (w, h, rgba) = rune::image::svg_rgba(bytes, 96).expect("bundled toolbar icon");
    Pixels::from_rgba(w, h, rgba)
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
