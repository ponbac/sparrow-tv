use std::borrow::Cow;

use gpui::App;

// Static instances of Saira, the font the hosted web Guide also uses, cut from
// `files/saira-latin-wdth-normal.woff2` in `@fontsource-variable/saira` 5.3.0
// (SHA-256 d5f1ee1ce85a2f6611d76bcd98738132f4706b099dc167f02c2093a1ec5eb975).
// `sparrow-guide-<wdth>-<wght>.ttf` names its axes. Each width is its own
// family, such as `Sparrow Guide 80`, so GPUI can choose width and weight
// independently. After cutting new instances, run
// `scripts/fonts/fix-saira-aring.py` over them to repair Å.
pub fn register(app: &App) {
    let fonts: &[&[u8]] = &[
        include_bytes!("../assets/fonts/sparrow-guide-72-700.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-76-700.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-80-600.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-80-650.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-80-700.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-82-650.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-84-650.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-84-700.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-92-400.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-92-500.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-92-600.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-92-700.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-100-600.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-110-250.ttf"),
        include_bytes!("../assets/fonts/sparrow-guide-110-400.ttf"),
    ];
    if app
        .text_system()
        .add_fonts(fonts.iter().copied().map(Cow::Borrowed).collect())
        .is_err()
    {
        log::warn!("Sparrow Guide fonts are unavailable");
    }
}
