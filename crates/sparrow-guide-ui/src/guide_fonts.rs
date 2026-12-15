use std::borrow::Cow;

use gpui::App;
use sparrow_guide_session::fonts::FONTS;

pub fn register(app: &App) {
    if app
        .text_system()
        .add_fonts(FONTS.iter().copied().map(Cow::Borrowed).collect())
        .is_err()
    {
        log::warn!("Sparrow Guide fonts are unavailable");
    }
}
