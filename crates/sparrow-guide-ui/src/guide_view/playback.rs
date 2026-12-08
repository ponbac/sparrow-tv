//! Shield picture placement and the controls that fit around the native surface.

mod fullscreen;
pub(super) mod signal_mark;
pub(crate) use fullscreen::{FullscreenFrame, FullscreenMotion};
mod tune;
mod zap;
pub(crate) use zap::ZapRoll;

use std::{rc::Rc, time::Instant};

use gpui::{App, Div, MouseButton, ObjectFit, Window, canvas, div, prelude::*, rgb, rgba};

use super::{
    CELL_ELAPSED, DIM, FAINT, ICE, INK, Layout, ON_ICE, ON_ICE_DIM, PANEL, Profile, SAIRA,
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
const ERROR_FILL: u32 = 0xff8a7524;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlaybackLayout {
    Docked,
    Fullscreen { controls_visible: bool },
}

/// An action also identifies its button in the D-pad focus path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlaybackControl {
    EnterFullscreen,
    ExitFullscreen,
    Pause,
    Resume,
    SetMuted(bool),
    /// The Desktop volume slider.
    Volume,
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

/// The debug selector of the volume slider's steps. A control made by
/// `clickable` is selected by its [`PlayerClick`]'s debug form.
pub(crate) const VOLUME_STEP: &str = "player-volume-step";

/// What a pointer press on the fullscreen band asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PlayerClick {
    Control(PlaybackControl),
    Pick(usize),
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
    // Selected also while it takes no press, so a test finds what is drawn.
    let element = element.debug_selector(move || format!("{click:?}"));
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
    /// The picture is painted by GPUI rather than a native surface above it.
    pub(crate) embedded: bool,
    /// Home is the shown screen, which leaving the picture returns to.
    pub(crate) home: bool,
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
    let dock = picture_reference(layout, PlaybackLayout::Docked);
    let [x, y, w, h] = moving_picture(layout, frame, dock);
    let physical = |value| (f32::from(layout.px(value)) * scale_factor).round() as i32;
    [
        physical(x),
        physical(y),
        physical(x + w) - physical(x),
        physical(y + h) - physical(y),
    ]
}

pub(super) fn picture_reference(layout: Layout, placement: PlaybackLayout) -> [f32; 4] {
    match placement {
        PlaybackLayout::Docked => layout.m.dock,
        PlaybackLayout::Fullscreen {
            controls_visible: false,
        } => [0., 0., layout.width, layout.height],
        PlaybackLayout::Fullscreen {
            controls_visible: true,
        } => {
            let mut height = (layout.height - layout.m.fullscreen_band - layout.bottom_occlusion())
                .clamp(0., layout.m.band_picture_height);
            let mut width = height * 16. / 9.;
            if width > layout.width {
                width = layout.width;
                height = width * 9. / 16.;
            }
            [(layout.width - width) / 2., 0., width, height]
        }
    }
}

pub(crate) fn picker(
    layout: Layout,
    focused: usize,
    options: impl IntoIterator<Item = String>,
    pointer: Option<&PlayerPointer>,
) -> Div {
    let first = focused.saturating_sub(5);
    div()
        .absolute()
        .left(layout.px(42.))
        .right(layout.px(42.))
        .bottom(layout.px(8.))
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
                            item.bg(rgb(ICE)).text_color(rgb(ON_ICE))
                        })
                        .child(name)
                }),
        )
}

pub(crate) fn fullscreen_actions(
    stage: PlaybackStage,
    muted: bool,
    show_audio_track: bool,
    can_change_quality: bool,
    can_restart: bool,
    volume_slider: bool,
    picture_in_picture: bool,
) -> Vec<PlaybackControl> {
    use PlaybackControl as Control;
    let mut controls = match stage {
        PlaybackStage::Playing | PlaybackStage::Paused => {
            let first = if stage == PlaybackStage::Paused {
                Control::Resume
            } else {
                Control::Pause
            };
            let mut controls = vec![first, Control::SetMuted(!muted)];
            if volume_slider {
                controls.push(Control::Volume);
            }
            controls.push(Control::Restart);
            if show_audio_track {
                controls.push(Control::AudioTrack);
            }
            if can_change_quality {
                controls.push(Control::Quality);
            }
            if picture_in_picture {
                controls.push(Control::PictureInPicture);
            }
            controls
        }
        PlaybackStage::Failed => {
            let mut controls = Vec::new();
            if can_restart {
                controls.push(Control::Restart);
            }
            controls.push(Control::CopyDiagnostics);
            controls
        }
        PlaybackStage::Tuning | PlaybackStage::Reconnecting | PlaybackStage::Stopping => Vec::new(),
    };
    controls.push(Control::ExitFullscreen);
    if stage != PlaybackStage::Stopping {
        controls.push(Control::Stop);
    }
    controls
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
    let [x, y, w, h] = picture_reference(layout, PlaybackLayout::Docked);
    Some(tune::lock(layout, [x, y, w, h], since))
}

