//! Picture placement and playback controls.

pub(crate) mod corner;
mod fullscreen;
pub(super) mod signal_mark;
pub(crate) use fullscreen::{FullscreenFrame, FullscreenMotion};
mod tune;
mod zap;
pub(crate) use zap::ZapRoll;

use std::{rc::Rc, time::Instant};

use gpui::{App, Div, MouseButton, ObjectFit, Window, canvas, div, prelude::*, rgb, rgba};

use super::{
    ACCENT, CELL_ELAPSED, DIM, FAINT, INK, Layout, ON_ACCENT, ON_ACCENT_DIM, PANEL, SAIRA,
    SAIRA_CLOCK, SAIRA_TITLE, TEXT,
};

const DOCK_CAPTION: f32 = 44.;
const DOCK_STRIPE: f32 = 5.;
const VOLUME_STEPS: usize = 20;
const VOLUME_WIDTH: f32 = 180.;

const FULLSCREEN_GUTTER: f32 = 56.;
const FULLSCREEN_CONTROL_HEIGHT: f32 = 76.;

const AMBER: u32 = 0xffb45d;
const TALLY: u32 = 0xff5d5d;
const ERROR: u32 = 0xff8a75;
const ERROR_FILL: u32 = ERROR << 8 | 0x24;

/// An action also identifies its button in the D-pad focus path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlaybackControl {
    EnterFullscreen,
    ExitFullscreen,
    Pause,
    Resume,
    SetMuted(bool),
    Restart,
    CopyDiagnostics,
    AudioTrack,
    Quality,
    /// Hands the picture to the system's picture-in-picture window.
    PictureInPicture,
    /// Opens the less used session controls.
    More,
    Stop,
}

impl PlaybackControl {
    pub(crate) fn same_slot(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Pause | Self::Resume, Self::Pause | Self::Resume)
                | (Self::SetMuted(_), Self::SetMuted(_))
        ) || self == other
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlaybackStage {
    Tuning,
    Playing,
    Paused,
    Reconnecting,
    Stopping,
    Failed,
}

/// What a pointer press on the fullscreen band asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PlayerClick {
    Control(PlaybackControl),
    Pick(usize),
    Page(usize),
    Dismiss,
    Volume(f32),
    /// Tunes one of the playing family's Quality Variants.
    Variant(usize),
    Zap(sparrow_core::ChannelDirection),
    /// Leaves the Pocket Watch screen for the Guide.
    Guide,
    /// Returns from the Pocket Guide to the Watch screen.
    Watch,
    Search,
}

/// Pointer handlers for band controls. Only pointer hosts install them.
pub(crate) type PlayerPointer = Rc<dyn Fn(PlayerClick, &mut Window, &mut App)>;

fn clickable(element: Div, pointer: Option<&PlayerPointer>, click: PlayerClick) -> Div {
    let Some(pointer) = pointer else {
        return element;
    };
    let pointer = Rc::clone(pointer);
    element
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            pointer(click, window, cx);
        })
}

impl PlaybackOverlay<'_> {
    pub(crate) fn show_field(&self) -> bool {
        self.tuning_field() || self.still.is_some() || self.stage == PlaybackStage::Reconnecting
    }
}

impl PlaybackStage {
    fn label(self) -> &'static str {
        match self {
            Self::Tuning => "Tuning",
            Self::Playing => "Live",
            Self::Paused => "Paused",
            Self::Reconnecting => "Reconnecting",
            Self::Stopping => "Stopping",
            Self::Failed => "Playback failed",
        }
    }
}

pub(crate) struct PlaybackOverlay<'a> {
    pub(crate) reel: Option<&'a zap::Reel>,
    pub(crate) roll: Option<&'a ZapRoll>,
    pub(crate) channel_number: u32,
    pub(crate) channel_name: &'a str,
    pub(crate) programme: Option<PlaybackProgramme<'a>>,
    pub(crate) stage: PlaybackStage,
    pub(crate) first_picture: Option<Instant>,
    pub(crate) signal_landing: Option<(Instant, PlaybackStage)>,
    pub(crate) reduce_motion: bool,
    pub(crate) picture_reveal: std::time::Duration,
    pub(crate) hold_started: Option<Instant>,
    pub(crate) still: Option<&'a std::sync::Arc<gpui::RenderImage>>,
    pub(crate) attempt: u8,
    pub(crate) audio_track: Option<&'a str>,
    pub(crate) quality: Option<&'a str>,
    pub(crate) copy_label: &'static str,
    /// The runner's display message, filtered before reaching the view.
    pub(crate) feedback: Option<&'a str>,
    pub(crate) focus: Option<PlaybackControl>,
    pub(crate) volume: f32,
    pub(crate) muted: bool,
    pub(crate) reveal_start: Option<Instant>,
}

