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

use serde_json::value::RawValue;
use sparrow_core::{HubCounts, HubFollow};
use sparrow_installed_catalog::{AcknowledgedFollows, FollowsState, HubSettings, PreparedFollows};
use tokio::runtime::Handle;

use crate::{
    Hub, HubPermit, Model, Side, SidePermit, SideRequest, Sides,
    pace::Passed,
    transport::{
        Failure, FollowsList, HubClient, MAX_FOLLOWS_ITEM_BYTES, MAX_FOLLOWS_POST_ITEMS,
        RequestError, follows_body,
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
        self.0.may_run_hosted(model)
    }

    fn slot(model: &mut Model) -> &mut Option<SideRequest<Self>> {
        &mut model.follows
    }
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
    const fn of(counts: HubCounts, unrepresentable: usize) -> Self {
        let HubCounts {
            over,
            other,
            unresolved,
            unkept,
            unreadable,
        } = counts;
        Self {
            over,
            other,
            unresolved,
            unkept,
            unreadable,
            unrepresentable,
        }
    }

    /// Items the Hub holds that this device could not read or keep, so it
    /// may not show all the Hub holds.
    const fn unread(self) -> bool {
        self.unreadable + self.unkept + self.unresolved > 0
    }
}

/// How a round ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RoundEnd {
    /// Every step went through, and what it did not take in.
    Synced(FollowsCounts),
    /// The Hub's list is longer than this device reads.
    Over,
    /// This device could not keep Follows safely: nothing more was posted.
    Storage,
    /// A request failed, or the Hub's reply did not answer what was sent:
    /// `wait` is how long the Hub asked the device to wait, when it said.
    Failed { wait: Option<Duration> },
    /// The Hub refused the token.
    Refused,
}

/// How the pace weighs a round's end.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Weighed {
    Went,
    /// The Hub answered with a list longer than this device reads.
    Over,
    Failed {
        wait: Option<Duration>,
    },
}

impl RoundEnd {
    pub(crate) const fn weighed(self) -> Weighed {
        match self {
            Self::Synced(_) => Weighed::Went,
            Self::Over => Weighed::Over,
            Self::Failed { wait } => Weighed::Failed { wait },
            Self::Storage | Self::Refused => Weighed::Failed { wait: None },
        }
    }
}

impl From<RequestError> for RoundEnd {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Refused => Self::Refused,
            RequestError::Failed(Failure { wait, .. }) => Self::Failed { wait },
        }
    }
}

/// The sentence the Follows line in Sources adds once a Hub is saved: the
/// first that holds, in this order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowsLine {
    /// The last round could not keep what it merged safely. It may never
    /// clear by itself, so it does not say Waiting.
    Storage,
    /// The last round that went through read items it could not keep.
    Unread,
    /// The last list read was longer than this device reads, or the last
    /// round that went through left Follows out for the bound.
    Over,
    /// The last round failed at the Hub, not here. A refusal is not told
    /// here: the Hub's own status says it.
    Failed,
    /// The last round went through and nothing waits to be sent.
    Synced,
    Waiting,
}

/// How syncing Follows stands, as diagnostics name it once a Hub is saved
/// and Follows are on: the first that holds, in this order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowsWord {
    /// The Hub holds more than this device read or keeps.
    Over,
    /// The last round failed, here or at the Hub.
    Failed,
    /// The last round went through and nothing waits to be sent.
    Ok,
    Waiting,
}

/// How syncing Follows with the saved Hub stands under the permit in
/// force, in this run: a new permit starts it over, as a Save of other
/// settings or a refusal a check cleared gives.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FollowsSync {
    /// How the last round ended.
    ended: Option<Ended>,
    /// The last round that went through: when, and what it did not take
    /// in.
    went: Option<(Instant, FollowsCounts)>,
    /// The last list read was longer than this device reads. A list read
    /// whole clears it, however its round then ends.
    over_cap: bool,
}

impl FollowsSync {
    /// How long ago a round last went through.
    pub fn synced_age(&self) -> Option<Duration> {
        self.went.map(|(at, _)| at.elapsed())
    }

    /// What the last round that went through did not take in.
    pub fn counts(&self) -> FollowsCounts {
        self.went.map(|(_, counts)| counts).unwrap_or_default()
    }

