use std::sync::Arc;

use chrono::Utc;
use sparrow_core::{ChannelId, ChannelProfile};
use sparrow_installed_catalog::{
    InstalledCatalog, SubjectText, WatchHistoryError, WatchRecordId, WatchedChannel,
};
use tokio::time::{Instant, sleep_until};

use super::{
    ViewingMessage, ViewingSignal, ViewingSignals, WatchPolicy,
    recorder::{Moment, Opening, Recorder, RecorderEffect},
};

/// Loads Watch History, then records the viewings `signals` report until
/// every sender is gone. Without signals it only loads, which settles a
/// checkpoint a previous run left behind.
///
/// Start it after the catalog status is published. An error means
/// recording is off for the rest of the run; it holds no Channel text.
pub async fn record_watch_history(
    catalog: Arc<InstalledCatalog>,
    signals: Option<ViewingSignals>,
    policy: WatchPolicy,
) -> Result<(), WatchHistoryError> {
    catalog.load_watch_history().await?;
    let Some(ViewingSignals(mut signals)) = signals else {
        return Ok(());
    };
    let mut recorder = Recorder::new(policy);
    loop {
        let checkpoint_at = recorder.next_checkpoint();
        let message = tokio::select! {
            // A queued signal happened before any overdue checkpoint, so it
            // is applied first.
            biased;
            message = signals.recv() => message,
            () = sleep_until_std(checkpoint_at) => {
                let effect = recorder.tick(Instant::now().into_std());
                apply(&catalog, effect).await?;
                continue;
            }
        };
        let effect = match message {
            Some(ViewingMessage::Signal { at, wall, signal }) => {
                let moment = Moment { at, wall };
                match signal {
                    ViewingSignal::PictureConfirmed(channel) => {
                        recorder.picture_confirmed(&channel, moment, || open(&catalog, &channel))
                    }
                    ViewingSignal::PictureLost => recorder.picture_lost(moment),
                    ViewingSignal::SessionEnded => recorder.session_ended(moment),
                }
            }
            Some(ViewingMessage::Flush(acknowledge)) => {
                let _ = acknowledge.send(());
                None
            }
            Some(ViewingMessage::Clear(acknowledge)) => {
                // A failed clear never ends recording.
                let cleared = catalog.clear_watch_history().await;
                if cleared.is_ok() {
                    recorder.forget();
                } else {
                    // The clear may have removed the checkpoint, and a paused
                    // viewing has no tick or loss to write it again. Put the
                    // last one back as it was; if that fails too, the viewing
                    // stays unsaved for the next tick or loss.
                    let _ = apply(&catalog, recorder.restore_checkpoint()).await;
                }
                let _ = acknowledge.send(cleared);
                None
            }
            None => {
                // The owner is gone without ending the session; end it now.
                let effect = recorder.session_ended(Moment {
                    at: Instant::now().into_std(),
                    wall: Utc::now(),
                });
                return apply(&catalog, effect).await;
            }
        };
        apply(&catalog, effect).await?;
    }
}

/// A Channel the catalog cannot resolve, or whose name may not be
/// recorded, opens nothing.
fn open(catalog: &InstalledCatalog, channel: &ChannelId) -> Option<Opening> {
    let profile = catalog.core().channel_profile(channel).ok()?;
    Some(Opening {
        id: WatchRecordId::random(),
        channel: watched_channel(&profile)?,
        family: profile.family().into(),
    })
}

fn watched_channel(profile: &ChannelProfile) -> Option<WatchedChannel> {
    let subject = profile.event().map(|event| SubjectText {
        title: event.title(),
        sides: event.sides().map(|sides| (sides.home(), sides.away())),
        label: event.service(),
        starts_at: event.starts_at(),
    });
    WatchedChannel::new(profile.base_name(), profile.group(), subject)
}

async fn apply(
    catalog: &Arc<InstalledCatalog>,
    effect: Option<RecorderEffect>,
) -> Result<(), WatchHistoryError> {
    match effect {
        Some(RecorderEffect::Checkpoint(viewing)) => catalog.checkpoint_viewing(viewing).await,
        Some(RecorderEffect::Close(record)) => catalog.close_viewing(record).await,
        None => Ok(()),
    }
}

async fn sleep_until_std(deadline: Option<std::time::Instant>) {
    match deadline {
        Some(deadline) => sleep_until(Instant::from_std(deadline)).await,
        None => std::future::pending().await,
    }
}