pub(crate) struct PlaybackProgramme<'a> {
    pub(crate) title: &'a str,
    pub(crate) starts: &'a str,
    pub(crate) ends: &'a str,
    pub(crate) minutes_left: i64,
    pub(crate) elapsed: f32,
    pub(crate) next: Option<PlaybackNext<'a>>,
}

pub(crate) struct PlaybackNext<'a> {
    pub(crate) starts: &'a str,
    pub(crate) title: &'a str,
}

impl PlaybackOverlay<'_> {
    pub(crate) fn tuning_field(&self) -> bool {
        match self.first_picture {
            Some(first) => {
                self.stage == PlaybackStage::Playing && first.elapsed() < self.picture_reveal
            }
            None => matches!(
                self.stage,
                PlaybackStage::Tuning | PlaybackStage::Stopping | PlaybackStage::Playing
            ),
        }
    }
}

/// The tuning field, Guide and native surface share these sampled edges.
pub(crate) fn picture_rect(layout: Layout, scale_factor: f32, frame: FullscreenFrame) -> [i32; 4] {
    let [x, y, w, h] = moving_picture(layout, frame);
    let physical = |value| (f32::from(layout.px(value)) * scale_factor).round() as i32;
    [
        physical(x),
        physical(y),
        physical(x + w) - physical(x),
        physical(y + h) - physical(y),
    ]
}

pub(crate) fn picker(
    layout: Layout,
    focused: usize,
    options: impl IntoIterator<Item = String>,
    pointer: Option<&PlayerPointer>,
) -> Div {
    let first = focused.saturating_sub(5);
    let (left, width) = band_span(layout);
    div()
        .absolute()
        .left(layout.px(left))
        .w(layout.px(width))
        .bottom(layout.px(8. + layout.bottom_occlusion()))
        .font_family(SAIRA)
        .text_color(rgb(TEXT))
        .h(layout.px(72.))
        .px(layout.px(8.))
        .flex()
        .items_center()
        .gap(layout.px(8.))
        .bg(rgb(PANEL))
        .children(
            options
                .into_iter()
                .enumerate()
                .skip(first)
                .take(6)
                .map(|(index, name)| {
                    clickable(div(), pointer, PlayerClick::Pick(index))
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .rounded(layout.px(8.))
                        .px(layout.px(12.))
                        .py(layout.px(12.))
                        .when(index == focused, |item| {
                            item.bg(rgb(ACCENT)).text_color(rgb(ON_ACCENT))
                        })
                        .child(name)
                }),
        )
}

pub(crate) fn dock_lock(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    frame: FullscreenFrame,
) -> Option<gpui::AnyElement> {
    let since = playback.first_picture.filter(|since| {
        frame.fullscreen == 0.
            && playback.stage == PlaybackStage::Playing
            && !playback.reduce_motion
            && since.elapsed() < tune::LOCK
    })?;
    let [x, y, w, h] = layout.m.dock;
    Some(tune::lock(layout, [x, y, w, h], since))
}

/// The docked picture with the stripe above it and the caption under it: what a
/// press on the dock takes. Compact Pocket chrome takes its own presses.
pub(crate) fn dock_bounds(layout: Layout) -> [f32; 4] {
    let [x, y, width, height] = layout.m.dock;
    if layout.compact_pocket() {
        return [x, y, width, height];
    }
    [
        x,
        y - DOCK_STRIPE,
        width,
        DOCK_STRIPE + height + DOCK_CAPTION,
    ]
}

