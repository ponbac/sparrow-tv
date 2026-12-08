//! Follows across the owner's devices: the leave to sync them with the
//! saved Hub, the round that does, what the last rounds found, and the
//! driver that runs one round at a time when the pace says (`pace.rs`).
//!
//! A round reads the Hub's whole list, merges it into this device's
//! Follows, posts what the merge says the Hub lacks and takes in each
//! reply. The store's writes run where the store lives, the catalog's
//! runtime, as the round does; only the requests run on the Hub's own
//! runtime, and they never hold the store.

mod pace;

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use sparrow_core::{HubCounts, HubFollow};
use sparrow_installed_catalog::{
    AcknowledgedFollows, FollowsError, FollowsState, HubSettings, PreparedFollows,
};
use tokio::{runtime::Handle, task::AbortHandle};

use crate::{
    Hub, HubError, HubPermit, Model, Side, SidePermit, SideRequest, Sides,
    pace::Passed,
    transport::{
        FollowsList, HubClient, MAX_FOLLOWS_ITEM_BYTES, MAX_FOLLOWS_POST_ITEMS, RequestError,
        follows_body,
    },
    worker::{Still, Store},
};
use pace::{FollowsPace, FollowsTicket};

/// Leave to sync Follows with the saved Hub: the [`HubPermit`], while a
/// window of the host is active and no Save press waits for its draft.
/// Unlike the leave to share Watch History it needs no consent, and a
/// clear of Watch History neither ends nor holds back a round: Follows
/// are not Watch History.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FollowsPermit(pub(crate) HubPermit);

impl SidePermit for FollowsPermit {
    fn may_run(self, model: &Model) -> bool {
        self.0.may_run(model) && model.hosts_active && !model.presses.awaiting_draft()
    }

    fn may_start(self, model: &Model) -> bool {
        self.may_run(model) && model.settings.contacted()
    }

    fn slot(model: &mut Model) -> &mut Option<SideRequest<Self>> {
        &mut model.follows
    }
}

/// How a round ended, as the pace weighs it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RoundOutcome {
    /// Every step went through.
    Synced,
    /// The Hub's list is longer than this device reads.
    Over,
    /// Follows are off for this run.
    Off,
    /// A request or a write failed: `wait` is how long the Hub asked the
    /// device to wait, when it said.
    Failed { wait: Option<Duration> },
}

/// What the screen and diagnostics read of the counts of the last round
/// that went through. Counts only.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FollowsCounts {
    /// Followed on the Hub and not kept here, for the bound.
    pub over: usize,
    /// Sports, Channels and kinds this build does not know: never kept.
    pub other: usize,
    /// This device's records the Hub lists in a form this build cannot
    /// keep: left as they are and not sent.
    pub unresolved: usize,
    /// Follows the Hub lists in a form this build cannot keep, which this
    /// device does not show.
    pub unkept: usize,
    /// Items whose identity could not be told.
    pub unreadable: usize,
    /// Records the Hub answered a POST for with a row this build cannot
    /// keep.
    pub unrepresentable: usize,
}

impl FollowsCounts {
    fn of(counts: HubCounts, unrepresentable: usize) -> Self {
        Self {
            over: counts.over,
            other: counts.other,
            unresolved: counts.unresolved,
            unkept: counts.unkept,
            unreadable: counts.unreadable,
            unrepresentable,
        }
    }
}

/// How the last round ended, as the screen tells it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ended {
    Synced,
    Over,
    /// This device could not keep Follows safely: nothing was posted.
    Storage,
    /// A request failed, or the Hub's reply did not answer what was sent.
    Failed,
}

/// How syncing Follows with the saved Hub stands under the permit in
/// force, in this run: a new permit starts it over, as a Save of other
/// settings or a refusal a check cleared gives.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FollowsSync {
    synced_at: Option<Instant>,
    ended: Option<Ended>,
    /// The last list read was longer than this device reads.
    over_cap: bool,
    /// Of the last round that went through.
    counts: FollowsCounts,
}

impl FollowsSync {
    /// How long ago a round last went through.
    pub fn synced_age(&self) -> Option<Duration> {
        self.synced_at.map(|at| at.elapsed())
    }

    /// The last round went through.
    pub fn synced(&self) -> bool {
        self.ended == Some(Ended::Synced)
    }

    /// The last round could not keep Follows safely on this device, so
    /// nothing was posted. It may not clear by itself.
    pub fn storage_failed(&self) -> bool {
        self.ended == Some(Ended::Storage)
    }

    /// The last round failed, here or at the Hub.
    pub fn failed(&self) -> bool {
        matches!(self.ended, Some(Ended::Storage | Ended::Failed))
    }

