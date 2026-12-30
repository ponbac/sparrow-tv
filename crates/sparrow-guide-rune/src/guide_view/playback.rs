use super::*;
use crate::{
    Guide,
    guide_surface::playback_ui::{Control, PlaybackUi, PlayerMenu, Stage},
};
use rune::{
    Anim, Beat, Color, Curve, Easing, El, LoopSpec, Pixels, Sequence, SurfaceFit, Transition, el,
    row,
};
use sparrow_guide_session::playback::quality_name;
use std::sync::LazyLock;
macro_rules! icon {
    ($path:literal) => {
        LazyLock::new(|| icons::mask(concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $path,
            "</svg>"
        ).as_bytes(),192))
    };
}
mod cast;
mod corner;
mod fullscreen;
mod match_line;
pub(super) mod pocket;
mod signal_mark;
mod tune;
mod zap;
pub(super) const TALLY: u32 = 0xff5d5d;

pub(super) const LIVE: Text = text("Live", "Direkt");

const AMBER: u32 = 0xffb45d;
/// The docked player's outer corners.
const DOCK_RADIUS: f32 = 8.;

impl Stage {
    pub(super) const fn label(self) -> Text {
        match self {
            Self::Playing => LIVE,
            Self::Paused => text("Paused", "Pausad"),
            Self::Tuning => text("Tuning", "Startar"),
            Self::Reconnecting => text("Reconnecting", "Återansluter"),
            Self::Stopping => text("Stopping", "Stoppar"),
            Self::Failed => text("Playback failed", "Uppspelningen misslyckades"),
        }
    }
    /// For a tag beside the channel.
    pub(super) const fn short_label(self) -> Text {
        match self {
            Self::Failed => text("Failed", "Fel"),
            Self::Reconnecting => text("Retrying", "Försöker"),
            _ => self.label(),
        }
    }
    pub(super) fn color(self) -> Color {
        Color::srgb(match self {
            Self::Playing => TALLY,
            Self::Paused => TEXT,
            Self::Reconnecting => AMBER,
            Self::Failed => ERROR,
            _ => ACCENT,
        })
    }
}