pub(crate) fn docked_playback(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    frame: FullscreenFrame,
) -> Div {
    let [left, top, width, height] = layout.m.dock;
    let focused = playback.focus == Some(PlaybackControl::EnterFullscreen);
    let primary = if focused { ON_ACCENT } else { TEXT };
    let secondary = if focused { ON_ACCENT_DIM } else { DIM };
    let caption = layout
        .rect(left, top + height, width, DOCK_CAPTION)
        .rounded_b(layout.px(8.))
        .pl(layout.px(10.))
        .pr(layout.px(12.))
        .flex()
        .items_center()
        .gap(layout.px(10.))
        .bg(rgb(PANEL))
        .when(focused, |caption| caption.bg(rgb(ACCENT)))
        .when(
            !playback.show_field() || playback.stage == PlaybackStage::Playing,
            |caption| caption.child(signal_mark::render(layout, playback, focused)),
        )
        .child(
            layout
                .text(SAIRA, 20., 20., 600.)
                .flex_none()
                .text_color(rgb(primary))
                .child(zap::number(layout, playback, 22., 20., 11.5, 60.)),
        )
        .child(
            layout
                .text(SAIRA, 20., 20., 600.)
                .max_w(layout.px(216.))
                .text_color(rgb(primary))
                .truncate()
                .child(playback.channel_name.to_owned()),
        )
        .when(playback.stage != PlaybackStage::Playing, |caption| {
            caption.child(status_tag(layout, playback.stage))
        })
        .child(
            layout
                .text(SAIRA, 20., 20., 400.)
                .flex_1()
                .min_w_0()
                .text_color(rgba(secondary))
                .truncate()
                .when_some(playback.programme.as_ref(), |title, programme| {
                    title.child(programme.title.to_owned())
                }),
        )
        .when_some(playback.programme.as_ref(), |caption, programme| {
            caption.child(
                layout
                    .text(SAIRA, 20., 20., 500.)
                    .mr(layout.px(8.))
                    .flex_none()
                    .text_color(rgba(secondary))
                    .child(format!("{} min left", programme.minutes_left)),
            )
        })
        .child(layout.icon(EXPAND, 20., rgba(secondary)));
    div()
        .absolute()
        .inset_0()
        .child(
            layout
                .rect(left, top - DOCK_STRIPE, width, DOCK_STRIPE)
                .bg(rgb(stripe_color(playback.stage)))
                .opacity(frame.stripe),
        )
        .child(caption.opacity(frame.caption))
}

/// The tally stripe over a docked picture.
fn stripe_color(stage: PlaybackStage) -> u32 {
    match stage {
        PlaybackStage::Playing => TALLY,
        PlaybackStage::Reconnecting => AMBER,
        PlaybackStage::Failed => ERROR,
        PlaybackStage::Paused => DIM >> 8,
        _ => ACCENT,
    }
}

/// Letterbox both live frames and flight stills over black, matching Media3.
pub(crate) fn video_picture(
    layout: Layout,
    frame: FullscreenFrame,
    image: std::sync::Arc<gpui::RenderImage>,
) -> Div {
    let [x, y, w, h] = moving_picture(layout, frame);
    layout
        .rect(x, y, w, h)
        .overflow_hidden()
        .bg(rgb(0x000000))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let image_size = image.size(0);
                    let fitted = ObjectFit::Contain.get_bounds(bounds, image_size);
                    // Crop one source texel at each edge to keep linear sampling
                    // inside the atlas tile, even when the picture is upscaled.
                    let texel = fitted.size.width / image_size.width.0 as f32;
                    window
                        .paint_image(
                            fitted.inset(texel),
                            fitted,
                            Default::default(),
                            image,
                            0,
                            false,
                        )
                        .ok();
                },
            )
            .absolute()
            .size_full(),
        )
}

pub(crate) fn tuning_field(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    frame: FullscreenFrame,
) -> Div {
    let bounds = moving_picture(layout, frame);
    let field = tune::field(
        layout,
        bounds,
        if frame.fullscreen >= 1. {
            tune::FieldPlacement::Fullscreen
        } else {
            tune::FieldPlacement::Docked
        },
        playback,
    );
    match playback
        .reveal_start
        .filter(|_| !playback.reduce_motion && !layout.picture_above_guide)
    {
        Some(first) if !playback.picture_reveal.is_zero() => field.opacity(
            1. - (first.elapsed().as_secs_f32() / playback.picture_reveal.as_secs_f32()).min(1.),
        ),
        _ => field,
    }
}