    fn over(&self) -> bool {
        self.over_cap || self.counts().over > 0
    }

    /// The sentence for the Follows line, with `waiting` Follows waiting to
    /// be sent.
    pub fn line(&self, waiting: usize) -> FollowsLine {
        match self.ended {
            Some(Ended::Storage) => FollowsLine::Storage,
            _ if self.counts().unread() => FollowsLine::Unread,
            _ if self.over() => FollowsLine::Over,
            Some(Ended::Failed) => FollowsLine::Failed,
            Some(Ended::Went) if waiting == 0 => FollowsLine::Synced,
            _ => FollowsLine::Waiting,
        }
    }

    /// The word for diagnostics, with `waiting` Follows waiting to be sent:
    /// `None` while Follows are being read.
    pub fn word(&self, waiting: Option<usize>) -> FollowsWord {
        match self.ended {
            _ if self.counts().unread() || self.over() => FollowsWord::Over,
            Some(Ended::Storage | Ended::Failed) => FollowsWord::Failed,
            Some(Ended::Went) if waiting == Some(0) => FollowsWord::Ok,
            _ => FollowsWord::Waiting,
        }
    }

    /// A round went through at `at`, not taking in what `counts` count.
    fn went(&mut self, counts: FollowsCounts, at: Instant) {
        self.went = Some((at, counts));
        self.ended = Some(Ended::Went);
    }

    /// A round ended without going through, and without a refusal, which
    /// starts the status over with a new permit.
    fn ended(&mut self, ended: Ended) {
        self.over_cap |= ended == Ended::Over;
        self.ended = Some(ended);
    }
}

/// How the last round ended, as the status keeps it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ended {
    Went,
    Over,
    Storage,
    Failed,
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

/// What the driver ran for a ticket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FollowsRan {
    /// A check of the saved settings, run because none had succeeded in
    /// this run.
    Checked(Result<Instant, Failure>),
    Round(Passed<RoundEnd>),
}

type Running = Pin<Box<dyn Future<Output = Option<FollowsRan>> + Send>>;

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
    /// returned, so a press made before the `prepare` goes in this round,
    /// and one made after it waits for the next. Each write asks, under the
    /// store's lock, whether the round still holds its slot; one that began
    /// finishes. Each request is handed over in a locked step that finds
    /// the slot still held, and the round records how it ended only in
    /// another.
    fn round(
        &self,
        permit: FollowsPermit,
    ) -> Option<impl Future<Output = Option<Passed<RoundEnd>>> + Send + use<>> {
        let (client, store) = (self.sides.client.clone(), self.store.upgrade()?);
        self.sides.beside_on(
            &Handle::current(),
            permit,
            move |side, settings| async move {
                let round = Round {
                    side: &side,
                    permit: permit.0,
                    settings,
                    client,
                    store,
                };
                let (end, began) = round.run().await?;
                let at = Instant::now();
                side.end(began, end, |model| {
                    let ended = match end {
                        // A new permit follows a refusal: what this one
                        // found is not shown again.
                        RoundEnd::Refused => return model.refusal(),
                        RoundEnd::Synced(counts) => {
                            return model.follows_round.under(permit.0).went(counts, at);
                        }
                        RoundEnd::Over => Ended::Over,
                        RoundEnd::Storage => Ended::Storage,
                        RoundEnd::Failed { .. } => Ended::Failed,
                    };
                    model.follows_round.under(permit.0).ended(ended);
                })
            },
        )
    }
}

/// One round under way.
struct Round<'a> {
    side: &'a Side<FollowsPermit>,
    permit: HubPermit,
    settings: HubSettings,
    client: HubClient,
    store: Arc<dyn Store>,
}

