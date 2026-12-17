//! The worker: the one task that reads and writes the saved settings and
//! the device's sync record, and makes every check, one command at a time.
//! It reads what was received through the Hub at start-up too; the writer
//! (`writer.rs`) writes it.

use std::{future::Future, pin::Pin, sync::Arc, time::Instant};

use sparrow_core::HubFollow;
use sparrow_installed_catalog::{
    AcknowledgedFollows, DeviceId, Durability, FollowsBatch, FollowsError, HubDraft, HubDraftError,
    HubPosition, HubReceived, HubSettings, HubSettingsUnavailable, HubSync, InstalledCatalog,
    PreparedFollows, PublishedFollows, ReceivedFile, StoredHub, WatchHistoryState,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};

use crate::{
    HubCheck, HubChecking, HubError, HubRemoveError, HubRevision, HubSaveError, HubShareError,
    Model, Request, Shared,
    presses::Press,
    settings::{CheckBegan, Checked, Setup},
    transport::{Failure, HubClient},
};

/// What the owner reads and writes: the catalog's private store, the
/// Watch History it shares and the Follows it syncs.
pub(crate) trait Store: Send + Sync + 'static {
    fn load(&self) -> Pending<Result<Option<StoredHub>, HubSettingsUnavailable>>;
    /// Replaces the record atomically: on `Err` the one before stands.
    fn save(&self, stored: StoredHub) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    fn remove(&self) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    /// `None`: nothing kept.
    fn load_sync(&self) -> Pending<Result<Option<HubSync>, HubSettingsUnavailable>>;
    fn save_sync(&self, sync: HubSync) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    fn load_received(&self) -> Pending<Result<ReceivedFile, HubSettingsUnavailable>>;
    fn save_received(
        &self,
        received: HubReceived,
    ) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    fn remove_received(&self) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    /// Keeps the file's consent and position and no viewing, without the
    /// file read: see [`InstalledCatalog::forget_hub_received_viewings`].
    fn forget_received_viewings(&self) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    /// The live Watch History, which an upload reads before each batch.
    fn history(&self) -> watch::Receiver<WatchHistoryState>;
    /// Follows as published, with the viewer's edits that made them: see
    /// [`InstalledCatalog::subscribe_follows`].
    fn follows(&self) -> watch::Receiver<PublishedFollows>;
    /// See [`InstalledCatalog::prepare_hub_follows`].
    fn prepare_follows(
        &self,
        list: Vec<HubFollow>,
        still: Still,
    ) -> Pending<Result<PreparedFollows, FollowsError>>;
    /// See [`InstalledCatalog::acknowledge_hub_follows`].
    fn acknowledge_follows(
        &self,
        sent: FollowsBatch,
        stored: Vec<HubFollow>,
        still: Still,
    ) -> Pending<Result<AcknowledgedFollows, FollowsError>>;
}

pub(crate) type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Whether a write of the Hub's answer about Follows may still begin:
/// asked once, under the store's lock, which is taken before the model's.
pub(crate) type Still = Box<dyn FnOnce() -> bool + Send>;

#[expect(
    clippy::disallowed_methods,
    reason = "the owner is the one way to the Hub settings"
)]
impl Store for Arc<InstalledCatalog> {
    fn load(&self) -> Pending<Result<Option<StoredHub>, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.load_hub_settings().await })
    }

    fn save(&self, stored: StoredHub) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.save_hub_settings(stored).await })
    }

    fn remove(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.remove_hub_settings().await })
    }

    fn load_sync(&self) -> Pending<Result<Option<HubSync>, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.load_hub_sync().await })
    }

    fn save_sync(&self, sync: HubSync) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.save_hub_sync(sync).await })
    }

    fn load_received(&self) -> Pending<Result<ReceivedFile, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.load_hub_received().await })
    }

    fn save_received(
        &self,
        received: HubReceived,
    ) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.save_hub_received(received).await })
    }

    fn remove_received(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.remove_hub_received().await })
    }

    fn forget_received_viewings(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.forget_hub_received_viewings().await })
    }

    fn history(&self) -> watch::Receiver<WatchHistoryState> {
        self.subscribe_watch_history()
    }

    fn follows(&self) -> watch::Receiver<PublishedFollows> {
        self.subscribe_follows()
    }

    fn prepare_follows(
        &self,
        list: Vec<HubFollow>,
        still: Still,
    ) -> Pending<Result<PreparedFollows, FollowsError>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.prepare_hub_follows(list, still).await })
    }

    fn acknowledge_follows(
        &self,
        sent: FollowsBatch,
        stored: Vec<HubFollow>,
        still: Still,
    ) -> Pending<Result<AcknowledgedFollows, FollowsError>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.acknowledge_hub_follows(sent, stored, still).await })
    }
}