    /// The last round that went through found items this build could not
    /// read or keep, so the device may not show all the Hub holds.
    pub fn unread(&self) -> bool {
        let counts = self.counts;
        counts.unreadable + counts.unkept + counts.unresolved > 0
    }

    /// The Hub holds more Follows than this device keeps: the last list was
    /// longer than it reads, or the last round that went through left some
    /// out for the bound.
    pub fn over(&self) -> bool {
        self.over_cap || self.counts.over > 0
    }

    pub const fn counts(&self) -> FollowsCounts {
        self.counts
    }
}

/// [`FollowsSync`] and the permit it describes, as the model keeps it.
#[derive(Debug, Default)]
pub(crate) struct FollowsRound {
    permit: Option<HubPermit>,
    sync: FollowsSync,
}

impl FollowsRound {
    /// What is published while the saved Hub's permit is `permit`.
    pub(crate) fn sync(&self, permit: Option<HubPermit>) -> FollowsSync {
        if permit.is_some() && permit == self.permit {
            self.sync
        } else {
            FollowsSync::default()
        }
    }

    /// The sync under `permit`, started over if it was another's.
    fn under(&mut self, permit: HubPermit) -> &mut FollowsSync {
        if self.permit != Some(permit) {
            *self = Self {
                permit: Some(permit),
                sync: FollowsSync::default(),
            };
        }
        &mut self.sync
    }
}

/// How a round ends: its pace and what it records.
struct RoundEnd {
    outcome: RoundOutcome,
    ended: Option<Ended>,
}

impl RoundEnd {
    const fn failed(wait: Option<Duration>) -> Self {
        Self {
            outcome: RoundOutcome::Failed { wait },
            ended: Some(Ended::Failed),
        }
    }

    const STORAGE: Self = Self {
        outcome: RoundOutcome::Failed { wait: None },
        ended: Some(Ended::Storage),
    };

    const OFF: Self = Self {
        outcome: RoundOutcome::Off,
        ended: None,
    };
}

/// A write of the Hub's answer that failed ends the round: Follows are
/// off, or this device could not keep them safely.
fn written<T>(write: Result<T, FollowsError>) -> Result<T, RoundEnd> {
    write.map_err(|error| match error {
        FollowsError::Off => RoundEnd::OFF,
        FollowsError::Full
        | FollowsError::CannotAdvance
        | FollowsError::Unavailable
        | FollowsError::Unreadable => RoundEnd::STORAGE,
    })
}

/// What the driver ran for a ticket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FollowsRan {
    /// A check of the saved settings, run because none had succeeded in
    /// this run.
    Checked(Result<Instant, HubError>),
    Round(Passed<RoundOutcome>),
}

type Running = Pin<Box<dyn Future<Output = Option<FollowsRan>> + Send>>;

/// Runs `request` on the Hub's own runtime and waits for it here. Dropped,
/// as when the round is ended, it ends the request too. `None` when that
/// runtime stopped first.
async fn requested<T: Send + 'static>(
    requests: &Handle,
    request: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    struct Ends(AbortHandle);
    impl Drop for Ends {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let task = requests.spawn(request);
    let _ends = Ends(task.abort_handle());
    task.await.ok()
}

/// What the Follows driver holds: the requests beside the checks, and the
/// store, which only the round's writes reach, on this side. It holds the
/// store weakly, as the Hub does, so a stopped worker leaves nothing
/// holding the catalog; a round holds it while it runs.
#[derive(Clone)]
pub(crate) struct FollowsSides {
    pub(crate) sides: Sides,
    pub(crate) store: Weak<dyn Store>,
}

impl FollowsSides {
    /// What the driver runs when a round is due under `permit`: the round,
    /// once a check of the saved settings has succeeded in this run, or
    /// else that check, which the worker makes as it makes any other.
    /// `None`, with nothing asked, unless `permit` may run.
    pub(crate) fn ask(&self, permit: FollowsPermit) -> Option<Running> {
        let mut model = self.sides.shared.model();
        if !permit.may_run(&model) {
            return None;
        }
        if model.settings.contacted() {
            drop(model);
            let round = self.round(permit)?;
            return Some(Box::pin(async move { round.await.map(FollowsRan::Round) }));
        }
        let checked = model.await_check()?;
        Some(Box::pin(async move {
            checked.await.ok().map(FollowsRan::Checked)
        }))
    }

