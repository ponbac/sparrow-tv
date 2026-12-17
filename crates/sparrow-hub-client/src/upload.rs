//! The uploads of this device's Watch History: the leave to send it and
//! to read the owner's, and the driver that runs one upload pass or one
//! page of a read at a time. A clear holds both back (`clear.rs`).

use std::{
    fmt::Debug,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use sparrow_installed_catalog::{WatchHistoryState, WatchRecordId};

use crate::{
    Hub, HubPermit, Model, Side, SidePermit, SideRequest, Sides,
    pace::{Pace, Passed, Ran, ReadOutcome, ReadTicket, Ticket, UploadTicket},
    transport::{Failure, RequestError, UploadBatch},
};

/// Leave to send this device's Watch History and to read the viewings the
/// owner's other devices sent: the [`HubPermit`], under the consent the
/// saved settings record holds and with the device's id kept, while a
/// window of the host is active, no Save, Remove or change of sharing
/// waits, no Save press waits for its draft and no clear of Watch History
/// is under way. Another consent gives another one. Only the history
/// driver holds one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HistoryPermit {
    pub(crate) hub: HubPermit,
    pub(crate) consent: u64,
}

/// Why an upload pass or a page stopped before it was done: `wait` is how
/// long the Hub asked the device to wait, when it said.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HistoryFailure {
    pub(crate) wait: Option<Duration>,
}

/// What an upload pass found: the Hub accounted for every record pending
/// when it last looked, or why it stopped.
pub(crate) type UploadOutcome = Result<(), HistoryFailure>;

impl SidePermit for HistoryPermit {
    fn may_run(self, model: &Model) -> bool {
        self.hub.may_run_hosted(model)
            && model.clearing == 0
            && model.sharing_changes == 0
            && model.settings.consented_permit() == Some(self)
    }

    fn may_start(self, model: &Model) -> bool {
        self.may_run(model) && model.settings.contacted()
    }

    fn slot(model: &mut Model) -> &mut Option<SideRequest<Self>> {
        &mut model.history
    }
}

/// The newest record of Watch History, which changes when it grows.
fn newest(history: &WatchHistoryState) -> Option<WatchRecordId> {
    match history {
        WatchHistoryState::Ready(history) => Some(history.records().last()?.id().clone()),
        WatchHistoryState::Loading | WatchHistoryState::Off => None,
    }
}

/// What the history driver runs for an upload ticket: a check or a pass.
pub(crate) type Running = Pin<Box<dyn Future<Output = Option<Ran>> + Send>>;

/// What ran for a ticket, once it ended.
enum TicketEnd {
    Upload(UploadTicket, Option<Ran>),
    Read(ReadTicket, Option<Passed<ReadOutcome>>),
}

impl TicketEnd {
    fn hand_to(self, pace: &mut Pace, now: Instant) {
        match self {
            Self::Upload(ticket, ran) => pace.completed(ticket, ran, now),
            Self::Read(ticket, read) => pace.paged(ticket, read, now),
        }
    }
}

