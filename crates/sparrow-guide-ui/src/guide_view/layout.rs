use gpui::{Div, FontWeight, IntoElement, ParentElement, Pixels, Size, Styled, div, px, svg};
use sparrow_tv_guide::guide_screen::ScreenFocus;

use super::TEXT;
use crate::Insets;
pub use sparrow_guide_session::layout::*;

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub(crate) geometry: Geometry,
    pub(crate) translucent: bool,
    pub(crate) picture_above_guide: bool,
    /// Whether keyboard and remote focus is drawn. Pointer input hides it
    /// without moving it.
    pub(crate) focus_visible: bool,
}
impl std::ops::Deref for Layout {
    type Target = Geometry;
    fn deref(&self) -> &Geometry {
        &self.geometry
    }
}
impl Layout {
    #[cfg(test)]
    pub(crate) fn new(profile: Profile, viewport: Size<Pixels>) -> Self {
        Self::placed(profile, viewport, Insets::default(), PocketMode::Guide)
    }

    /// A window layout. Only Pocket profiles honour the safe-area insets.
    pub(crate) fn placed(
        profile: Profile,
        viewport: Size<Pixels>,
        insets: Insets,
        mode: PocketMode,
    ) -> Self {
        let (logical_width, logical_height) =
            (f32::from(viewport.width), f32::from(viewport.height));
        Self {
            geometry: Geometry::placed(profile, (logical_width, logical_height), insets, mode),
            translucent: false,
            focus_visible: true,
            picture_above_guide: false,
        }
    }
    pub(crate) fn region(self, rect: [f32; 4]) -> Self {
        Self {
            geometry: self.geometry.region(rect),
            ..self
        }
    }
    pub(crate) fn guide_text(self) -> gpui::Rgba {
        gpui::rgb(if self.translucent { 0xffffff } else { TEXT })
    }

    pub(super) fn secondary(self, color: u32) -> gpui::Rgba {
        let mut ink = gpui::rgba(color);
        if self.translucent {
            ink.a = (ink.a + 0.12).min(1.);
        }
        ink
    }

    pub(super) fn surface(self, color: u32) -> gpui::Rgba {
        let mut fill = gpui::rgb(color);
        if self.translucent {
            fill.a = 0.85;
        }
        fill
    }

    pub(super) fn px(self, length: f32) -> Pixels {
        px(length * self.unit)
    }

    pub(super) fn bottom_occlusion(self) -> f32 {
        self.insets.bottom.max(self.insets.ime) / self.unit
    }

    /// Positions a region's content in the window.
    pub(crate) fn place(self, content: impl IntoElement) -> Div {
        div()
            .absolute()
            .left(self.px(self.origin[0]))
            .top(self.px(self.origin[1]))
            .w(self.px(self.width))
            .h(self.px(self.height))
            .child(content)
    }

    /// Converts a region point in window units to this region's units.
    pub(crate) fn local(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [x - self.origin[0], y - self.origin[1]]
    }

    /// Moves a native editor rectangle from this region into window pixels.
    pub(crate) fn to_window(self, rect: [i32; 4], pixel_scale: f32) -> [i32; 4] {
        let physical = |value: f32| (value * self.unit * pixel_scale).round() as i32;
        let [x, y, width, height] = rect;
        [
            x + physical(self.origin[0]),
            y + physical(self.origin[1]),
            width,
            height,
        ]
    }

    pub(super) fn rect(self, x: f32, y: f32, width: f32, height: f32) -> Div {
        div()
            .absolute()
            .left(self.px(x))
            .top(self.px(y))
            .w(self.px(width.max(0.)))
            .h(self.px(height.max(0.)))
    }

    pub(super) fn text(self, font: &'static str, size: f32, line: f32, weight: f32) -> Div {
        div()
            .font_family(font)
            .font_weight(FontWeight(weight))
            .text_size(self.px(size))
            .line_height(self.px(line))
    }

    pub(super) fn icon(
        self,
        data: &'static [u8],
        size: f32,
        color: gpui::Rgba,
    ) -> impl IntoElement {
        svg()
            .data(data)
            .size(self.px(size))
            .text_color(color)
            .flex_none()
    }

    /// The focus a component draws: pointer input keeps focus but hides it.
    pub(crate) fn shown_focus(self, focus: ScreenFocus) -> ScreenFocus {
        if self.focus_visible {
            focus
        } else {
            ScreenFocus::None
        }
    }
}
pub(crate) fn contains([x, y, width, height]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    (x..x + width).contains(&px) && (y..y + height).contains(&py)
}

/// A virtualized row list's position, including a partially visible first row.
#[derive(Clone, Copy, Default)]
pub(super) struct RowScroll(f32);

impl RowScroll {
    pub(super) fn offset(self) -> f32 {
        self.0
    }

    pub(super) fn advance(&mut self, rows: f32) {
        self.0 = (self.0 + rows).max(0.);
    }

    pub(super) fn reveal(&mut self, count: usize, capacity: usize, target: Option<usize>) {
        self.0 = self.0.min(count.saturating_sub(capacity) as f32);
        // With no room for a row, no offset can show the target.
        if let Some(row) = target.filter(|_| capacity > 0) {
            self.0 = self
                .0
                .clamp((row + 1).saturating_sub(capacity) as f32, row as f32);
        }
    }

    pub(super) fn first(self) -> usize {
        self.0 as usize
    }

    pub(super) fn clipped(self, pitch: f32) -> f32 {
        self.0.fract() * pitch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regions_convert_points_and_native_editor_rects() {
        let profile = Profile::select(FormFactor::Handheld, (412., 915.), None);
        let layout = Layout::placed(
            profile,
            gpui::size(px(412.), px(915.)),
            Insets {
                top: 32.,
                bottom: 24.,
                ..Insets::default()
            },
            PocketMode::Guide,
        );
        let guide = layout.region(layout.m.guide);
        assert_eq!(guide.origin, [layout.m.guide[0], layout.m.guide[1]]);
        assert_eq!(guide.local([10., guide.origin[1] + 5.]), [10., 5.]);
        let scale = 2.625;
        let rect = guide.to_window([4, 6, 100, 40], scale);
        let top = (guide.origin[1] * layout.unit * scale).round() as i32;
        assert_eq!(rect, [4, 6 + top, 100, 40]);
    }

    #[test]
    fn a_row_list_with_no_room_keeps_its_offset() {
        let mut scroll = RowScroll::default();
        scroll.advance(3.);
        scroll.reveal(10, 0, Some(5));
        assert_eq!(scroll.first(), 3);
    }
}