    /// One round, on the runtime that calls it. `None` when it was ended
    /// unanswered: by a press, new settings, a refusal, the last host
    /// going, the Hub stopping, or a write its check withdrew.
    ///
    /// Every POST of a round is packed from what its one `prepare`
    /// returned, so a press made meanwhile waits for the next round. Each
    /// write asks, under the store's lock, whether the round still holds
    /// its slot; one that began finishes. The round checks its slot again
    /// before each request and before it records how it ended.
    fn round(
        &self,
        permit: FollowsPermit,
    ) -> Option<impl Future<Output = Option<Passed<RoundOutcome>>> + Send + use<>> {
        let (client, requests, store) = (
            self.sides.client.clone(),
            self.sides.requests.clone(),
            self.store.upgrade()?,
        );
        self.sides.beside_on(
            &Handle::current(),
            permit,
            move |side, settings| async move {
                let began = side.began()?;
                let round = Round {
                    side: &side,
                    settings,
                    client,
                    requests,
                    store,
                };
                let end = match round.run().await? {
                    Ok(counts) => {
                        let at = Instant::now();
                        return side.end(began, RoundOutcome::Synced, |model| {
                            let sync = model.follows_round.under(permit.0);
                            sync.synced_at = Some(at);
                            sync.ended = Some(Ended::Synced);
                            sync.over_cap = false;
                            sync.counts = counts;
                        });
                    }
                    // A new permit follows a refusal: what this one found
                    // is not shown again.
                    Err(Refused) => {
                        return side.end(
                            began,
                            RoundOutcome::Failed { wait: None },
                            Model::refusal,
                        );
                    }
                    Err(Ends(end)) => end,
                };
                side.end(began, end.outcome, |model| {
                    let sync = model.follows_round.under(permit.0);
                    if end.ended.is_some() {
                        sync.ended = end.ended;
                    }
                    if end.ended == Some(Ended::Over) {
                        sync.over_cap = true;
                    }
                })
            },
        )
    }
}

/// Why a round stopped short of going through.
enum Stopped {
    /// The Hub refused the token.
    Refused,
    Ends(RoundEnd),
}

use Stopped::{Ends, Refused};

/// One round under way.
struct Round<'a> {
    side: &'a Side<FollowsPermit>,
    settings: HubSettings,
    client: HubClient,
    requests: Handle,
    store: Arc<dyn Store>,
}

impl Round<'_> {
    /// The round's steps: the counts of a round that went through, or why
    /// it stopped. `None` once it has ended unanswered.
    async fn run(self) -> Option<Result<FollowsCounts, Stopped>> {
        self.side.step(|_| ())?;
        let (client, settings) = (self.client.clone(), self.settings.clone());
        let listed = requested(&self.requests, async move {
            client.list_follows(&settings).await
        });
        let items = match listed.await? {
            Ok(FollowsList::Items(items)) => items,
            Ok(FollowsList::Over) => {
                return Some(Err(Ends(RoundEnd {
                    outcome: RoundOutcome::Over,
                    ended: Some(Ended::Over),
                })));
            }
            Err(error) => return Some(Err(stopped(error))),
        };
        let list = items
            .iter()
            .map(|item| HubFollow::read(item.get()))
            .collect();
        let prepared = self.store.prepare_follows(list, self.still()).await;
        let send = match written(prepared) {
            Ok(PreparedFollows::Durable(send)) => send,
            Ok(PreparedFollows::Withdrawn) => return None,
            Ok(PreparedFollows::Uncertain(_)) => return Some(Err(Ends(RoundEnd::STORAGE))),
            Err(end) => return Some(Err(Ends(end))),
        };
        let counts = send.counts();
        let mut unrepresentable = 0;
        for batch in send.into_batches(MAX_FOLLOWS_POST_ITEMS, MAX_FOLLOWS_ITEM_BYTES) {
            let body = follows_body(&batch);
            self.side.step(|_| ())?;
            #[cfg(test)]
            self.side.shared.dispatch.follows_posted();
            let (client, settings) = (self.client.clone(), self.settings.clone());
            let posted = requested(&self.requests, async move {
                client.post_follows(&settings, body).await
            });
            let stored = match posted.await? {
                Ok(items) => items
                    .iter()
                    .map(|item| HubFollow::read(item.get()))
                    .collect(),
                Err(error) => return Some(Err(stopped(error))),
            };
            let acknowledged = self
                .store
                .acknowledge_follows(batch, stored, self.still())
                .await;
            match written(acknowledged) {
                Ok(AcknowledgedFollows::Done {
                    reply: Ok(reply), ..
                }) => {
                    unrepresentable += reply.unrepresentable;
                }
                Ok(AcknowledgedFollows::Done { reply: Err(_), .. }) => {
                    return Some(Err(Ends(RoundEnd::failed(None))));
                }
                Ok(AcknowledgedFollows::Withdrawn) => return None,
                Err(end) => return Some(Err(Ends(end))),
            }
        }
        Some(Ok(FollowsCounts::of(counts, unrepresentable)))
    }

    /// The check a write asks under the store's lock: whether the round
    /// still holds its slot.
    fn still(&self) -> Still {
        let (shared, id) = (Arc::clone(&self.side.shared), self.side.id);
        Box::new(move || {
            let mut model = shared.model();
            FollowsPermit::slot(&mut model)
                .as_ref()
                .is_some_and(|running| running.id == id)
        })
    }
}