impl Sides {
    /// See [`Hub::history_driver`].
    pub(crate) async fn drive(self, ready: impl Future<Output = bool> + Send) {
        let now = || tokio::time::Instant::now().into_std();
        let mut state = self.shared.state.subscribe();
        // The first round takes it in, as every later change is.
        state.mark_changed();
        let mut history = self.history.clone();
        let mut pace = Pace::default();
        let mut grown_to = newest(&history.borrow_and_update());
        let ready = std::pin::pin!(ready);
        let mut ready = Some(ready);
        let mut running: Option<Pin<Box<dyn Future<Output = TicketEnd> + Send>>> = None;
        loop {
            let due = pace.due().map(tokio::time::Instant::from_std);
            tokio::select! {
                ready_now = async { ready.as_mut().expect("guarded").as_mut().await },
                    if ready.is_some() =>
                {
                    ready = None;
                    if !ready_now {
                        return;
                    }
                    pace.catalog_ready(now());
                }
                // The one place the Hub's state is taken in, and so the
                // one place the driver learns that the Hub stopped: every
                // way it stops publishes after the worker's queue is gone.
                // The state is marked seen before the model is read, so a
                // stop published after the read wakes this again.
                changed = state.changed() => {
                    let seen = state.borrow_and_update().clone();
                    if changed.is_err() || !self.shared.model().running() {
                        return;
                    }
                    pace.follow(&seen, now());
                }
                changed = history.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let newest = newest(&history.borrow_and_update());
                    if newest.is_some() && newest != grown_to {
                        pace.grew(now());
                    }
                    grown_to = newest;
                }
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)),
                    if due.is_some() =>
                {
                    match pace.fired(now()) {
                        Some(Ticket::Upload(ticket)) => match self.ask(ticket.permit()) {
                            Some(asked) => {
                                running = Some(Box::pin(async move {
                                    TicketEnd::Upload(ticket, asked.await)
                                }));
                            }
                            None => pace.completed(ticket, None, now()),
                        },
                        Some(Ticket::Read(ticket)) => match self.read(ticket) {
                            Some(page) => {
                                running = Some(Box::pin(async move {
                                    TicketEnd::Read(ticket, page.await)
                                }));
                            }
                            None => pace.paged(ticket, None, now()),
                        },
                        None => {}
                    }
                    #[cfg(test)]
                    if running.is_some() {
                        self.shared.dispatch.asked();
                    }
                }
                ended = async { running.as_mut().expect("guarded").await },
                    if running.is_some() =>
                {
                    running = None;
                    ended.hand_to(&mut pace, now());
                    #[cfg(test)]
                    self.shared.dispatch.ended();
                }
            }
        }
    }

    /// Whether some window of the host is active. An upload pass, a read
    /// or a round of Follows running when the last one stops ends in the
    /// same locked step. A pass's request already handed to the transport
    /// may still finish; a round's ends with it.
    pub(crate) fn hosts_active(&self, active: bool) {
        let mut model = self.shared.model();
        model.hosts_active = active;
        model.end_stale_requests();
        self.shared.publish_changes(&model);
    }

    /// What the driver runs when an upload pass is due under `permit`: the pass,
    /// once a check of the saved settings has succeeded in this run, or
    /// else that check, which the worker makes as it makes any other, and
    /// whose success makes the pass due at once. So the worker is the one
    /// checker, and no run's first request carries a viewing. `None`, with
    /// nothing asked, unless `permit` may run.
    pub(crate) fn ask(&self, permit: HistoryPermit) -> Option<Running> {
        let mut model = self.shared.model();
        if !permit.may_run(&model) {
            return None;
        }
        if model.settings.contacted() {
            drop(model);
            let pass = self.upload(permit)?;
            return Some(Box::pin(async move { pass.await.map(Ran::Passed) }));
        }
        let checked = model.await_check()?;
        Some(Box::pin(async move {
            let checked = checked.await.ok()?;
            Some(Ran::Checked(checked.map_err(|failed| failed.error)))
        }))
    }

    /// One upload pass, in batches, until the Hub has accounted for every
    /// record. `None` when it was ended unanswered. It starts only once a
    /// check of the saved settings has succeeded in this run, and reports
    /// the last such check as it began and as it ended, so the driver can
    /// tell a check that succeeded while it ran.
    ///
    /// What is pending is read from the live Watch History before each
    /// batch, in a locked step that finds the pass still running: the
    /// records after the last one the Hub accounted for, in append order,
    /// or all of them when that one is no longer held. The batch is packed
    /// from that outside the lock, and dispatched only from a second
    /// locked step that finds the pass still running, with no await
    /// between that step and the request's start. A press, new settings, a
    /// change of sharing, a clear or the last host going ends the pass in
    /// the locked step that makes the change, so a batch is dispatched
    /// either wholly before it or not at all, and an answer moves the Hub's
    /// account forward only in another locked step, so nothing from before
    /// the change is written after it. A record this device refuses to
    /// share is never sent and is passed. Any answer but the Hub's account
    /// of every record sent moves nothing, and the pass stops for the
    /// caller to back off. A refused token marks the saved Hub refused.
    pub(crate) fn upload(
        &self,
        permit: HistoryPermit,
    ) -> Option<impl Future<Output = Option<Passed>> + Send + use<>> {
        let client = self.client.clone();
        let history = self.history.clone();
        self.beside(permit, move |side, settings| async move {
            let began = side.began()?;
            // Each round moves the Hub's account forward to a later record
            // or ends the pass, so it ends once it has caught up with the
            // history, which a pass outruns.
            loop {
                let read = side.step(|model| {
                    let position = model.settings.upload_position()?;
                    match &*history.borrow() {
                        WatchHistoryState::Ready(records) => Some((position, Arc::clone(records))),
                        WatchHistoryState::Loading | WatchHistoryState::Off => None,
                    }
                })?;
                // Nothing to read: no Watch History in this run.
                let Some(((through, device), records)) = read else {
                    break;
                };
                let records = records.records();
                // The position names one record: an id is in a history
                // once, since recording refuses a repeat and loading keeps
                // a repeated id at its first occurrence.
                let start = through
                    .and_then(|through| records.iter().position(|record| record.id() == &through))
                    .map_or(0, |last| last + 1);
                let Some(batch) = UploadBatch::pack(&device, &records[start..]) else {
                    break;
                };
                let (body, through) = batch.into_parts();
                let Some(body) = body else {
                    side.step(|model| {
                        model.settings.passed(through);
                        model.queue_sync_write();
                    })?;
                    continue;
                };
                #[cfg(test)]
                side.shared.dispatch.packed();
                // The dispatch. Nothing awaits between this step and the
                // request's start.
                side.step(|_| ())?;
                #[cfg(test)]
                side.shared.dispatch.dispatched();
                match client.upload(&settings, body).await {
                    Ok(()) => side.step(|model| {
                        model.settings.uploaded(through, Instant::now());
                        model.queue_sync_write();
                    })?,
                    Err(RequestError::Refused) => {
                        return side.end(began, Err(HistoryFailure { wait: None }), Model::refusal);
                    }
                    Err(RequestError::Failed(Failure { error, wait })) => {
                        let failure = Err(HistoryFailure { wait });
                        return side.end(began, failure, |model| {
                            model.settings.pass_ended(Some(error));
                        });
                    }
                }
            }
            side.end(began, Ok(()), |model| model.settings.pass_ended(None))
        })
    }
}

