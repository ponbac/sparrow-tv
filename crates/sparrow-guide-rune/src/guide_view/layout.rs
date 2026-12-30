use rune::{Color, El, Family, Pixels, TextStyle, el, text};
use sparrow_tv_guide::guide_screen::ScreenFocus;

use super::{INK, TEXT};
use sparrow_guide_session::Insets;
pub use sparrow_guide_session::layout::*;
use sparrow_language::{Language, Text};

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub(crate) geometry: Geometry,
    pub translucent: bool,
    /// Whether keyboard and remote focus is drawn. Pointer input hides it
    /// without moving it.
    pub focus_visible: bool,
    pub language: Language,
}

/// What a [`Layout`] can write. Text of the app itself comes in every language, so a
/// plain literal is no `Words`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has only one language",
    note = "write `text(\"English\", \"Svenska\")`, or `.to_owned()` for a name from the playlist"
)]
pub trait Words {
    fn say(self, language: Language) -> String;
}
impl Words for Text {
    fn say(self, language: Language) -> String {
        self.get(language).to_owned()
    }
}
impl Words for String {
    fn say(self, _: Language) -> String {
        self
    }
}

impl std::ops::Deref for Layout {
    type Target = Geometry;
    fn deref(&self) -> &Geometry {
        &self.geometry
    }
}
impl Layout {
    #[cfg(test)]
    pub fn new(profile: Profile, viewport: (f32, f32)) -> Self {
        Self::placed(profile, viewport, Insets::default(), PocketMode::Guide)
    }

    /// A window layout. Only Pocket profiles honour the safe-area insets.
    pub fn placed(
        profile: Profile,
        viewport: (f32, f32),
        insets: Insets,
        mode: PocketMode,
    ) -> Self {
        let (logical_width, logical_height) = viewport;
        Self {
            geometry: Geometry::placed(profile, (logical_width, logical_height), insets, mode),
            translucent: false,
            focus_visible: true,
            language: Language::default(),
        }
    }
    pub(crate) fn region(self, rect: [f32; 4]) -> Self {
        Self {
            geometry: self.geometry.region(rect),
            ..self
        }
    }
    pub fn guide_text(self) -> Color {
        Color::srgb(if self.translucent { 0xffffff } else { TEXT })
    }

    pub fn secondary(self, color: u32) -> Color {
        let mut ink = Color::srgba(color);
        if self.translucent {
            ink.a = (ink.a + 0.12).min(1.);
        }
        ink
    }

    pub fn surface(self, color: u32) -> Color {
        let mut fill = Color::srgb(color);
        if self.translucent {
            fill.a = 0.85;
        }
        fill
    }

    /// Surface fill for cards and cells over an opaque `INK` board background.
    /// Pre-composites the 85% translucent sRGB fill over `INK` into an identical opaque
    /// color (`alpha = 1.0`) so GPU scroll-blit can shift cards without full redraws.
    pub fn board_surface(self, color: u32, solid_board: bool) -> Color {
        if !solid_board {
            return self.surface(color);
        }
        if !self.translucent {
            return Color::srgb(color);
        }
        blend_over(Color::srgb(color).alpha(0.85), Color::srgb(INK))
    }

    pub fn px(self, length: f32) -> f32 {
        length * self.unit
    }

    /// Positions a region's content in the window.
    pub fn place(self, content: El) -> El {
        self.rect(self.origin[0], self.origin[1], self.width, self.height)
            .child(content)
    }
    pub fn rect(self, x: f32, y: f32, width: f32, height: f32) -> El {
        el().absolute(self.px(x), self.px(y))
            .size(self.px(width.max(0.)), self.px(height.max(0.)))
    }

    pub fn text(
        self,
        words: impl Words,
        font: &'static str,
        size: f32,
        line: f32,
        weight: f32,
    ) -> El {
        text(words.say(self.language))
            .font(
                TextStyle::new(self.px(size), weight)
                    .family(Family::Named(font))
                    .lh(self.px(line)),
            )
            .color(self.guide_text())
    }

    pub fn icon(self, image: &Pixels, size: f32, color: Color) -> El {
        el().size(self.px(size), self.px(size))
            .pixels(image)
            .pixels_tint(color)
    }
    /// The focus a component draws: pointer input keeps focus but hides it.
    pub fn shown_focus(self, focus: ScreenFocus) -> ScreenFocus {
        if self.focus_visible {
            focus
        } else {
            ScreenFocus::None
        }
    }

    /// Exact hashable geometry/theme key for `rune::memo` versioning.
    pub(crate) fn memo_key(self) -> LayoutMemoKey {
        LayoutMemoKey {
            origin: [self.origin[0].to_bits(), self.origin[1].to_bits()],
            width: self.width.to_bits(),
            height: self.height.to_bits(),
            unit: self.unit.to_bits(),
            dock: self.m.dock.map(f32::to_bits),
            translucent: self.translucent,
            focus_visible: self.focus_visible,
            language: self.language,
            compact_pocket: self.compact_pocket(),
            time_chips: self.time_chips(),
            columns: self.columns() as u8,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct LayoutMemoKey {
    origin: [u32; 2],
    width: u32,
    height: u32,
    unit: u32,
    dock: [u32; 4],
    translucent: bool,
    focus_visible: bool,
    language: Language,
    compact_pocket: bool,
    time_chips: bool,
    columns: u8,
}

/// Composites a foreground color over an opaque sRGB background into an opaque sRGB color
/// (`alpha = 1.0`), matching Rune's default sRGB blending while keeping scrolling rects opaque.
pub(crate) fn blend_over(fg: Color, bg: Color) -> Color {
    let [fr, fg_g, fb, a] = fg.premul_srgb(1.);
    let [br, bg_g, bb, _] = bg.premul_srgb(1.);
    let inv = 1. - a;
    let ch = |top: f32, bot: f32| ((top + bot * inv).clamp(0., 1.) * 255.).round() as u8;
    Color::srgb_u8(ch(fr, br), ch(fg_g, bg_g), ch(fb, bb))
}