fn stopped(error: RequestError) -> Stopped {
    match error {
        RequestError::Refused => Refused,
        RequestError::Failed { wait, .. } => Ends(RoundEnd::failed(wait)),
    }
}

impl FollowsSides {
    /// See [`Hub::follows_driver`].
    ///
    /// Why no press is missed, and the round's own writes make no round
    /// due: only the viewer's edits move the store's edit count, never a
    /// write of the Hub's answer, and a watch keeps a change its receiver
    /// has not yet seen. An edit made at any moment, during a round or
    /// between its write and this loop's look, is seen here at the latest
    /// once the round's end is taken in, at the same instant, so the round
    /// it makes due goes at most [`pace::FOLLOWS_PRESS_WAIT`] after that
    /// end. A round's writes publish Follows, which this only reads for
    /// whether they can be synced at all.
    pub(crate) async fn drive(self, ready: impl Future<Output = bool> + Send) {
        let now = || tokio::time::Instant::now().into_std();
        let mut state = self.sides.shared.state.subscribe();
        // The first round takes it in, as every later change is.
        state.mark_changed();
        let Some(store) = self.store.upgrade() else {
            return;
        };
        let mut follows = store.follows();
        follows.mark_changed();
        let mut edits = store.follow_edits();
        edits.mark_unchanged();
        drop(store);
        let mut pace = FollowsPace::default();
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
                // As in the history driver, the one place the driver learns
                // that the Hub stopped.
                changed = state.changed() => {
                    let seen = state.borrow_and_update().clone();
                    if changed.is_err() || !self.sides.shared.model().running() {
                        return;
                    }
                    pace.follow(&seen, now());
                }
                changed = follows.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let ready = matches!(*follows.borrow_and_update(), FollowsState::Ready(_));
                    pace.follows_ready(ready);
                }
                changed = edits.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    edits.mark_unchanged();
                    let waiting = match &*follows.borrow() {
                        FollowsState::Ready(follows) => follows.waiting(),
                        FollowsState::Loading | FollowsState::Off => 0,
                    };
                    if waiting > 0 {
                        pace.pressed(now());
                    }
                }
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)),
                    if due.is_some() =>
                {
                    if let Some(ticket) = pace.fired(now()) {
                        match self.ask(ticket.permit()) {
                            Some(asked) => {
                                running = Some(Box::pin(async move {
                                    TicketEnd(ticket, asked.await)
                                }));
                            }
                            None => pace.completed(ticket, None, now()),
                        }
                    }
                    #[cfg(test)]
                    if running.is_some() {
                        self.sides.shared.dispatch.follows_asked();
                    }
                }
                ended = async { running.as_mut().expect("guarded").await },
                    if running.is_some() =>
                {
                    running = None;
                    let TicketEnd(ticket, ran) = ended;
                    pace.completed(ticket, ran, now());
                    #[cfg(test)]
                    self.sides.shared.dispatch.follows_ended();
                }
            }
        }
    }
}

/// What ran for a ticket, once it ended.
struct TicketEnd(FollowsTicket, Option<FollowsRan>);

impl Hub {
    /// The rounds that sync Follows with the saved Hub, for the catalog's
    /// runtime to run, and the only way one starts. Nothing is asked for
    /// until `ready` resolves true, which the host makes wait for the first
    /// frame and the first catalog generation; then a round goes after the
    /// first wait, with a check first until one has succeeded in this run,
    /// at once after a later successful check, half a minute after the
    /// viewer's last edit that leaves something to send, and every two
    /// hours otherwise. Nothing, and no timer, while no round may run (see
    /// [`FollowsPermit`]) or while Follows are being read or are off. It
    /// ends once the Hub has stopped, or when `ready` resolves false.
    pub fn follows_driver(
        &self,
        ready: impl Future<Output = bool> + Send + 'static,
    ) -> impl Future<Output = ()> + Send + 'static {
        FollowsSides {
            sides: self.sides.clone(),
            store: self.store.clone(),
        }
        .drive(ready)
    }
}