pub(crate) fn moving_picture(layout: Layout, frame: FullscreenFrame) -> [f32; 4] {
    let full = [0., 0., layout.width, layout.height];
    let mut bounds = std::array::from_fn(|i| {
        layout.m.dock[i] * (1. - frame.fullscreen) + full[i] * frame.fullscreen
    });
    if layout.picture_above_guide {
        bounds[3] = (bounds[3] - (layout.height - band_top(layout)) * frame.band).max(1.);
    }
    bounds
}

/// The fullscreen band's top edge when fully shown.
fn band_top(layout: Layout) -> f32 {
    (layout.height - corner::HEIGHT - layout.bottom_occlusion()).max(0.)
}

/// The band's content columns: the TV gutter, or the Pocket safe area.
fn band_span(layout: Layout) -> (f32, f32) {
    match layout.pocket() {
        Some(_) => {
            let [x, _, width, _] = layout.m.safe;
            (
                x + super::POCKET_GUTTER,
                (width - 2. * super::POCKET_GUTTER).max(0.),
            )
        }
        None => (FULLSCREEN_GUTTER, layout.width - 2. * FULLSCREEN_GUTTER),
    }
}

/// A track of equal steps, each setting its own level, so a press or a drag
/// needs no element bounds.
fn volume_slider(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    pointer: Option<&PlayerPointer>,
) -> Div {
    // Include the thumb's overhang at both ends. A press here must never reach Mute.
    const PAD: f32 = 12.;
    let level = playback.volume.clamp(0., 1.);
    let fill = if playback.muted {
        rgba(DIM)
    } else {
        rgb(ACCENT)
    };
    let step = VOLUME_WIDTH / VOLUME_STEPS as f32;
    div()
        .flex_none()
        .rounded_full()
        .bg(rgb(PANEL))
        .relative()
        .w(layout.px(VOLUME_WIDTH + PAD * 2.))
        .h(layout.px(FULLSCREEN_CONTROL_HEIGHT))
        .child(
            layout
                .rect(PAD, FULLSCREEN_CONTROL_HEIGHT / 2. - 3., VOLUME_WIDTH, 6.)
                .rounded_full()
                .bg(rgba(FAINT)),
        )
        .child(
            layout
                .rect(
                    PAD,
                    FULLSCREEN_CONTROL_HEIGHT / 2. - 3.,
                    VOLUME_WIDTH * level,
                    6.,
                )
                .rounded_full()
                .bg(fill),
        )
        .child(
            layout
                .rect(
                    PAD + VOLUME_WIDTH * level - 10.,
                    FULLSCREEN_CONTROL_HEIGHT / 2. - 10.,
                    20.,
                    20.,
                )
                .rounded_full()
                .bg(rgb(TEXT)),
        )
        .children(pointer.into_iter().flat_map(|pointer| {
            (0..VOLUME_STEPS).map(move |index| {
                let level = (index + 1) as f32 / VOLUME_STEPS as f32;
                let edge = |i: usize| match i {
                    0 => 0.,
                    VOLUME_STEPS => VOLUME_WIDTH + PAD * 2.,
                    _ => PAD + i as f32 * step,
                };
                let press = Rc::clone(pointer);
                let drag = Rc::clone(pointer);
                layout
                    .rect(
                        edge(index),
                        0.,
                        edge(index + 1) - edge(index),
                        FULLSCREEN_CONTROL_HEIGHT,
                    )
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        press(PlayerClick::Volume(level), window, cx);
                    })
                    .on_mouse_move(move |event, window, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            drag(PlayerClick::Volume(level), window, cx);
                        }
                    })
            })
        }))
}