/// Who asked for a check of the saved settings: the owner, by Test or at
/// start-up, or a driver, for a request it is about to make.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Asker {
    Owner,
    Driver,
}

pub(crate) enum Command {
    Load,
    /// Test, or a driver's check, asked for when `asked` was the newest
    /// press.
    Check {
        asked: Press,
        by: Asker,
    },
    /// The start-up check, which runs only while nothing has been pressed.
    StartUpCheck,
    /// A Save whose press was redeemed with its draft.
    Save {
        press: Press,
        shown: HubRevision,
        draft: HubDraft,
        reply: oneshot::Sender<Result<Durability, HubSaveError>>,
    },
    Remove {
        shown: HubRevision,
        reply: oneshot::Sender<Result<Durability, HubRemoveError>>,
    },
    /// Turns sharing on or off, from a sheet showing the settings of
    /// `shown`, by writing the settings record with or without a consent.
    Share {
        shown: HubRevision,
        on: bool,
        reply: oneshot::Sender<Result<Durability, HubShareError>>,
    },
    /// Writes the position beside the settings record as the model holds
    /// it when this runs.
    WriteSync,
    /// Answers once everything queued before it has run.
    #[cfg(test)]
    Settled(oneshot::Sender<()>),
}

/// How a request ended.
enum RequestEnd<T> {
    /// The Hub answered, or the request failed on its own, and the answer
    /// was acted on.
    Answered(T),
    /// A press came since the request was asked for.
    Pressed,
    /// The Hub's runtime stopped with no press since.
    Stopped,
}

/// Runs the commands in the order they were queued.
pub(crate) struct Worker {
    pub(crate) shared: Arc<Shared>,
    /// Shared with the writer.
    pub(crate) store: Arc<dyn Store>,
    pub(crate) client: HubClient,
    /// The Hub's own runtime, for requests only.
    pub(crate) requests: Handle,
}

impl Drop for Worker {
    /// However the worker ends, with the queue closed or its runtime gone,
    /// even before it first ran, it takes no more commands, its request
    /// ends too and the state it leaves claims no activity.
    fn drop(&mut self) {
        let mut model = self.shared.model();
        model.commands = None;
        model.end_request(|_| true);
        model.end_side_requests();
        model.removals = 0;
        model.checks = 0;
        model.check_waiters.clear();
        model.writer_ends();
        self.shared.publish(&model);
    }
}

/// How a Save's work ended, before its last change to the model.
enum SaveEnd {
    /// The reply is known. `None`: the Hub stopped.
    Replied(Option<Result<Durability, HubSaveError>>),
    /// The settings are written; they become the saved ones when the Save
    /// is done.
    Written {
        record: StoredHub,
        connected_at: Instant,
        durability: Durability,
        press: Press,
    },
}

impl SaveEnd {
    fn finish(self, model: &mut Model) -> Option<Result<Durability, HubSaveError>> {
        match self {
            Self::Replied(reply) => reply,
            Self::Written {
                record,
                connected_at,
                durability,
                press,
            } => {
                // The check of these same settings was recorded as the
                // saved Hub's when it answered.
                let check = if model.settings.saved_settings() == Some(record.settings()) {
                    Checked::Not
                } else {
                    Checked::At(connected_at)
                };
                model.record_written = durability;
                model.replace(Some(record), check);
                Some(if model.presses.is_newest(&press) {
                    Ok(durability)
                } else {
                    Err(HubSaveError::Superseded)
                })
            }
        }
    }
}

