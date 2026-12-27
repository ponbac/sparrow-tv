//! Follows casting outside the app: its foreground service, notification and
//! volume keys.

use std::sync::Arc;

use jni::{EnvUnowned, objects::JObject};
#[cfg(feature = "fixture")]
use sparrow_cast::Rehearsal;
use sparrow_cast::{Caster, Titles};
use sparrow_core::CatalogAccess;
use sparrow_guide_session::playback::channel_title;
use sparrow_installed_playback::tv::{
    CastLink, CastState, Casting as _, TvPlaybackCommand, TvPlaybackPhase, TvPlaybackSnapshot,
};
use tokio::sync::watch;

use crate::{activity, android_player::AndroidPlayer, updater};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct CastStatus {
    pub device: Option<Arc<str>>,
    pub channel: String,
    pub connecting: bool,
    pub paused: bool,
    pub volume: f64,
    pub fixed_volume: bool,
}

pub(super) fn caster(player: &Arc<AndroidPlayer>) -> Arc<Caster> {
    let caster = Caster::new(
        Arc::<AndroidPlayer>::clone(player),
        Arc::<AndroidPlayer>::clone(player),
    );
    #[cfg(feature = "fixture")]
    if let Some(rehearsal) = rehearsal() {
        return Arc::new(caster.rehearsing(rehearsal));
    }
    Arc::new(caster)
}

pub(super) fn titles(core: CatalogAccess) -> Titles {
    Arc::new(move |target| {
        let generation = core.status().generation()?;
        let family = core.channel_family(generation, target.number).ok()??;
        let channel = family
            .variants()
            .iter()
            .find(|channel| channel.id() == &target.channel)?;
        Some(channel_title(channel).to_owned())
    })
}

pub(super) async fn follow(
    mut cast: watch::Receiver<CastState>,
    mut playback: watch::Receiver<TvPlaybackSnapshot>,
    titles: Titles,
) {
    let mut shown = CastStatus::default();
    let mut searching = false;
    loop {
        let state = cast.borrow_and_update().clone();
        if state.searching != searching {
            searching = state.searching;
            activity::listen_for_tvs(searching);
        }
        let status = state
            .link
            .device()
            .map_or_else(CastStatus::default, |device| {
                let snapshot = playback.borrow_and_update();
                CastStatus {
                    device: Some(Arc::clone(&device.name)),
                    channel: snapshot
                        .selected
                        .as_ref()
                        .and_then(|target| titles(target))
                        .unwrap_or_default(),
                    connecting: matches!(state.link, CastLink::Connecting(_)),
                    paused: matches!(
                        snapshot.phase,
                        TvPlaybackPhase::Idle
                            | TvPlaybackPhase::Paused(_)
                            | TvPlaybackPhase::Failed { .. }
                    ),
                    volume: state.volume.map_or(0., |volume| volume.level),
                    fixed_volume: state.volume.is_none_or(|volume| volume.fixed),
                }
            });
        if status != shown {
            activity::show_cast(&status);
            let ended = status.device.is_none();
            shown = status;
            if ended {
                updater::install_automatically();
            }
        }
        let changed = tokio::select! {
            changed = cast.changed() => changed,
            changed = playback.changed() => changed,
        };
        if changed.is_err() {
            return;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CastService_nativeCommand(
    _: EnvUnowned,
    _: JObject,
    command: i32,
    value: f64,
) {
    let Some(playback) = crate::playback::get() else {
        return;
    };
    match command {
        0 => playback.send_critical(TvPlaybackCommand::Resume),
        1 => playback.send_critical(TvPlaybackCommand::Pause),
        2 => playback.caster.disconnect(),
        3 => playback.caster.set_volume(value),
        _ => {}
    }
}

/// An emulator has no local network. Name a receiver and the way back with
/// `adb shell setprop debug.zippa.cast 10.0.2.2:8009,192.0.2.1:18208`.
#[cfg(feature = "fixture")]
fn rehearsal() -> Option<Rehearsal> {
    let mut value = [0_u8; libc::PROP_VALUE_MAX as usize];
    // SAFETY: the buffer has the size the call requires, and both are C strings.
    let length = unsafe {
        libc::__system_property_get(c"debug.zippa.cast".as_ptr(), value.as_mut_ptr().cast())
    };
    let value = std::str::from_utf8(value.get(..usize::try_from(length).ok()?)?).ok()?;
    let (receiver, relay) = value.split_once(',')?;
    Some(Rehearsal {
        receiver: receiver.parse().ok()?,
        relay: Some(relay.parse().ok()?),
    })
}
