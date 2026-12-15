use rune::{Color, El, Family, Pixels, TextStyle, el, text};
use sparrow_tv_guide::guide_screen::ScreenFocus;

use super::TEXT;
use sparrow_guide_session::Insets;
pub use sparrow_guide_session::layout::*;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub(crate) geometry: Geometry,
    pub translucent: bool,
    /// Whether keyboard and remote focus is drawn. Pointer input hides it
    /// without moving it.
    pub focus_visible: bool,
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
        value: impl Into<String>,
        font: &'static str,
        size: f32,
        line: f32,
        weight: f32,
    ) -> El {
        text(value.into())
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
}
/// A virtualized row list's position, including a partially visible first row.
#[derive(Clone, Copy, Debug, Default)]
pub struct RowScroll(f32);

impl RowScroll {
    pub fn offset(self) -> f32 {
        self.0
    }

    pub fn advance(&mut self, rows: f32) {
        self.0 = (self.0 + rows).max(0.);
    }

    pub fn reveal(&mut self, count: usize, capacity: usize, target: Option<usize>) {
        self.0 = self.0.min(count.saturating_sub(capacity) as f32);
        // With no room for a row, no offset can show the target.
        if let Some(row) = target.filter(|_| capacity > 0) {
            self.0 = self
                .0
                .clamp((row + 1).saturating_sub(capacity) as f32, row as f32);
        }
    }

    pub fn first(self) -> usize {
        self.0 as usize
    }

    pub fn clipped(self, pitch: f32) -> f32 {
        self.0.fract() * pitch
    }
}