impl Worker {
    pub(crate) async fn run(self, mut queue: mpsc::UnboundedReceiver<Command>) {
        // Each command counts as done before its caller hears of it.
        while let Some(command) = queue.recv().await {
            match command {
                Command::Load => {
                    let loaded = self.store.load().await;
                    // What was received is read only beside settings that
                    // were read: it belongs to their consent. However the
                    // read ends, the writer takes over from it.
                    let received = match &loaded {
                        Ok(_) => Some(self.store.load_received().await),
                        Err(_) => None,
                    };
                    let stored = loaded.unwrap_or_else(|error| {
                        log::warn!("The Hub is off for this run: {error}");
                        None
                    });
                    let consent = stored.as_ref().and_then(StoredHub::consent).is_some();
                    let (device, position) = self.load_device(consent).await;
                    self.done(|model| {
                        model.settings.load(stored, device, position.as_ref());
                        model.received_loaded(received);
                        model.end_stale_requests();
                    });
                }
                Command::Check { asked, by } => {
                    let answered = self.check_saved(Some(asked), by).await;
                    self.check_done(answered);
                }
                Command::StartUpCheck => {
                    let answered = self.check_saved(None, Asker::Owner).await;
                    self.check_done(answered);
                }
                Command::Save {
                    press,
                    shown,
                    draft,
                    reply,
                } => {
                    let ended = self.save(press, shown, &draft).await;
                    // `None`: the Hub stopped, and the caller hears so.
                    self.done_and_reply(reply, |model| {
                        model.changes -= 1;
                        ended.finish(model)
                    });
                }
                Command::Remove { shown, reply } => {
                    // The consent goes with the record.
                    let removed = self.remove(shown).await;
                    self.done_and_reply(reply, |model| {
                        if let Ok(durability) = removed {
                            model.record_written = durability;
                            model.replace(None, Checked::Not);
                        }
                        model.changes -= 1;
                        model.removals -= 1;
                        Some(removed)
                    });
                }
                Command::Share { shown, on, reply } => {
                    let shared = self.share(shown, on).await;
                    self.done_and_reply(reply, |model| {
                        model.sharing_changes -= 1;
                        Some(shared.map(|(written, durability)| {
                            if let Some(stored) = written {
                                model.replace(Some(stored), Checked::Not);
                            }
                            durability
                        }))
                    });
                }
                Command::WriteSync => {
                    let sync = {
                        let mut model = self.shared.model();
                        model.sync_queued = false;
                        model.settings.sync()
                    };
                    let Some(sync) = sync else {
                        continue;
                    };
                    if let Err(error) = self.store.save_sync(sync).await {
                        // Only duplicates are lost: the next write writes
                        // the position again, and a record sent again is
                        // answered `duplicate`.
                        log::warn!("How far the Hub has accounted could not be kept: {error}");
                    }
                }
                #[cfg(test)]
                Command::Settled(reply) => {
                    self.done_and_reply(reply, |_| Some(()));
                }
            }
        }
    }

    /// Writes the settings record with sharing turned `on` or off, when
    /// the sheet showed the saved settings and sharing is not so already:
    /// the record written, or `None` when nothing needed writing, and
    /// whether what was written may not be kept after a restart. The
    /// device's id the record's consent needs is kept first, so a stop
    /// between the two leaves sharing off. On `Err` nothing changed on
    /// disk.
    async fn share(
        &self,
        shown: HubRevision,
        on: bool,
    ) -> Result<(Option<StoredHub>, Durability), HubShareError> {
        let record = {
            let model = self.shared.model();
            let stored = (model.settings.stored())
                .filter(|_| model.settings.showed(shown))
                .ok_or(HubShareError::Changed)?;
            // Already so: through a write this run made, maybe one that
            // may not be kept, whose result this press shares.
            if stored.consent().is_some() == on {
                return Ok((None, model.record_written));
            }
            stored.share(on)
        };
        let kept = if on {
            self.device_for_sharing().await?
        } else {
            Durability::Durable
        };
        let written = self.store.save(record.clone()).await?;
        self.shared.model().record_written = written;
        let durability = if kept == Durability::Durable {
            written
        } else {
            kept
        };
        Ok((Some(record), durability))
    }

    /// What is kept beside the record at start-up, while sharing is on:
    /// the device's id and the Hub's account. With no id kept, one is made
    /// and kept before the settings are loaded, so nothing is sent under an
    /// id a restart could lose; a file that holds no record `save` wrote
    /// counts as none, since what it held is lost either way. When the
    /// file cannot be read, or the new id cannot be kept, no id is made up
    /// and nothing is written over: sharing stays as the record says, and
    /// nothing is sent in this run. With sharing off nothing is read: a
    /// press turning it on reads the file then.
    async fn load_device(&self, consent: bool) -> (Option<DeviceId>, Option<HubPosition>) {
        if !consent {
            return (None, None);
        }
        let kept = match self.store.load_sync().await {
            Ok(Some(sync)) => Ok((sync.device().clone(), sync.position().cloned())),
            Ok(None) => self
                .keep_new_device()
                .await
                .map(|(device, _)| (device, None)),
            Err(error) => Err(error),
        };
        match kept {
            Ok((device, position)) => (Some(device), position),
            Err(error) => {
                log::warn!("Watch History is not shared in this run: {error}");
                (None, None)
            }
        }
    }

