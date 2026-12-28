//! White Lucide masks, tinted by Layout::icon at paint time.
use rune::Pixels;
use std::sync::LazyLock;
pub(super) fn mask(bytes: &[u8], size: u32) -> Pixels {
    rune::image::svg_rgba(bytes, size).map_or_else(
        |_| Pixels::new(),
        |(w, h, rgba)| Pixels::from_rgba(w, h, rgba),
    )
}
macro_rules! icon {
    ($name:ident) => {
        pub static $name: LazyLock<Pixels> =
            LazyLock::new(|| mask(sparrow_guide_session::icons::$name, 96));
    };
}
icon!(CHEVRON_DOWN);
icon!(CHEVRON_LEFT);
icon!(CHEVRON_UP);
icon!(CHOOSE_GROUPS);
icon!(CLOSE);
icon!(HIDDEN);
icon!(HOME);
icon!(NOW);
icon!(SEARCH_AGAIN);
icon!(SEARCH);
icon!(SKIP_FORWARD);
icon!(STAR);
icon!(STAR_FILLED);
icon!(TIMELINE);
