//! White Lucide masks, tinted by Layout::icon at paint time.
use rune::Pixels;
use std::sync::LazyLock;
macro_rules! icon {
    ($name:ident,$file:literal) => {
        pub static $name: LazyLock<Pixels> = LazyLock::new(|| {
            let bytes = include_bytes!(concat!(
                "../../../../../crates/sparrow-guide-ui/assets/icons/",
                $file
            ));
            let (w, h, rgba) = rune::image::svg_rgba(bytes, 96).expect("bundled Guide SVG");
            Pixels::from_rgba(w, h, rgba)
        });
    };
}
icon!(CHEVRON_DOWN, "chevron-down.svg");
icon!(CHEVRON_LEFT, "chevron-left.svg");
icon!(CHOOSE_GROUPS, "choose-groups.svg");
icon!(CLOSE, "close.svg");
icon!(NOW, "now.svg");
icon!(SEARCH_AGAIN, "search-again.svg");
icon!(SEARCH, "search.svg");
icon!(SKIP_FORWARD, "skip-forward.svg");
icon!(TIMELINE, "timeline.svg");