/// The docked picture with the stripe above it and the caption under it: what a
/// press on the dock takes. Compact Pocket chrome takes its own presses.
pub(crate) fn dock_bounds(layout: Layout) -> [f32; 4] {
    let [x, y, width, height] = picture_reference(layout, PlaybackLayout::Docked);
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
    let [left, top, width, height] = picture_reference(layout, PlaybackLayout::Docked);
    let focused = playback.focus == Some(PlaybackControl::EnterFullscreen);
    let primary = if focused { ON_ICE } else { TEXT };
    let secondary = if focused { ON_ICE_DIM } else { DIM };
    let caption = layout
        .rect(left, top + height, width, DOCK_CAPTION)
        .rounded_b(layout.px(8.))
        .pl(layout.px(10.))
        .pr(layout.px(12.))
        .flex()
        .items_center()
        .gap(layout.px(10.))
        .bg(rgb(PANEL))
        .when(focused, |caption| caption.bg(rgb(ICE)))
        .when(
            !playback.show_field() || playback.stage == PlaybackStage::Playing,
            |caption| caption.child(signal_mark::render(layout, playback, focused)),
        )
        .child(
            layout
                .text(SAIRA, 20., 20., 600.)
                .flex_none()
                .text_color(rgb(primary))
                .child(zap::number(layout, playback, 22., 20., 11.5)),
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
            caption.child(status_tag(layout, playback.stage, false))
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
        _ => ICE,
    }
}

/// A picture moving between the dock and fullscreen, letterboxed like the native
/// surface. A live embedded picture keeps black bars, as the native surface does.
pub(crate) fn video_picture(
    layout: Layout,
    frame: FullscreenFrame,
    image: std::sync::Arc<gpui::RenderImage>,
    live: bool,
) -> Div {
    let dock = picture_reference(layout, PlaybackLayout::Docked);
    let [x, y, w, h] = moving_picture(layout, frame, dock);
    layout
        .rect(x, y, w, h)
        .overflow_hidden()
        .when(live, |picture| picture.bg(rgb(0x000000)))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let image_size = image.size(0);
                    let fitted = ObjectFit::Contain.get_bounds(bounds, image_size);
                    // Crop one source texel at each edge to keep linear sampling
                    // inside the atlas tile, even when the picture is upscaled.
                    let texel = fitted.size.width / image_size.width.0 as f32;
                    let _ = window.paint_image(
                        fitted.inset(texel),
                        fitted,
                        Default::default(),
                        image,
                        0,
                        false,
                    );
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
    let dock = picture_reference(layout, PlaybackLayout::Docked);
    let bounds = moving_picture(layout, frame, dock);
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
    // An embedded first picture is already painted underneath; the field
    // fades off it over the reveal instead of waiting for a native surface.
    match playback.first_picture.filter(|_| playback.embedded) {
        Some(first) if !playback.picture_reveal.is_zero() => field.opacity(
            1. - (first.elapsed().as_secs_f32() / playback.picture_reveal.as_secs_f32()).min(1.),
        ),
        _ => field,
    }
}

pub(super) fn moving_picture(layout: Layout, frame: FullscreenFrame, dock: [f32; 4]) -> [f32; 4] {
    let full = picture_reference(
        layout,
        PlaybackLayout::Fullscreen {
            controls_visible: false,
        },
    );
    let band = picture_reference(
        layout,
        PlaybackLayout::Fullscreen {
            controls_visible: true,
        },
    );
    std::array::from_fn(|i| {
        dock[i] * (1. - frame.fullscreen)
            + full[i] * (frame.fullscreen - frame.band)
            + band[i] * frame.band
    })
}

/// The fullscreen band's top edge when fully shown.
pub(crate) fn band_top(layout: Layout) -> f32 {
    picture_reference(
        layout,
        PlaybackLayout::Fullscreen {
            controls_visible: true,
        },
    )[3]
}

