//! The Sources toolbar icon, whose broadcast arcs pulse while Sources refresh.
use gpui::{Animation, AnimationExt, AnyElement, Rgba, Svg, div, prelude::*, svg};
use sparrow_guide_session::icons::{
    SOURCES_INNER as INNER, SOURCES_MAST as MAST, SOURCES_OUTER as OUTER,
};

use super::{
    Layout,
    playback::signal_mark::{STEADY_ARCS, TUNING_PERIOD, wave_arcs},
};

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
