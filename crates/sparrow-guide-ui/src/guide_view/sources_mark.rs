//! The Sources toolbar icon, whose broadcast arcs pulse while Sources refresh.
use gpui::{Animation, AnimationExt, AnyElement, Rgba, Svg, div, prelude::*, svg};

use super::{
    Layout,
    playback::signal_mark::{STEADY_ARCS, TUNING_PERIOD, wave_arcs},
};

// Lucide's radio tower, split so each arc pair can fade on its own.
const MAST: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 18h5 M8 22l4-11 4 11"/><circle cx="12" cy="9" r="2"/></svg>"#;
const INNER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7.8 4.7a6.14 6.14 0 0 0-.8 7.5 M16.2 4.8c2 2 2.26 5.11.8 7.47"/></svg>"#;
const OUTER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4.9 16.1C1 12.2 1 5.8 4.9 1.9 M19.1 1.9a9.96 9.96 0 0 1 0 14.1"/></svg>"#;
// A toolbar glyph needs no more; this keeps the Shield's Guide redraws low.
const MAX_FPS: f32 = 24.;

/// How the Sources icon shows that Sources are refreshing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SourcesRefresh {
    Idle,
    /// The arcs pulse with the tuning signal's rhythm.
    Pulsing,
    /// The arcs hold the tuning signal's steady opacities: motion is reduced,
    /// or a sheet covers the icon and a pulse would only cost redraws.
    Steady,
}

impl SourcesRefresh {
    pub(crate) fn new(refreshing: bool, still: bool) -> Self {
        match (refreshing, still) {
            (false, _) => Self::Idle,
            (true, false) => Self::Pulsing,
            (true, true) => Self::Steady,
        }
    }

    pub(super) fn active(self) -> bool {
        self != Self::Idle
    }
}

pub(super) fn render(layout: Layout, size: f32, ink: Rgba, refresh: SourcesRefresh) -> AnyElement {
    let glyph = move |data: &'static [u8], opacity: f32| -> Svg {
        svg()
            .data(data)
            .absolute()
            .inset_0()
            .size(layout.px(size))
            .text_color(ink)
            .opacity(opacity)
    };
    let tower = move |(inner, outer): (f32, f32)| {
        div()
            .relative()
            .flex_none()
            .size(layout.px(size))
            .child(glyph(MAST, 1.))
            .child(glyph(INNER, inner))
            .child(glyph(OUTER, outer))
    };
    match refresh {
        SourcesRefresh::Idle => tower((1., 1.)).into_any_element(),
        SourcesRefresh::Steady => tower(STEADY_ARCS).into_any_element(),
        // Synced, so a band redraw for focus or the clock keeps the pulse's phase.
        SourcesRefresh::Pulsing => div()
            .with_animation(
                "sources-refreshing",
                Animation::new(TUNING_PERIOD)
                    .repeat_synced()
                    .with_max_fps(MAX_FPS),
                move |_, t| tower(wave_arcs(t)),
            )
            .into_any_element(),
    }
}