    /// The device's id, before sharing is turned on: the one kept, or one
    /// made and kept now. The file is read again when no id is known, as
    /// when it could not be read at start-up; one that cannot be read now
    /// is not written over. Whether what was written may not be kept after
    /// a restart.
    async fn device_for_sharing(&self) -> Result<Durability, HubSettingsUnavailable> {
        if self.shared.model().settings.device().is_some() {
            return Ok(Durability::Durable);
        }
        let (device, durability) = match self.store.load_sync().await? {
            Some(sync) => (sync.device().clone(), Durability::Durable),
            None => self.keep_new_device().await?,
        };
        self.shared.model().settings.device_kept(device);
        Ok(durability)
    }

    /// The one place a device's id is made: it is written before anything
    /// holds it.
    async fn keep_new_device(&self) -> Result<(DeviceId, Durability), HubSettingsUnavailable> {
        let device = DeviceId::random();
        let durability = self
            .store
            .save_sync(HubSync::new(device.clone(), None))
            .await?;
        Ok((device, durability))
    }

    /// Ends a command with its last change to the model: its request is
    /// over, it no longer counts as running, and the model is published in
    /// the same step, so whoever sees the result finds the worker idle.
    fn done<T>(&self, finish: impl FnOnce(&mut Model) -> T) -> T {
        let mut model = self.shared.model();
        model.request = None;
        model.pending -= 1;
        let finished = finish(&mut model);
        self.shared.publish(&model);
        finished
    }

    /// Ends a command its caller waits on: the state it produced is
    /// published first, then the reply `finish` gives goes out, if any. So
    /// whoever handles a Save's or Remove's reply finds that state already
    /// published; the Guide relies on this.
    fn done_and_reply<T>(
        &self,
        reply: oneshot::Sender<T>,
        finish: impl FnOnce(&mut Model) -> Option<T>,
    ) {
        if let Some(answer) = self.done(finish) {
            let _ = reply.send(answer);
        }
    }

    /// Ends a check of the saved settings: in one step it no longer counts
    /// and whoever waits on it is taken to hear `answered`, so a driver that
    /// asks once it is done queues a check of its own instead of joining
    /// one that has answered. They hear it once the model is released.
    /// Unanswered, they wait on the next check queued, or hear nothing if
    /// none is.
    fn check_done(&self, answered: Option<Result<Instant, Failure>>) {
        #[cfg(test)]
        self.shared.dispatch.check_answered();
        let waiters = self.done(|model| {
            let waiters = match answered {
                Some(_) => std::mem::take(&mut model.check_waiters),
                None => Vec::new(),
            };
            model.check_done();
            waiters
        });
        if let Some(answered) = answered {
            for waiter in waiters {
                let _ = waiter.send(answered);
            }
        }
    }

    /// Checks the saved settings. Test, asked for at `asked`, runs unless a
    /// press came since or a Save or Remove waits; a driver's check, also
    /// only while a window of the host is active, as the request it is for
    /// would, unless the owner pressed Test while it was queued. The
    /// start-up check (`None`) runs only while nothing has been pressed and
    /// nothing has checked them: a Test or another start-up check may
    /// have, since it was queued. What it established, with the wait the
    /// Hub stated, if it was recorded.
    async fn check_saved(
        &self,
        asked: Option<Press>,
        by: Asker,
    ) -> Option<Result<Instant, Failure>> {
        let (settings, asked) = {
            let model = self.shared.model();
            let Setup::Saved { stored, check, .. } = model.settings.setup() else {
                return None;
            };
            let settings = stored.settings();
            let asked = match asked {
                Some(asked) => asked,
                None if model.presses.none_pressed() && *check == HubCheck::Unchecked => {
                    model.presses.ask()
                }
                None => return None,
            };
            (settings.clone(), asked)
        };
        // Only this worker changes the settings, so they stay the ones
        // checked until the check ends.
        let ended = self
            .request(
                settings,
                HubChecking::Saved,
                &asked,
                by,
                |model, result, answered, began| {
                    let wait = result.err().and_then(|failed| failed.wait);
                    let result = result.map_err(|failed| failed.error);
                    model
                        .record_check(result, answered, began)
                        .map(|recorded| recorded.map_err(|error| Failure { error, wait }))
                },
            )
            .await;
        match ended {
            RequestEnd::Answered(recorded) => recorded,
            RequestEnd::Pressed | RequestEnd::Stopped => None,
        }
    }