struct Station<'a> {
    identity: u32,
    number: u32,
    name: &'a str,
    programme: Option<&'a str>,
    remaining: Option<String>,
}
pub(super) fn render(mut root: El, s: &Guide, reduced_motion: bool) -> El {
    let p = &s.playback;
    let Some(target) = p.shown() else { return root };
    let subject = p.station();
    let now = s.now.to_utc();
    let programme = subject.and_then(|sub| sub.current(now));
    let (channel, title) = s.playing_names();
    let event = s.home.state.playing_event();
    let station = Station {
        identity: subject.map_or(target.number, |s| s.family.number()),
        number: p.shown_number(target),
        name: channel.unwrap_or_default(),
        programme: title.as_deref(),
        remaining: programme.filter(|_| event.is_none()).map(|slot| {
            board::minutes_left_label(
                sparrow_tv_guide::time::minutes_left(slot.ends_at(), now),
                s.layout.language,
            )
        }),
    };
    let l = s.layout;
    let full = p.fullscreen();
    let [grown, chrome] = p.growth.shown(reduced_motion);
    let screen = [0., 0., l.width, l.height];
    let [x, y, w, h] = std::array::from_fn(|i| l.m.dock[i] + (screen[i] - l.m.dock[i]) * grown);
    let over = s.home_over_picture();
    let staged = s.home_staged();
    let radius = if over {
        0.
    } else if staged {
        page::RADIUS
    } else {
        picture_radius(l)
    };
    let pic_r = l.px(radius * (1. - grown));
    // Inside the card on Home, its art is in view until there is a picture.
    let in_card = staged && grown == 0.;
    let mut picture = l
        .rect(x, y, w, h)
        .key("picture")
        .animated_changes()
        .transition(Transition::identity());
    if pic_r > 0. {
        picture = picture.clip_rounded(pic_r);
    }
    let retained = retained(s);
    let casting = p.cast.holds_playback();
    if casting {
        picture = picture.child(cast::card(l, p, w));
    } else if let Some(still) = recovery(s) {
        picture = picture.fill(Color::srgb(INK)).child(
            el().w_full()
                .h_full()
                .pixels_fit(still, SurfaceFit::Fit)
                .grayscale(1.)
                .opacity(0.4),
        );
    } else if retained || matches!(p.stage(), Stage::Playing | Stage::Paused) {
        picture = picture.fill(Color::BLACK);
        picture = if let Some(decoded) = &s.picture {
            picture.pixels_fit(decoded, SurfaceFit::Fit)
        } else if let Some((still, _)) = &p.flight
            && !reduced_motion
        {
            picture.pixels_fit(still, SurfaceFit::Fit)
        } else {
            picture.blend_mode(rune::BlendMode::DstOut)
        };
    }
    let field = !retained
        && !casting
        && match p.stage() {
            Stage::Tuning | Stage::Stopping => !in_card,
            Stage::Reconnecting | Stage::Failed => true,
            Stage::Playing | Stage::Paused => false,
        };
    // The picture is a hole in the Guide, so the field has to fade from on top of it.
    let mut cover = l.rect(x, y, w, h).key("tuning-cover").animated_changes();
    if pic_r > 0. {
        cover = cover.clip_rounded(pic_r);
    }
    // Home covers the lower part of the picture. What is said there moves up.
    let clear = if over { h * (0.52 + 0.48 * grown) } else { h };
    if field {
        cover = cover.child(tune::field(l, p, w, h, clear));
    }
    if grown == 0.
        && !over
        && !staged
        && !reduced_motion
        && !casting
        && let Some(lock) = tune::lock(l, p)
    {
        root = root.child(lock);
    }
    if staged {
        if in_card {
            // A picture that stops is gone at once.
            let comes = Transition::asymmetric(Transition::opacity(), Transition::identity());
            picture = picture
                .transition(comes)
                .transition_motion(Curve::tween(0.24, Easing::EASE_OUT), Anim::INSTANT);
        }
        root = root.children((pictured(s) || !in_card).then_some(picture));
    } else {
        root = root.child(picture);
    }
    root = root.child(cover);
    if chrome > 0. && !over && !staged {
        let mut dock_chrome = el().key("dock-chrome").absolute(0., 0.).w_full().h_full();
        if chrome < 1. {
            dock_chrome = dock_chrome.opacity(chrome);
        }
        dock_chrome = if l.compact_pocket() {
            pocket::render(dock_chrome, s, &station)
        } else {
            let dock_ver = (
                p.dock_focus,
                p.stage() as u8,
                field,
                reduced_motion,
                p.landing.is_some(),
                p.roll
                    .map(|(d, _)| d == sparrow_core::ChannelDirection::Next),
                station.identity,
                station.number,
                station.name,
                station.programme,
                station.remaining.as_deref(),
                l.memo_key(),
            );
            dock_chrome.child(rune::memo("player-dock", dock_ver, || {
                dock(l, p, &station, field, reduced_motion)
            }))
        };
        root = root.child(if full {
            dock_chrome.inert()
        } else {
            dock_chrome
        });
    }
    let mut controls = stage("player-controls");
    if full {
        controls = controls.child(fullscreen::render(s, &station));
    }
    root.child(controls)
}
/// The last picture, while the stream reconnects. Not on the way to another Channel.
fn recovery(s: &Guide) -> Option<&Pixels> {
    let p = &s.playback;
    p.recovery
        .as_ref()
        .filter(|_| p.state.pending_zap.is_none())
}
/// Whether the last picture stays while the player starts again.
fn retained(s: &Guide) -> bool {
    use sparrow_installed_playback::tv::TvPlaybackPhase::{ReplacingAudio, Starting};
    let state = &s.playback.state;
    s.picture.is_none()
        && state.first_picture.is_some()
        && state.pending_zap.is_none()
        && matches!(state.phase, Starting | ReplacingAudio)
}
/// Whether a picture, or something in its place, hides what is behind it.
pub(super) fn pictured(s: &Guide) -> bool {
    let p = &s.playback;
    p.cast.holds_playback()
        || recovery(s).is_some()
        || retained(s)
        || matches!(p.stage(), Stage::Playing | Stage::Paused)
}
fn picture_radius(l: Layout) -> f32 {
    if l.compact_pocket() { DOCK_RADIUS } else { 0. }
}
fn dock(l: Layout, p: &PlaybackUi, station: &Station, field: bool, reduced_motion: bool) -> El {
    let [x, y, picture_width, h] = l.m.dock;
    // Keep the entire picture and all five TV rows below the shared tabs.
    // The playing caption occupies the foot of the adjacent preview.
    let left = l.m.safe[0] + l.dock_preview_x();
    let w = l.m.safe[2] - l.dock_preview_x() - layout::GUTTER;
    let focused = p.dock_focus && l.focus_visible;
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let dim = Color::srgba(if focused { ON_ACCENT_DIM } else { DIM });
    let stage = p.stage();
    let mut bar = l
        .rect(left, y + h - layout::DOCK_CAPTION, w, layout::DOCK_CAPTION)
        .center_y()
        .px(l.px(10.))
        .gap(l.px(10.))
        .fill(Color::srgb(if focused { ACCENT } else { PANEL }))
        .radius(l.px(DOCK_RADIUS));
    if !focused {
        bar = bar.group_fill(Color::srgb(CELL_HOVER));
    }
    if !field {
        bar = bar.child(signal_mark::caption(l, p, focused, reduced_motion));
    }
    let mut name = l.text(station.name.to_owned(), SAIRA, 20., 24., 600.);
    if station.programme.is_some() {
        name = name.max_w(l.px((w * 0.35).min(216.)));
    }
    bar = bar
        .child(zap::number(l, p, station.number, 20., 22., ink))
        .child(name.shrink().truncate().color(ink));
    if stage != Stage::Playing {
        bar = bar.child(
            row()
                .px(l.px(7.))
                .radius(l.px(4.))
                .fill(stage.color().alpha(0.19))
                .child(
                    l.text(
                        stage.short_label().get(l.language).to_uppercase(),
                        SAIRA,
                        15.,
                        21.,
                        700.,
                    )
                    .color(if focused { ink } else { stage.color() }),
                ),
        );
    }
    bar = bar.child(
        l.text(
            station.programme.unwrap_or_default().to_owned(),
            SAIRA,
            20.,
            24.,
            400.,
        )
        .grow(1.)
        .min_w(0.)
        .truncate()
        .color(dim),
    );
    if let Some(left) = &station.remaining
        && w > 440.
    {
        bar = bar.child(l.text(left.clone(), SAIRA, 20., 24., 500.).color(dim));
    }
    let expand = |button: El| {
        button
            .role("button")
            .label(FULLSCREEN.get(l.language))
            .pressable()
            .hover_group_pointer()
            .on_press(|s: &mut Guide| {
                s.toggle_fullscreen();
            })
    };
    el().w_full()
        .h_full()
        .child(expand(
            l.rect(x, y - 5., picture_width, h + 5.)
                .key("player-dock")
                .child(l.rect(0., 0., picture_width, 5.).fill(stage.color())),
        ))
        .child(expand(
            bar.key("player-caption").child(l.icon(&EXPAND, 20., dim)),
        ))
}
static MORE: LazyLock<Pixels> = icon!(r#"<path d="M5 12h.2M12 12h.2M19 12h.2" stroke-width="3"/>"#);
static NEXT_PAGE: LazyLock<Pixels> = icon!(r#"<path d="m9 18 6-6-6-6"/>"#);
static EXPAND: LazyLock<Pixels> = icon!(r#"<path d="M15 3h6v6m0-6-7 7m-5 11H3v-6m0 6 7-7"/>"#);
static SHRINK: LazyLock<Pixels> = icon!(r#"<path d="M21 3l-7 7m6 0h-6V4M3 21l7-7m-6 0h6v6"/>"#);
static PAUSE: LazyLock<Pixels> = icon!(
    r#"<rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/>"#
);
pub(super) static PLAY: LazyLock<Pixels> = icon!(r#"<path d="m8 5 12 7-12 7z"/>"#);
static VOLUME: LazyLock<Pixels> =
    icon!(r#"<path d="M11 5 6 9H3v6h3l5 4V5m4 4a4 4 0 0 1 0 6m2.8-8.8a8 8 0 0 1 0 11.6"/>"#);
static MUTED: LazyLock<Pixels> = icon!(r#"<path d="M11 5 6 9H3v6h3l5 4V5m5 4 6 6m0-6-6 6"/>"#);
static RESTART: LazyLock<Pixels> = icon!(r#"<path d="M3 12a9 9 0 1 1 2.64 6.36M3 12V6m0 6h6"/>"#);
static AUDIO: LazyLock<Pixels> =
    icon!(r#"<path d="M3 14v-3a9 9 0 0 1 18 0v3m-18 0v4h5v-6H3zm18 0v4h-5v-6h5z"/>"#);
static QUALITY: LazyLock<Pixels> = icon!(r#"<path d="M5 19v-4m7 4v-8m7 8V5"/>"#);
pub(super) static CLIPBOARD: LazyLock<Pixels> = icon!(
    r#"<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>"#
);
static PIP: LazyLock<Pixels> =
    icon!(r#"<rect x="2" y="4" width="20" height="16" rx="2"/><path d="M12 11h7v6h-7z"/>"#);
static STOP: LazyLock<Pixels> = icon!(r#"<rect x="6" y="6" width="12" height="12" rx="2"/>"#);