impl Round<'_> {
    /// How the round ended, and the last successful check as its GET went
    /// out. `None` once it has ended unanswered.
    async fn run(self) -> Option<(RoundEnd, Option<Instant>)> {
        let (client, settings) = (self.client.clone(), self.settings.clone());
        let (listed, began) = self.request(async move { client.list_follows(&settings).await })?;
        let end = match listed.await? {
            Ok(FollowsList::Items(items)) => self.sync(&items).await?,
            Ok(FollowsList::Over) => RoundEnd::Over,
            Err(error) => error.into(),
        };
        Some((end, began))
    }

    /// Merges the Hub's whole list, posts what the merge says the Hub
    /// lacks and takes in each reply.
    async fn sync(&self, items: &[Box<RawValue>]) -> Option<RoundEnd> {
        // What the list says of the cap holds from now, however the round
        // ends.
        self.side.step(|model| {
            model.follows_round.under(self.permit).over_cap = false;
        })?;
        let list = items
            .iter()
            .map(|item| HubFollow::read(item.get()))
            .collect();
        let send = match self.store.prepare_follows(list, self.still()).await {
            Ok(PreparedFollows::Durable(send)) => send,
            Ok(PreparedFollows::Withdrawn) => return None,
            // Off cannot follow ready in a run; were it to, nothing could
            // be kept either.
            Ok(PreparedFollows::Uncertain(_)) | Err(_) => return Some(RoundEnd::Storage),
        };
        let counts = send.counts();
        let mut unrepresentable = 0;
        for batch in send.into_batches(MAX_FOLLOWS_POST_ITEMS, MAX_FOLLOWS_ITEM_BYTES) {
            let body = follows_body(&batch);
            let (client, settings) = (self.client.clone(), self.settings.clone());
            let (posted, _) =
                self.request(async move { client.post_follows(&settings, body).await })?;
            #[cfg(test)]
            self.side.shared.dispatch.follows_posted();
            let stored = match posted.await? {
                Ok(items) => items
                    .iter()
                    .map(|item| HubFollow::read(item.get()))
                    .collect(),
                Err(error) => return Some(error.into()),
            };
            let acknowledged = self
                .store
                .acknowledge_follows(batch, stored, self.still())
                .await;
            match acknowledged {
                // Whether this write is known to survive a crash is not
                // asked: the Hub holds what was posted, so a crash that
                // undoes the write leaves records waiting that the next
                // round finds equal on the Hub and marks held again.
                Ok(AcknowledgedFollows::Done {
                    reply: Ok(reply), ..
                }) => unrepresentable += reply.unrepresentable,
                Ok(AcknowledgedFollows::Done { reply: Err(_), .. }) => {
                    return Some(RoundEnd::Failed { wait: None });
                }
                Ok(AcknowledgedFollows::Withdrawn) => return None,
                Err(_) => return Some(RoundEnd::Storage),
            }
        }
        Some(RoundEnd::Synced(FollowsCounts::of(counts, unrepresentable)))
    }

    /// Hands `request` to the Hub's runtime in the locked step that finds
    /// the round still holding its slot ([`Side::request`]).
    fn request<T: Send + 'static>(
        &self,
        request: impl Future<Output = T> + Send + 'static,
    ) -> Option<(impl Future<Output = Option<T>>, Option<Instant>)> {
        #[cfg(test)]
        let request = {
            self.side.shared.dispatch.follows_handing();
            let shared = Arc::clone(&self.side.shared);
            async move {
                shared.dispatch.follows_starting().await;
                request.await
            }
        };
        self.side.request(request)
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

impl FollowsSides {
    /// See [`Hub::follows_driver`].
    ///
    /// Why no press is missed, and the round's own writes make no round
    /// due: each publication of Follows carries the count of the viewer's
    /// edits that made it, which a write of the Hub's answer leaves as it
    /// was, and a watch keeps a change its receiver has not yet seen. An
    /// edit made at any moment, during a round or between its write and
    /// this loop's look, is seen here at the latest once the round's end is
    /// taken in, at the same instant, so the round it makes due goes at
    /// most half a minute after that end.
    pub(crate) async fn drive(self, ready: impl Future<Output = bool> + Send) {
        let now = || tokio::time::Instant::now().into_std();
        let mut state = self.sides.shared.state.subscribe();
        // The first round takes it in, as every later change is.
        state.mark_changed();
        let Some(store) = self.store.upgrade() else {
            return;
        };
        let mut follows = store.follows();
        let mut edits = follows.borrow().edits;
        follows.mark_changed();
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
                    let published = follows.borrow_and_update();
                    pace.follows_ready(matches!(published.state, FollowsState::Ready(_)));
                    if std::mem::replace(&mut edits, published.edits) != published.edits {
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
    /// viewer's last edit, and every two hours otherwise, but not sooner
    /// for an edit after a list longer than this device reads. Nothing,
    /// and no timer, while no round may run (see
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