    /// Only this worker changes the settings, so they stay the ones compared
    /// until they are gone.
    async fn remove(&self, shown: HubRevision) -> Result<Durability, HubRemoveError> {
        let another = {
            let settings = &self.shared.model().settings;
            settings.saved_settings().is_some() && !settings.showed(shown)
        };
        if another {
            return Err(HubRemoveError::Changed);
        }
        Ok(self.store.remove().await?)
    }

    async fn save(&self, press: Press, shown: HubRevision, draft: &HubDraft) -> SaveEnd {
        let candidate = {
            let model = self.shared.model();
            if !model.presses.is_newest(&press) {
                return SaveEnd::Replied(Some(Err(HubSaveError::Superseded)));
            }
            let showed_saved = model.settings.showed(shown);
            let saved = model.settings.saved_settings().filter(|_| showed_saved);
            match HubSettings::from_draft(saved, draft) {
                Ok(candidate) => candidate,
                // A blank field meant settings that are no longer saved.
                Err(HubDraftError::AddressRequired | HubDraftError::TokenRequired)
                    if !showed_saved =>
                {
                    return SaveEnd::Replied(Some(Err(HubSaveError::Changed)));
                }
                Err(error) => return SaveEnd::Replied(Some(Err(error.into()))),
            }
        };
        let accepted = self
            .request(
                candidate.clone(),
                HubChecking::New,
                &press,
                Asker::Owner,
                |model, result, answered, began| {
                    let result = result.map_err(|failed| failed.error);
                    // A check of the saved settings is the saved Hub's check
                    // too, whatever the write then does.
                    if model.settings.saved_settings() == Some(&candidate) {
                        model.record_check(result, answered, began);
                    }
                    result.map(|()| answered)
                },
            )
            .await;
        let connected_at = match accepted {
            RequestEnd::Answered(Ok(answered)) => answered,
            RequestEnd::Answered(Err(error)) => return SaveEnd::Replied(Some(Err(error.into()))),
            RequestEnd::Pressed => return SaveEnd::Replied(Some(Err(HubSaveError::Superseded))),
            RequestEnd::Stopped => return SaveEnd::Replied(None),
        };
        // The consent stays only with these same settings. Only this
        // worker changes the saved record, so it is the one replaced.
        let record = match self.shared.model().settings.stored() {
            Some(saved) => saved.replaced_by(candidate),
            None => StoredHub::new(candidate),
        };
        // The write began in the step that found no press since this one.
        match self.store.save(record.clone()).await {
            Ok(durability) => SaveEnd::Written {
                record,
                connected_at,
                durability,
                press,
            },
            Err(error) => SaveEnd::Replied(Some(Err(error.into()))),
        }
    }

    /// Sends one request, published as `target`, for a command `by` asked
    /// for at `asked`. Under the model's lock in one step each: it starts
    /// only if no press came since, and for a driver only while a window of
    /// the host is active or once the owner pressed Test while it was
    /// queued, and once it ends `accept` acts on the answer only if no
    /// press ended it. A press aborts it; so does a Save or
    /// Remove queued behind a check of the saved Hub.
    async fn request<T>(
        &self,
        settings: HubSettings,
        target: HubChecking,
        asked: &Press,
        by: Asker,
        accept: impl FnOnce(&mut Model, Result<(), Failure>, Instant, CheckBegan) -> T,
    ) -> RequestEnd<T> {
        let (task, began) = {
            let mut model = self.shared.model();
            if !model.presses.is_newest(asked)
                || (target == HubChecking::Saved && model.changes > 0)
                || (by == Asker::Driver && !model.hosts_active && !model.owner_asked)
            {
                return RequestEnd::Pressed;
            }
            let client = self.client.clone();
            let task = self.requests.spawn(async move {
                let result = client.check(&settings).await;
                (result, Instant::now())
            });
            model.request = Some(Request {
                target,
                abort: task.abort_handle(),
            });
            self.shared.publish(&model);
            (task, model.settings.check_begins())
        };
        let ended = task.await;
        let mut model = self.shared.model();
        // A press took the request when it ended it. Otherwise it stays
        // published until the command is done.
        if model.request.is_none() {
            return RequestEnd::Pressed;
        }
        let accepted = match ended {
            Ok((result, answered)) => accept(&mut model, result, answered, began),
            Err(error) if error.is_cancelled() => return RequestEnd::Stopped,
            // A request that panicked failed on its own.
            Err(_) => accept(
                &mut model,
                Err(HubError::Unexpected.into()),
                Instant::now(),
                began,
            ),
        };
        // What the answer changed is published in the step that made it.
        self.shared.publish(&model);
        RequestEnd::Answered(accepted)
    }
}