pub(crate) fn fullscreen_band(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    actions: &[PlaybackControl],
    visible: f32,
    native_bottom: f32,
    minute: super::MinuteFrame,
    pointer: Option<&PlayerPointer>,
) -> Div {
    let [left, _, width, picture_height] = picture_reference(
        layout,
        PlaybackLayout::Fullscreen {
            controls_visible: true,
        },
    );
    let planned_top = layout.height - (layout.height - picture_height) * visible;
    let placed_bottom = (native_bottom / layout.unit).clamp(picture_height, layout.height);
    let content_top = planned_top.max(placed_bottom);
    layout
        .rect(
            0.,
            content_top,
            layout.width,
            layout.height - picture_height,
        )
        .font_family(SAIRA)
        .text_color(rgb(TEXT))
        .bg(rgb(PANEL))
        .when(visible == 1. && content_top == planned_top, |band| {
            band.border_t(layout.px(2.)).border_color(rgba(FAINT))
        })
        .when(content_top > picture_height, |band| {
            // Paint through the complete range that the native edge can occupy.
            // Keep the header below both its requested and laid-out positions.
            let overlap = content_top - picture_height;
            let top = planned_top.min(placed_bottom);
            band.child(
                layout
                    .rect(0., top - content_top, layout.width, content_top - top)
                    .bg(rgb(PANEL)),
            )
            .child(layout.rect(left, -overlap, width, overlap).bg(rgb(PANEL)))
        })
        .child(fullscreen_head(layout, playback, minute))
        .child(fullscreen_controls(
            layout,
            (layout.height - picture_height - layout.bottom_occlusion()).max(0.),
            playback,
            actions,
            pointer,
        ))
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

/// A Pocket band narrower than this keeps only the Channel and the clock in its head.
const POCKET_FULL_HEAD: f32 = 1000.;

fn fullscreen_head(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    minute: super::MinuteFrame,
) -> Div {
    let pocket = layout.pocket().is_some();
    let (left, width) = band_span(layout);
    let reel = playback
        .reel
        .filter(|entries| !pocket && entries.iter().any(Option::is_some));
    let programme = playback
        .programme
        .as_ref()
        .filter(|_| !pocket || width >= POCKET_FULL_HEAD);
    let progress_width = if pocket {
        (width * 0.3).min(552.)
    } else {
        552.
    };
    layout
        .rect(left, 16., width, 68.)
        .flex()
        .items_center()
        .gap(layout.px(24.))
        .child(
            layout
                .text(SAIRA_CLOCK, 34., 34., 700.)
                .size(layout.px(68.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(layout.px(10.))
                .bg(rgb(TALLY))
                .child(zap::number(layout, playback, 68., 34., 21.)),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .when(
                    !playback.show_field() || playback.stage == PlaybackStage::Playing,
                    |tags| tags.child(signal_mark::render(layout, playback, false)),
                )
                .child(
                    div()
                        .flex()
                        .gap(layout.px(4.))
                        .child(status_tag(layout, playback.stage, true))
                        .when_some(playback.quality, |tags, q| {
                            tags.child(quality_tag(layout, q))
                        }),
                ),
        )
        .child(zap::identity(layout, playback, [rgb(TEXT), rgb(TEXT)]))
        .when_some(reel, |head, entries| {
            head.child(zap::channel_reel(layout, entries, playback.roll))
        })
        .when(reel.is_some() && programme.is_some(), |head| {
            head.child(
                div()
                    .flex_none()
                    .w(layout.px(1.))
                    .h(layout.px(44.))
                    .bg(rgba(FAINT)),
            )
        })
        .when_some(programme, |head, p| {
            head.child(
                div()
                    .w(layout.px(progress_width))
                    .flex_none()
                    .child(progress(layout, p, playback.stage)),
            )
        })
        .child(minute.clock(layout, 40.).pl(layout.px(8.)))
}

fn progress(layout: Layout, programme: &PlaybackProgramme<'_>, stage: PlaybackStage) -> Div {
    let live_picture = matches!(stage, PlaybackStage::Playing | PlaybackStage::Paused);
    let thickness = if live_picture { 8. } else { 4. };
    let position = programme.elapsed.clamp(0., 1.);
    let bar = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(layout.px(thickness))
        .rounded_full()
        .bg(if live_picture {
            rgba(0xeef3f838)
        } else {
            rgba(FAINT)
        })
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(gpui::relative(position))
                .h_full()
                .rounded_full()
                .bg(if live_picture {
                    rgba(0x9fe0ffff)
                } else {
                    rgba(DIM)
                }),
        )
        .when(live_picture, |bar| {
            bar.child(
                div()
                    .absolute()
                    .left(gpui::relative(position))
                    .mt(layout.px(-6.))
                    .ml(layout.px(-10.))
                    .size(layout.px(20.))
                    .rounded_full()
                    .bg(rgb(TEXT)),
            )
        });

    div()
        .child(
            div()
                .h(layout.px(26.))
                .flex()
                .items_center()
                .gap(layout.px(10.))
                .child(
                    layout
                        .text(SAIRA, 22., 26., 600.)
                        .flex_none()
                        .child(format!("{} min left", programme.minutes_left)),
                )
                .when_some(programme.next.as_ref(), |line, next| {
                    line.child(
                        layout
                            .text(SAIRA, 22., 26., 400.)
                            .min_w_0()
                            .text_color(rgba(DIM))
                            .truncate()
                            .child(format!("· Next {} {}", next.starts, next.title)),
                    )
                }),
        )
        .child(
            div()
                .h(layout.px(42.))
                .flex()
                .items_center()
                .gap(layout.px(16.))
                .text_color(rgba(DIM))
                .child(
                    layout
                        .text(SAIRA, 22., 22., 400.)
                        .flex_none()
                        .child(programme.starts.to_owned()),
                )
                .child(bar)
                .child(
                    layout
                        .text(SAIRA, 22., 22., 400.)
                        .flex_none()
                        .child(programme.ends.to_owned()),
                ),
        )
}

fn fullscreen_controls(
    layout: Layout,
    height: f32,
    playback: &PlaybackOverlay<'_>,
    controls: &[PlaybackControl],
    pointer: Option<&PlayerPointer>,
) -> Div {
    let leading = controls
        .iter()
        .position(|action| *action == PlaybackControl::ExitFullscreen)
        .unwrap_or(controls.len());
    let (left, right) = controls.split_at(leading);
    let feedback = playback.feedback.or(match playback.stage {
        PlaybackStage::Playing | PlaybackStage::Paused | PlaybackStage::Tuning => None,
        stage => Some(stage.label()),
    });
    let (x, width) = band_span(layout);
    layout
        .rect(
            x,
            (height - FULLSCREEN_CONTROL_HEIGHT - 20.).max(86.),
            width,
            FULLSCREEN_CONTROL_HEIGHT,
        )
        .flex()
        .items_center()
        .gap(layout.px(12.))
        .children(
            left.iter()
                .map(|action| control(layout, *action, playback, pointer)),
        )
        .child(
            layout
                .text(SAIRA, 21., 26., 400.)
                .flex_1()
                .min_w_0()
                .px(layout.px(12.))
                .text_color(rgba(DIM))
                .truncate()
                .when_some(feedback, |line, feedback| line.child(feedback.to_owned())),
        )
        .children(
            right
                .iter()
                .map(|action| control(layout, *action, playback, pointer)),
        )
}

fn control(
    layout: Layout,
    action: PlaybackControl,
    playback: &PlaybackOverlay<'_>,
    pointer: Option<&PlayerPointer>,
) -> Div {
    use PlaybackControl as Control;
    if action == Control::Volume {
        return volume_slider(layout, playback, pointer);
    }
    let focused = playback.focus.is_some_and(|focus| focus.same_slot(action));
    if layout.pocket().is_some() {
        return pocket::icon_control(layout, action, FULLSCREEN_CONTROL_HEIGHT, focused, pointer);
    }
    let (label, icon, detail) = match action {
        Control::EnterFullscreen => ("Full screen", EXPAND, None),
        Control::ExitFullscreen
            if playback.stage == PlaybackStage::Failed || layout.profile != Profile::Tv =>
        {
            (
                if playback.home {
                    "Back to Home"
                } else {
                    "Back to Guide"
                },
                SHRINK,
                None,
            )
        }
        Control::ExitFullscreen => ("Exit fullscreen", SHRINK, None),
        Control::Pause => ("Pause", PAUSE, None),
        Control::Resume => ("Resume", PLAY, None),
        Control::SetMuted(true) => ("Mute", VOLUME, None),
        Control::SetMuted(false) => ("Unmute", MUTED, None),
        Control::Restart => ("Restart", RESTART, None),
        Control::CopyDiagnostics => (playback.copy_label, CLIPBOARD, None),
        Control::AudioTrack => ("Audio", AUDIO, playback.audio_track),
        Control::Quality => ("Quality", QUALITY, playback.quality),
        Control::PictureInPicture => ("Picture in picture", pocket::PICTURE_IN_PICTURE, None),
        Control::More => ("More", pocket::MORE, None),
        Control::Stop => ("Stop", STOP, None),
        Control::Volume => unreachable!("drawn by volume_slider"),
    };
    let ink = if focused { ON_ICE } else { TEXT };
    clickable(
        layout.text(SAIRA, 27., 28., 650.),
        pointer,
        PlayerClick::Control(action),
    )
    .h(layout.px(FULLSCREEN_CONTROL_HEIGHT))
    .flex_none()
    .flex()
    .items_center()
    .gap(layout.px(10.))
    .pl(layout.px(20.))
    .pr(layout.px(24.))
    .rounded_full()
    .bg(rgb(if focused { ICE } else { CELL_ELAPSED }))
    .text_color(rgb(ink))
    .child(layout.icon(icon, 27.36, rgb(ink)))
    .child(label)
    .when_some(detail, |button, value| {
        button
            .child(
                layout
                    .text(SAIRA, 24., 28., 600.)
                    .max_w(layout.px(152.))
                    .truncate()
                    .child(value.to_owned()),
            )
            .child(layout.icon(CHEVRON, 18., rgb(ink)))
    })
}

/// A track of equal steps, each setting its own level, so a press or a drag
/// needs no element bounds.
fn volume_slider(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    pointer: Option<&PlayerPointer>,
) -> Div {
    let focused = playback.focus == Some(PlaybackControl::Volume);
    let level = playback.volume.clamp(0., 1.);
    let fill = if playback.muted { rgba(DIM) } else { rgb(ICE) };
    let step = VOLUME_WIDTH / VOLUME_STEPS as f32;
    let track = div()
        .relative()
        .w(layout.px(VOLUME_WIDTH))
        .h(layout.px(FULLSCREEN_CONTROL_HEIGHT))
        .child(
            layout
                .rect(0., FULLSCREEN_CONTROL_HEIGHT / 2. - 3., VOLUME_WIDTH, 6.)
                .rounded_full()
                .bg(rgba(FAINT)),
        )
        .child(
            layout
                .rect(
                    0.,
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
                    VOLUME_WIDTH * level - 10.,
                    FULLSCREEN_CONTROL_HEIGHT / 2. - 10.,
                    20.,
                    20.,
                )
                .rounded_full()
                .bg(rgb(if focused { ICE } else { TEXT })),
        )
        .children(pointer.map(|pointer| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .children((0..VOLUME_STEPS).map(|index| {
                    let level = (index + 1) as f32 / VOLUME_STEPS as f32;
                    let press = Rc::clone(pointer);
                    let drag = Rc::clone(pointer);
                    div()
                        .debug_selector(|| VOLUME_STEP.into())
                        .w(layout.px(step))
                        .h_full()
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
                }))
        }));
    div()
        .flex_none()
        .px(layout.px(12.))
        .rounded_full()
        .when(focused, |slider| {
            slider.border(layout.px(2.)).border_color(rgb(ICE))
        })
        .child(track)
}

fn status_tag(layout: Layout, stage: PlaybackStage, fullscreen: bool) -> Div {
    if fullscreen && stage == PlaybackStage::Tuning {
        return div();
    }

    let (fill, ink) = match stage {
        PlaybackStage::Playing => (0xff5d5dff, TEXT),
        PlaybackStage::Reconnecting => (0x6b4817ff, 0xffe2bd),
        PlaybackStage::Failed => (ERROR_FILL, ERROR),
        _ => (0x243858ff, TEXT),
    };
    let (height, font_size) = if fullscreen { (26., 16.) } else { (21., 15.) };
    layout
        .text(SAIRA, font_size, font_size, 700.)
        .h(layout.px(height))
        .px(layout.px(8.))
        .flex_none()
        .flex()
        .items_center()
        .rounded(layout.px(4.))
        .bg(rgba(fill))
        .text_color(rgb(ink))
        .child(stage.label().to_ascii_uppercase())
}

fn quality_tag(layout: Layout, value: &str) -> Div {
    layout
        .text(SAIRA, 16., 16., 700.)
        .h(layout.px(26.))
        .px(layout.px(8.))
        .flex_none()
        .flex()
        .items_center()
        .rounded(layout.px(5.))
        .bg(rgba(0xeef3f824))
        .border(layout.px(1.5))
        .border_color(rgba(0xeef3f899))
        .child(value.to_owned())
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
const CHEVRON: &[u8] = include_bytes!("../../assets/icons/chevron-down.svg");

pub(crate) mod pocket;