impl<P: SidePermit> Side<P> {
    /// The last successful check of the saved settings as an upload pass
    /// or a page begins. `None` once the request has ended. A round of
    /// Follows takes it as it hands its GET over ([`Self::request`]).
    pub(crate) fn began(&self) -> Option<Option<Instant>> {
        self.step(|model| model.settings.last_contact())
    }

    /// The last step of a request that `began` so: runs `step` and
    /// reports `outcome` with the last successful check as it began and as
    /// it ends. `None` once the request has ended.
    pub(crate) fn end<O>(
        &self,
        began: Option<Instant>,
        outcome: O,
        step: impl FnOnce(&mut Model),
    ) -> Option<Passed<O>> {
        let ended = self.finish(|model| {
            step(model);
            model.settings.last_contact()
        })?;
        Some(Passed {
            outcome,
            contact_began: began,
            contact_ended: ended,
        })
    }
}

impl Hub {
    /// The uploads and reads of a run, for the catalog's runtime to run,
    /// and the only way an upload pass or a read starts: it asks for each
    /// pass and each page when the pace says (`pace.rs`), on that runtime's
    /// monotonic clock, with one timer, one request at a time, and for a
    /// check first until one has succeeded in this run. Nothing is asked
    /// for until `ready` resolves true, which the host makes wait for the
    /// first frame and the first catalog generation, and nothing while no
    /// request may run (see [`HistoryPermit`]), as while no window of the
    /// host is active ([`Self::hosts_active`]); then no timer runs either,
    /// and what was due is asked for once it may be. It runs no request
    /// itself: each runs on the Hub's own runtime. It ends once the Hub has
    /// stopped, or when `ready` resolves false.
    pub fn history_driver(
        &self,
        ready: impl Future<Output = bool> + Send + 'static,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.sides.clone().drive(ready)
    }

    /// Whether some window of the host is active: the host says so in the
    /// step that records the change, so admission follows it before the
    /// next batch, and the history driver paces on the state it publishes.
    /// None is until the host says so.
    pub fn hosts_active(&self, active: bool) {
        self.sides.hosts_active(active);
    }
}