fn status_tag(layout: Layout, stage: PlaybackStage) -> Div {
    let (fill, ink) = match stage {
        PlaybackStage::Playing => (TALLY << 8 | 0xff, TEXT),
        PlaybackStage::Reconnecting => (0x6b4817ff, 0xffe2bd),
        PlaybackStage::Failed => (ERROR_FILL, ERROR),
        _ => (super::WASH << 8 | 0xff, TEXT),
    };
    layout
        .text(SAIRA, 15., 15., 700.)
        .h(layout.px(21.))
        .px(layout.px(8.))
        .flex_none()
        .flex()
        .items_center()
        .rounded(layout.px(4.))
        .bg(rgba(fill))
        .text_color(rgb(ink))
        .child(stage.label().to_ascii_uppercase())
}

macro_rules! icon {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $path,
            "</svg>"
        )
        .as_bytes()
    };
}

const NEXT_PAGE: &[u8] = icon!(r#"<path d="m9 18 6-6-6-6"/>"#);
const EXPAND: &[u8] = icon!(r#"<path d="M15 3h6v6m0-6-7 7m-5 11H3v-6m0 6 7-7"/>"#);
const SHRINK: &[u8] = icon!(r#"<path d="M21 3l-7 7m6 0h-6V4M3 21l7-7m-6 0h6v6"/>"#);
const PAUSE: &[u8] = icon!(
    r#"<rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/>"#
);
const PLAY: &[u8] = icon!(r#"<path d="m8 5 12 7-12 7z"/>"#);
const VOLUME: &[u8] =
    icon!(r#"<path d="M11 5 6 9H3v6h3l5 4V5m4 4a4 4 0 0 1 0 6m2.8-8.8a8 8 0 0 1 0 11.6"/>"#);
const MUTED: &[u8] = icon!(r#"<path d="M11 5 6 9H3v6h3l5 4V5m5 4 6 6m0-6-6 6"/>"#);
const RESTART: &[u8] = icon!(r#"<path d="M3 12a9 9 0 1 1 2.64 6.36M3 12V6m0 6h6"/>"#);
const AUDIO: &[u8] =
    icon!(r#"<path d="M3 14v-3a9 9 0 0 1 18 0v3m-18 0v4h5v-6H3zm18 0v4h-5v-6h5z"/>"#);
const QUALITY: &[u8] = icon!(r#"<path d="M5 19v-4m7 4v-8m7 8V5"/>"#);
const CLIPBOARD: &[u8] = icon!(
    r#"<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>"#
);
const STOP: &[u8] = icon!(r#"<rect x="6" y="6" width="12" height="12" rx="2"/>"#);

pub(crate) mod pocket;

#[cfg(test)]
mod overlay_tests {
    use super::*;
    use crate::guide_view::Profile;
    use crate::{FormFactor, Insets};
    use gpui::{px, size};

    #[test]
    fn opaque_guide_reserves_only_the_visible_controls() {
        let mut layout = Layout::new(Profile::Tv, size(px(1920.), px(2160.)));
        layout.picture_above_guide = true;
        for band in [0., 0.5, 1.] {
            let frame = FullscreenFrame {
                fullscreen: 1.,
                band,
                ..Default::default()
            };
            assert_eq!(
                picture_rect(layout, 1., frame),
                [0, 0, 1920, (2160. - 144. * band) as i32]
            );
        }
    }

    #[test]
    fn fullscreen_controls_leave_the_picture_in_place() {
        for (form, width, height, bottom) in [
            (FormFactor::Desktop, 1778., 2000., 0.),
            (FormFactor::Television, 1920., 1080., 0.),
            (FormFactor::Desktop, 3440., 1440., 0.),
            (FormFactor::Handheld, 844., 390., 24.),
        ] {
            let layout = Layout::placed(
                Profile::select(form, (width, height), None),
                size(px(width), px(height)),
                Insets {
                    bottom,
                    ..Default::default()
                },
                super::super::PocketMode::Guide,
            );
            for band in [0., 0.5, 1.] {
                let frame = FullscreenFrame {
                    fullscreen: 1.,
                    band,
                    ..Default::default()
                };
                assert_eq!(
                    picture_rect(layout, 2., frame),
                    [0, 0, (width * 2.) as i32, (height * 2.) as i32]
                );
            }
            assert!(
                ((layout.height - band_top(layout) - corner::HEIGHT) * layout.unit - bottom).abs()
                    < 0.01
            );
        }
    }
}
