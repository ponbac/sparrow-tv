//! The connection to the owner's optional Hub.
//!
//! A Hub is a service the owner runs for themselves. Sparrow works fully
//! without one: nothing here runs on the way to the first frame, a tune, a
//! catalog refresh or shutdown, and a clear waits only for the disk, to
//! forget what was received through it. The only requests are the check on
//! Save and on Test, at most one after start-up, the enrich requests Home
//! asks for, one at a time, the rounds that sync Follows while a Hub is
//! saved (`follows.rs`), and, only while the owner has turned sharing on,
//! the uploads of this device's Watch History and the reads of the
//! viewings the owner's other devices sent, one request at a time; the
//! rounds and the history requests each with a check before a run's
//! first, which the worker makes like any other.

mod clear;
mod follows;
mod pace;
mod presses;
mod read;
mod settings;
mod transport;
mod upload;
mod worker;
mod writer;

use std::{
    fmt::{self, Debug, Formatter},
    future::Future,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, Instant},
};

use sparrow_core::{EventText, ReceivedViewing, SportsFailure, SportsOutcome};
pub use sparrow_installed_catalog::{Durability, HubDraftError};
use sparrow_installed_catalog::{
    HubAddress, HubSettings, HubSettingsUnavailable, InstalledCatalog, StoredHub, WatchHistoryState,
};
use tokio::{
    runtime::{Builder, Handle, Runtime},
    sync::{mpsc, oneshot, watch},
    task::AbortHandle,
};

pub use clear::{HistoryClear, NoHub};
pub use follows::{FollowsCounts, FollowsLine, FollowsSync, FollowsWord};
use follows::{FollowsPermit, FollowsRound};
use presses::{Awaited, Press, Presses};
use settings::{CheckBegan, Checked, Settings, Setup};
pub use transport::HubError;
use transport::{EnrichBody, Failure, HubClient, RequestError};
use upload::HistoryPermit;
use worker::{Asker, Command, Store, Worker};
use writer::ReceivedWrites;

/// How the device's connection to its Hub stands, as diagnostics name it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubStatus {
    /// The saved settings have not been read yet.
    Loading,
    /// No Hub is set up.
    Off,
    /// A Hub is set up and has not been checked in this run.
    Unchecked,
    /// A check is running: of the saved Hub, or of a Save's new settings.
    Checking(HubChecking),
    /// Remove was pressed and the settings are being deleted.
    Removing,
    Connected,
    Failed(HubError),
}

impl HubStatus {
    /// The status as diagnostics name it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Off => "off",
            Self::Unchecked => "unchecked",
            Self::Checking(_) => "checking",
            Self::Removing => "removing",
            Self::Connected => "ok",
            Self::Failed(HubError::Unreachable) => "unreachable",
            Self::Failed(HubError::Refused) => "refused",
            Self::Failed(HubError::Misconfigured) => "misconfigured",
            Self::Failed(HubError::Unexpected) => "unexpected",
        }
    }
}

/// What the last check of the saved Hub found in this run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubCheck {
    Unchecked,
    Connected,
    Failed(HubError),
}

/// The saved Hub as the sheet and diagnostics see it. Never its token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedHub {
    address: HubAddress,
    check: HubCheck,
    last_contact: Option<Instant>,
}

impl SavedHub {
    pub const fn address(&self) -> &HubAddress {
        &self.address
    }

    pub const fn check(&self) -> HubCheck {
        self.check
    }

    /// How long ago a check of this Hub last succeeded, in this run.
    pub fn contact_age(&self) -> Option<Duration> {
        self.last_contact.map(|at| at.elapsed())
    }
}

/// Whether a Hub is set up.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HubSetup {
    /// The saved settings have not been read yet.
    Loading,
    Off,
    Saved(SavedHub),
}

/// What the running check is checking.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubChecking {
    /// The saved Hub, after Test or at start-up.
    Saved,
    /// The settings a Save is about to store.
    New,
}

/// Which saved settings a state describes. It advances exactly when the
/// saved settings change: when they are first read, and when a Save or a
/// Remove replaces them with different ones.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubRevision(u64);

/// What the Hub is doing now. [`HubState::status`] is the one view of it
/// outside this crate, so every reader orders it before the settings alike.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HubActivity {
    Idle,
    Checking(HubChecking),
    /// Remove was pressed and has not finished.
    Removing,
}

/// What the Sources sheet and diagnostics show about the Hub.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HubState {
    setup: HubSetup,
    activity: HubActivity,
    revision: HubRevision,
    permit: Option<HubPermit>,
    history: Option<HistoryPermit>,
    follows: Option<FollowsPermit>,
    follows_sync: Option<FollowsSync>,
    sharing: Option<HubSharingStatus>,
    received: Option<HubReceivedViewings>,
}

impl HubState {
    pub const LOADING: Self = Self {
        setup: HubSetup::Loading,
        activity: HubActivity::Idle,
        revision: HubRevision(0),
        permit: None,
        history: None,
        follows: None,
        follows_sync: None,
        sharing: None,
        received: None,
    };

    /// No Hub, as when the settings cannot be read or the client cannot start.
    pub const OFF: Self = Self {
        setup: HubSetup::Off,
        activity: HubActivity::Idle,
        revision: HubRevision(1),
        permit: None,
        history: None,
        follows: None,
        follows_sync: None,
        sharing: None,
        received: None,
    };

    /// The saved Hub that may be asked, while it has not refused its
    /// token: see [`HubPermit`].
    pub const fn permit(&self) -> Option<HubPermit> {
        self.permit
    }

    /// Leave to send this device's Watch History, and to read the
    /// owner's, now: see [`HistoryPermit`]. Nothing else decides it.
    pub(crate) const fn history_permit(&self) -> Option<HistoryPermit> {
        self.history
    }

    /// Leave to sync Follows now: see [`FollowsPermit`].
    pub(crate) const fn follows_permit(&self) -> Option<FollowsPermit> {
        self.follows
    }

    /// How syncing Follows with the saved Hub stands, while a Hub is
    /// saved; `None` while none is, or the settings are being read.
    pub const fn follows_sync(&self) -> Option<FollowsSync> {
        self.follows_sync
    }

    /// The viewings received from the owner's other devices under the
    /// consent in force, while sharing is on; `None` while it is off.
    pub const fn received(&self) -> Option<&HubReceivedViewings> {
        self.received.as_ref()
    }

    /// How sharing this device's Watch History stands, while the saved
    /// settings record holds the owner's consent; `None` while it is off.
    /// It stays on while the Hub refuses the token, and while nothing may
    /// be sent. Its reason is never the failure [`Self::status`] shows:
    /// while a check runs, the status shows that instead, and the reason
    /// shows.
    pub fn sharing(&self) -> Option<HubSharingStatus> {
        let mut sharing = self.sharing?;
        if let HubStatus::Failed(shown) = self.status() {
            sharing.failed = sharing.failed.filter(|reason| *reason != shown);
        }
        Some(sharing)
    }

    /// When a check of the saved Hub last succeeded, in this run.
    pub(crate) fn last_contact(&self) -> Option<Instant> {
        self.saved()?.last_contact
    }

    /// The saved settings this state describes. A Save press carries the
    /// revision the sheet showed.
    pub const fn revision(&self) -> HubRevision {
        self.revision
    }

    #[cfg(test)]
    pub(crate) const fn activity(&self) -> HubActivity {
        self.activity
    }

    pub const fn setup(&self) -> &HubSetup {
        &self.setup
    }

    pub const fn saved(&self) -> Option<&SavedHub> {
        match &self.setup {
            HubSetup::Saved(saved) => Some(saved),
            HubSetup::Loading | HubSetup::Off => None,
        }
    }

    /// The activity, and when idle the settings and their last check.
    pub const fn status(&self) -> HubStatus {
        match self.activity {
            HubActivity::Removing => HubStatus::Removing,
            HubActivity::Checking(target) => HubStatus::Checking(target),
            HubActivity::Idle => match &self.setup {
                HubSetup::Loading => HubStatus::Loading,
                HubSetup::Off => HubStatus::Off,
                HubSetup::Saved(saved) => match saved.check {
                    HubCheck::Unchecked => HubStatus::Unchecked,
                    HubCheck::Connected => HubStatus::Connected,
                    HubCheck::Failed(error) => HubStatus::Failed(error),
                },
            },
        }
    }

    /// How long ago a check of the saved Hub last succeeded, in this run.
    pub fn contact_age(&self) -> Option<Duration> {
        self.saved()?.contact_age()
    }
}

/// A viewer's press of Save, recorded at the moment of the press with the
/// saved settings the sheet was showing. It is redeemed once, by
/// [`Hub::save`]. Until then no history goes out: its draft may change the
/// Hub. Dropped unredeemed, or superseded by another press, it stops
/// holding history back.
#[derive(Debug)]
pub struct HubSavePress {
    press: Press,
    shown: HubRevision,
    draft: DraftAwaited,
}

/// The draft of a Save press, awaited until it is redeemed or the press
/// drops unredeemed.
struct DraftAwaited {
    /// `None` once redeemed: the queued Save holds history back from then.
    shared: Option<Arc<Shared>>,
    awaited: Awaited,
}

impl Debug for DraftAwaited {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("DraftAwaited")
    }
}

impl DraftAwaited {
    /// The draft came: the wait ends in the caller's locked step, and
    /// dropping this changes nothing more.
    fn redeem(mut self, model: &mut Model) {
        self.shared = None;
        model.presses.draft_ended(&self.awaited);
    }
}

impl Drop for DraftAwaited {
    /// A press dropped unredeemed: its draft never comes, and history may
    /// go out again.
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() {
            let mut model = shared.model();
            model.presses.draft_ended(&self.awaited);
            shared.publish(&model);
        }
    }
}

/// Which saved Hub answers, while it may: a Hub is saved and has not
/// refused its token, and two requests under one permit read the same
/// answer to that. New settings, or a refusal a check cleared, give a new
/// permit, so a holder of an older one starts over; a Save that fails or
/// saves the same settings does not. A Save or Remove waiting is not part
/// of it: [`Hub::enrich`] turns a request away then, and the permit stands.
/// Requests and their answers are bound to the permit they were asked
/// under.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubPermit {
    revision: HubRevision,
    cleared: u64,
}

/// How sharing stands while it is on: when an upload and a read last
/// succeeded in this run, why sending and receiving are paused or failed,
/// and whether the Hub has accounted for any of this device's records
/// under the consent in force.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubSharingStatus {
    sent_at: Option<Instant>,
    read_at: Option<Instant>,
    failed: Option<HubError>,
    accounted: bool,
    device_unknown: bool,
}

impl HubSharingStatus {
    /// How long ago an upload last succeeded, in this run.
    pub fn sent_age(&self) -> Option<Duration> {
        self.sent_at.map(|at| at.elapsed())
    }

    /// How long ago a page of the owner's Watch History was last read,
    /// in this run.
    pub fn read_age(&self) -> Option<Duration> {
        self.read_at.map(|at| at.elapsed())
    }

    /// Why sharing is paused, or why the last upload pass or the last read
    /// failed: a refused token until a check succeeds, a pass's failure
    /// until a pass ends without failing, and a read's until a page is
    /// kept. Never a failure the Hub's status shows already.
    pub const fn failed(&self) -> Option<HubError> {
        self.failed
    }

    /// Nothing is sent or read in this run: this device's Hub details could
    /// not be read or kept. Its id, so no id is made up, which a press
    /// turning sharing on, or a restart, tries again; or what it received
    /// through the Hub, which may hold where reading stands, so nothing is
    /// read from the start or written over it until a restart, or a change
    /// of consent.
    pub const fn device_unknown(&self) -> bool {
        self.device_unknown
    }

    /// Whether the Hub has accounted for any record under the consent in
    /// force, in this run or an earlier one.
    pub const fn accounted(&self) -> bool {
        self.accounted
    }
}

/// The viewings received from the owner's other devices, kept in the
/// order the Hub gave them, as Home ranks from them. Two of them compare
/// equal only when they are the same keeping, so a page that kept nothing
/// publishes nothing. `Debug` shows nothing of them.
#[derive(Clone)]
pub struct HubReceivedViewings {
    forgotten: u64,
    viewings: Arc<Vec<ReceivedViewing>>,
}

impl HubReceivedViewings {
    pub fn viewings(&self) -> &[ReceivedViewing] {
        &self.viewings
    }

    /// Whether viewings were taken away since `earlier`, by a clear or a
    /// consent that changed, rather than only added by a read.
    pub const fn forgets_since(&self, earlier: &Self) -> bool {
        self.forgotten != earlier.forgotten
    }
}

impl PartialEq for HubReceivedViewings {
    fn eq(&self, other: &Self) -> bool {
        self.forgotten == other.forgotten && Arc::ptr_eq(&self.viewings, &other.viewings)
    }
}

impl Eq for HubReceivedViewings {}

impl Debug for HubReceivedViewings {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("HubReceivedViewings(..)")
    }
}

/// What an enrich request found: an answer for each Event the Hub settled
/// or rejected, filed under that Event's text, or why it found none.
#[derive(Debug)]
pub struct Enriched {
    permit: HubPermit,
    outcome: SportsOutcome,
}

impl Enriched {
    /// The answers, when `followed` is the permit the request was asked
    /// under. `None` for an answer to a Hub its receiver no longer follows.
    pub fn outcome_for(self, followed: HubPermit) -> Option<SportsOutcome> {
        (self.permit == followed).then_some(self.outcome)
    }
}

/// Why sharing was not turned on or off.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubShareError {
    /// The saved settings are no longer the ones the sheet showed.
    #[error("the saved Hub settings changed after sharing was pressed")]
    Changed,
    /// Nothing was written: sharing stands as it was.
    #[error(transparent)]
    Storage(#[from] HubSettingsUnavailable),
}

/// Why a Save did not store the new settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubSaveError {
    #[error(transparent)]
    Draft(#[from] HubDraftError),
    #[error(transparent)]
    Check(#[from] HubError),
    /// Save or Remove was pressed again before this Save finished. That
    /// press may itself have failed or never sent a draft. If this Save's
    /// settings were already being written, they were stored first.
    #[error("save or remove was pressed again before this save finished")]
    Superseded,
    /// A field left blank meant the saved settings the sheet showed, and
    /// those are no longer the saved ones. Refused before any request.
    #[error("the saved Hub settings changed after save was pressed")]
    Changed,
    #[error(transparent)]
    Storage(#[from] HubSettingsUnavailable),
}

/// The one owner of the Hub settings, of what is kept about sharing with
/// the Hub and what was received through it, and of every request made
/// with them.
///
/// One worker holds the settings, runs every check and writes the
/// settings record and the position, one command at a time, in the order
/// the commands were queued; reading the settings is its first. The
/// writer (`writer.rs`) writes what was received. A press is recorded at once, on the
/// caller's thread: a Save or a Remove press is the newest press from that
/// moment and ends the running request, and a Remove press publishes
/// "removing" before its command runs. A request starts, and its answer is
/// acted on, only in the same locked step that finds no press since it was
/// asked for. A write that has begun finishes; the newest press then wins
/// by running after it.
///
/// Turning sharing on or off is a command too, in press order with the
/// others: the press closes history's admission at once, the worker writes
/// the settings record with the consent, and only a write that succeeded
/// changes the model, so what is published about sharing is what the
/// record on disk holds. An upload's progress changes the model at once
/// and queues a write of the position beside the record, which the worker
/// makes from what the model holds when its turn comes; a position names
/// the consent it was made under, so it can never turn sharing on.
///
/// What was received through the Hub has a writer of its own (`writer.rs`),
/// which makes no request and waits on none: a clear waits for it, and the
/// worker may be inside a check.
///
/// The worker holds the catalog, so it runs on the catalog's runtime and
/// ends with it at the latest, like every other task holding the catalog.
/// Only the requests run on the Hub's own runtime, holding the client and
/// the settings and never the catalog: a host lookup blocks a thread that
/// no timeout interrupts, so it takes none of the catalog's threads, and
/// that runtime is left behind at once when the Hub drops.
pub struct Hub {
    runtime: Option<Runtime>,
    sides: Sides,
    /// For the Follows driver, which runs where the store lives. Weak, so
    /// a stopped worker leaves nothing holding the catalog.
    store: Weak<dyn Store>,
}

/// What a request beside the worker's commands needs: the model, the Hub's
/// own runtime, the client, and the live Watch History, which an upload
/// reads, never the catalog. The history driver holds a copy; no request is
/// admitted once the Hub has dropped, so none is spawned on its runtime
/// after it stopped.
#[derive(Clone)]
struct Sides {
    shared: Arc<Shared>,
    requests: Handle,
    client: HubClient,
    history: watch::Receiver<WatchHistoryState>,
}

struct Shared {
    model: Mutex<Model>,
    state: watch::Sender<HubState>,
    /// Where a test stands between a pass packing a batch and dispatching
    /// it, which nothing else can reach: no await lies between them.
    #[cfg(test)]
    dispatch: tests::DispatchProbe,
}

/// Held only between awaits.
struct Model {
    /// The worker's queue, until the worker ends or the Hub drops: the
    /// worker's `Drop` and `Hub::drop` each take it, so from then on
    /// nothing is queued or counted.
    commands: Option<mpsc::UnboundedSender<Command>>,
    settings: Settings,
    presses: Presses,
    /// The running check, which a press ends.
    request: Option<Request>,
    /// The running enrich request. It runs beside the worker's commands,
    /// never behind them, and ends once its permit may not run.
    enrichment: Option<SideRequest<HubPermit>>,
    /// The running upload pass or read, likewise, in a slot of its own,
    /// so one history request runs at a time: neither it nor an enrich
    /// request waits for or ends the other.
    history: Option<SideRequest<HistoryPermit>>,
    /// The running round of Follows, likewise.
    follows: Option<SideRequest<FollowsPermit>>,
    /// What the last rounds found, under the permit they ran under.
    follows_round: FollowsRound,
    next_side: u64,
    /// Remove commands queued or running.
    removals: usize,
    /// Save and Remove commands queued or running. A check of the saved
    /// Hub never runs in front of one, and no request beside them runs
    /// while one waits.
    changes: usize,
    /// Commands turning sharing on or off, queued or running. No upload
    /// pass or read runs while one waits.
    sharing_changes: usize,
    /// Checks of the saved Hub queued or running: Test, the start-up check
    /// and the drivers'.
    checks: usize,
    /// The history and Follows drivers, waiting for the next of those
    /// checks to answer. Each check that answers tells them; they hear
    /// nothing, as when their check does not run, once none is left.
    check_waiters: Vec<oneshot::Sender<Result<Instant, Failure>>>,
    /// The owner pressed Test while only checks were queued or running, so
    /// a driver's check among them is the owner's too: it runs with no
    /// window of the host active. Cleared once no check is left.
    owner_asked: bool,
    /// How the last write of the saved settings record in this run ended:
    /// a press asking for what that write already made shares its result,
    /// so a second press of Off cannot hide that the first may not be
    /// kept. Durable until a write says otherwise.
    record_written: Durability,
    /// Some window of the host is active. No upload pass or read runs
    /// while none is: an Android process kept warm for a background
    /// refresh sends and reads nothing.
    hosts_active: bool,
    /// Commands queued or running, but for the writes of the position.
    pending: usize,
    /// A write of the position is queued and has not read the model yet:
    /// another change is written by it.
    sync_queued: bool,
    /// Clears of Watch History under way. No upload pass or read runs
    /// while one is: one running ends when a clear begins, and none starts
    /// until the clear has ended, so a record a clear removes is never read
    /// for a batch after the clear began, and a page read before it is
    /// never kept.
    clearing: usize,
    /// The writes of what was received through the Hub.
    received_writes: ReceivedWrites,
}

struct Request {
    target: HubChecking,
    abort: AbortHandle,
}

/// A request beside the worker's commands, and the permit it runs under.
struct SideRequest<P> {
    id: u64,
    permit: P,
    abort: AbortHandle,
    /// The request it last handed to another runtime, which ends with it
    /// (see [`Side::request`]).
    handed: Option<AbortHandle>,
}

impl<P> SideRequest<P> {
    /// Ends the request, and what it handed to another runtime.
    fn end(self) {
        self.abort.abort();
        if let Some(handed) = self.handed {
            handed.abort();
        }
    }
}

/// The permit a request beside the checks runs under, and whether it may
/// run now.
trait SidePermit: Copy + Eq + Send + 'static {
    /// The one test of whether a request under this permit may run: the
    /// worker takes commands, no Save or Remove waits and the permit is
    /// the saved Hub's; for an upload, a read or a round of Follows, also
    /// that a window of the host is active and no Save press waits for its
    /// draft; for an upload or a read, also that it is under the consent
    /// in force, no change of sharing waits and no clear of Watch History
    /// is under way. A request is admitted only when it holds, and ends
    /// wherever it stops holding.
    fn may_run(self, model: &Model) -> bool;

    /// Whether a request under this permit may start now: it may run, and
    /// for an upload or a read, a check of the saved settings succeeded in
    /// this run, so no run's first request carries a viewing. A round of
    /// Follows is only asked for once one has.
    fn may_start(self, model: &Model) -> bool {
        self.may_run(model)
    }

    /// Where the model keeps the running request of this kind.
    fn slot(model: &mut Model) -> &mut Option<SideRequest<Self>>;
}

impl SidePermit for HubPermit {
    fn may_run(self, model: &Model) -> bool {
        model.running() && model.changes == 0 && model.settings.permit() == Some(self)
    }

    fn slot(model: &mut Model) -> &mut Option<SideRequest<Self>> {
        &mut model.enrichment
    }
}

impl HubPermit {
    /// What a request about the owner's own records, Watch History or
    /// Follows, asks of the saved Hub's permit before its own conditions:
    /// that it may run, that a window of the host is active, so an Android
    /// process kept warm for a background refresh sends and reads nothing,
    /// and that no Save press waits for its draft.
    fn may_run_hosted(self, model: &Model) -> bool {
        self.may_run(model) && model.hosts_active && !model.presses.awaiting_draft()
    }
}

/// A running request beside the checks, as its task holds it. It frees its
/// slot however the task ends, a panic included, unless a newer request
/// took it.
struct Side<P: SidePermit> {
    shared: Arc<Shared>,
    id: u64,
    /// The Hub's runtime, which only [`Self::request`] hands work to.
    requests: Handle,
    kind: std::marker::PhantomData<P>,
}

impl<P: SidePermit> Side<P> {
    /// Runs `step` in one locked step, only while the request still holds
    /// its slot: no press, no change of settings or sharing, no clear and
    /// no host going ended it. What the step changed is published in the same step.
    /// `None`, with nothing run, once the request has ended.
    ///
    /// Holding the slot means the permit may still run: every change that
    /// could stop it ends the request in the same locked step (see
    /// `Model::end_stale_requests`), and `Shared::publish` asserts it.
    fn step<R>(&self, step: impl FnOnce(&mut Model) -> R) -> Option<R> {
        let mut model = self.shared.model();
        P::slot(&mut model)
            .as_ref()
            .is_some_and(|running| running.id == self.id)
            .then(|| {
                let stepped = step(&mut model);
                self.shared.publish_changes(&model);
                stepped
            })
    }

    /// Hands `request` to the Hub's runtime in one locked step, only while
    /// the request still holds its slot, and records it there before the lock
    /// is let go: whatever ends the slot from then on ends it too, before
    /// or while it runs, so nothing is handed over for settings that were
    /// replaced or removed, or for a host that went. Returns, with what it
    /// handed over, the last successful check of the saved settings at
    /// that moment. The answer is awaited outside the lock: `None` when the
    /// request was ended unanswered. `None`, with nothing handed over, once
    /// the request has ended.
    fn request<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        request: F,
    ) -> Option<(
        impl Future<Output = Option<T>> + use<P, T, F>,
        Option<Instant>,
    )> {
        let (task, contact) = self.step(|model| {
            let task = self.requests.spawn(request);
            if let Some(running) = P::slot(model) {
                running.handed = Some(task.abort_handle());
            }
            (task, model.settings.last_contact())
        })?;
        Some((async move { task.await.ok() }, contact))
    }

    /// The last step: frees the slot, then runs `step`.
    fn finish<R>(&self, step: impl FnOnce(&mut Model) -> R) -> Option<R> {
        self.step(|model| {
            *P::slot(model) = None;
            step(model)
        })
    }

    /// The Hub refused the token this request carried, which, the request
    /// still holding its slot, is the saved one: it is marked refused, as
    /// a check would mark it.
    fn refused(&self) -> Option<()> {
        self.finish(Model::refusal)
    }
}

impl<P: SidePermit> Drop for Side<P> {
    /// What the request handed over ends with it, however it ended.
    fn drop(&mut self) {
        let mut model = self.shared.model();
        let slot = P::slot(&mut model);
        if slot.as_ref().is_some_and(|running| running.id == self.id)
            && let Some(running) = slot.take()
        {
            running.end();
        }
    }
}

impl Model {
    /// Hands `command` to the worker and counts it. False, and nothing
    /// counted, when the worker has ended, as when the catalog's runtime
    /// stopped.
    fn queue(&mut self, command: Command) -> bool {
        let sent = self
            .commands
            .as_ref()
            .is_some_and(|commands| commands.send(command).is_ok());
        if sent {
            self.pending += 1;
        }
        sent
    }

    /// Queues a check of the saved Hub, which the worker runs unless a
    /// press comes first, and counts it.
    fn queue_check(&mut self, command: Command) -> bool {
        let queued = self.queue(command);
        self.checks += usize::from(queued);
        queued
    }

    /// What a driver waits on when its request is due and no check of the
    /// saved settings has succeeded in this run: the next check's answer.
    /// It joins a check queued or running, or queues one, never a second.
    /// `None` when the worker has ended.
    fn await_check(&mut self) -> Option<oneshot::Receiver<Result<Instant, Failure>>> {
        if self.checks == 0
            && !self.queue_check(Command::Check {
                asked: self.presses.ask(),
                by: Asker::Driver,
            })
        {
            return None;
        }
        let (waiter, answer) = oneshot::channel();
        self.check_waiters.push(waiter);
        Some(answer)
    }

    /// A check queued or running is done; once none is left, whoever still
    /// waits on one hears nothing.
    fn check_done(&mut self) {
        self.checks -= 1;
        if self.checks == 0 {
            self.check_waiters.clear();
            self.owner_asked = false;
        }
    }

    /// Queues a write of what is kept about sharing, unless one queued
    /// has yet to read the model. It is not counted: a Test is not turned
    /// away while one runs.
    fn queue_sync_write(&mut self) {
        if !self.sync_queued {
            self.sync_queued = self
                .commands
                .as_ref()
                .is_some_and(|commands| commands.send(Command::WriteSync).is_ok());
        }
    }

    /// Whether the worker still takes commands.
    fn running(&self) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|commands| !commands.is_closed())
    }

    /// A Save or Remove press: the newest from now on. The running request
    /// and the requests beside it end.
    fn press(&mut self) -> Press {
        let press = self.presses.press();
        self.end_request(|_| true);
        self.end_side_requests();
        press
    }

    fn end_side_requests(&mut self) {
        if let Some(running) = self.enrichment.take() {
            running.end();
        }
        if let Some(running) = self.history.take() {
            running.end();
        }
        if let Some(running) = self.follows.take() {
            running.end();
        }
    }

    /// Ends each request beside the checks whose permit may no longer run.
    /// Run wherever a fact [`SidePermit::may_run`] reads changes, it is
    /// what lets a request that still holds its slot act as the saved
    /// Hub's.
    fn end_stale_requests(&mut self) {
        fn end_stale<P: SidePermit>(model: &mut Model) {
            let permit = P::slot(model).as_ref().map(|running| running.permit);
            if permit.is_some_and(|permit| !permit.may_run(model))
                && let Some(running) = P::slot(model).take()
            {
                running.end();
            }
        }
        end_stale::<HubPermit>(self);
        end_stale::<HistoryPermit>(self);
        end_stale::<FollowsPermit>(self);
    }

    /// The one way the saved record is replaced. A request asked under
    /// another permit ends in the same step, and what was received under a
    /// consent that went goes from disk too.
    fn replace(&mut self, stored: Option<StoredHub>, check: Checked) {
        let consent_changed = self.settings.replace(stored, check);
        self.received_record_replaced(consent_changed);
        self.end_stale_requests();
    }

    /// The one way a check is recorded. A request asked under a permit the
    /// check withdrew ends in the same step. What it established, as
    /// [`Settings::record_check`] says.
    fn record_check(
        &mut self,
        result: Result<(), HubError>,
        answered: Instant,
        began: CheckBegan,
    ) -> Option<Result<Instant, HubError>> {
        let recorded = self.settings.record_check(result, answered, began);
        self.end_stale_requests();
        recorded
    }

    /// The Hub refused the saved token to a request beside the checks.
    fn refusal(&mut self) {
        self.settings.refusal();
        self.end_stale_requests();
    }

    /// Ends the running request if `ends` says so of its target.
    fn end_request(&mut self, ends: impl FnOnce(HubChecking) -> bool) {
        if self
            .request
            .as_ref()
            .is_some_and(|request| ends(request.target))
            && let Some(request) = self.request.take()
        {
            request.abort.abort();
        }
    }

    fn activity(&self) -> HubActivity {
        if self.removals > 0 {
            HubActivity::Removing
        } else if let Some(request) = &self.request {
            HubActivity::Checking(request.target)
        } else {
            HubActivity::Idle
        }
    }

    /// Leave to upload and read now, as [`SidePermit::may_run`] decides it.
    fn history_permit(&self) -> Option<HistoryPermit> {
        (self.settings.consented_permit()).filter(|permit| permit.may_run(self))
    }
}

impl Sides {
    /// Starts a request beside the worker's commands on the Hub's own
    /// runtime, when `permit` may start and no request of its kind runs.
    /// It takes the saved settings in the locked step that admits it, and
    /// holds its slot until it ends. The future resolves to `None` when the
    /// request was ended unanswered: by a press, new settings, a refusal,
    /// a change of sharing, a clear, the last host going, or the Hub
    /// stopping.
    fn beside<P: SidePermit, T: Send + 'static, F, R>(
        &self,
        permit: P,
        run: R,
    ) -> Option<impl Future<Output = Option<T>> + Send + use<P, T, F, R>>
    where
        R: FnOnce(Side<P>, HubSettings) -> F,
        F: Future<Output = Option<T>> + Send + 'static,
    {
        self.beside_on(&self.requests, permit, run)
    }

    /// Starts a request beside the worker's commands as [`Self::beside`]
    /// does, on `runtime`.
    fn beside_on<P: SidePermit, T: Send + 'static, F, R>(
        &self,
        runtime: &Handle,
        permit: P,
        run: R,
    ) -> Option<impl Future<Output = Option<T>> + Send + use<P, T, F, R>>
    where
        R: FnOnce(Side<P>, HubSettings) -> F,
        F: Future<Output = Option<T>> + Send + 'static,
    {
        let mut model = self.shared.model();
        if P::slot(&mut model).is_some() || !permit.may_start(&model) {
            return None;
        }
        let settings = model.settings.saved_settings()?.clone();
        let id = model.next_side;
        model.next_side += 1;
        let side = Side {
            shared: Arc::clone(&self.shared),
            id,
            requests: self.requests.clone(),
            kind: std::marker::PhantomData,
        };
        let task = runtime.spawn(run(side, settings));
        *P::slot(&mut model) = Some(SideRequest {
            id,
            permit,
            abort: task.abort_handle(),
            handed: None,
        });
        Some(async move { task.await.ok().flatten() })
    }
}

impl Hub {
    /// Starts the Hub's runtime for its requests and, on `catalog_runtime`,
    /// the worker that reads the saved settings into `state`. Makes no
    /// request. [`NoHub`] when it could not start.
    pub fn start(
        catalog: Arc<InstalledCatalog>,
        state: watch::Sender<HubState>,
        catalog_runtime: &Handle,
    ) -> Result<Self, NoHub> {
        HubClient::new()
            .and_then(|client| Self::with(Arc::clone(&catalog), state, catalog_runtime, client))
            .ok_or_else(|| NoHub::new(catalog))
    }

    fn with(
        store: impl Store,
        state: watch::Sender<HubState>,
        worker_runtime: &Handle,
        client: HubClient,
    ) -> Option<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(2)
            .enable_all()
            .thread_name("sparrow-hub")
            .build()
            .ok()?;
        let (commands, queue) = mpsc::unbounded_channel();
        let (wake, woken) = watch::channel(());
        let shared = Arc::new(Shared {
            model: Mutex::new(Model {
                commands: Some(commands),
                settings: Settings::LOADING,
                presses: Presses::default(),
                request: None,
                enrichment: None,
                history: None,
                follows: None,
                follows_round: FollowsRound::default(),
                next_side: 0,
                removals: 0,
                changes: 0,
                sharing_changes: 0,
                checks: 0,
                check_waiters: Vec::new(),
                owner_asked: false,
                record_written: Durability::Durable,
                hosts_active: false,
                pending: 0,
                sync_queued: false,
                clearing: 0,
                received_writes: ReceivedWrites::new(wake),
            }),
            state,
            #[cfg(test)]
            dispatch: tests::DispatchProbe::default(),
        });
        let history = store.history();
        let store: Arc<dyn Store> = Arc::new(store);
        let worker = Worker {
            shared: Arc::clone(&shared),
            store: Arc::clone(&store),
            client: client.clone(),
            requests: runtime.handle().clone(),
        };
        worker_runtime.spawn(worker.run(queue));
        let part = writer::WriterPart::new(Arc::clone(&shared));
        worker_runtime.spawn(writer::run(part, Arc::clone(&store), woken));
        shared.model().queue(Command::Load);
        Some(Self {
            sides: Sides {
                shared,
                requests: runtime.handle().clone(),
                client,
                history,
            },
            runtime: Some(runtime),
            store: Arc::downgrade(&store),
        })
    }

    /// Asks the saved Hub which Sport each of `events` is, packing as many
    /// of the first ones as one request holds: how many, and the answer.
    /// `None`, with nothing sent, unless `permit` may run (see
    /// [`HubState::permit`]; no Save or Remove waits) and no enrich request
    /// is running: the caller backs off and asks again.
    ///
    /// A Save or Remove press ends it, as does a Save entering the queue or
    /// anything that withdraws its permit; the future then resolves to
    /// `None`, as it does when the Hub stops. A refused token marks the
    /// saved Hub refused, as a check would.
    pub fn enrich(
        &self,
        permit: HubPermit,
        events: &[EventText],
    ) -> Option<(usize, impl Future<Output = Option<Enriched>> + Send + use<>)> {
        let body = EnrichBody::pack(events)?;
        let sent = body.events();
        let asked = events[..sent].to_vec();
        let client = self.sides.client.clone();
        let request = self
            .sides
            .beside(permit, move |side, settings| async move {
                let outcome = match client.enrich(&settings, body).await {
                    Ok(answers) => Ok(answers
                        .into_iter()
                        .map(|(index, answer)| (asked[index].clone(), answer))
                        .collect()),
                    Err(RequestError::Refused) => {
                        side.refused()?;
                        let outcome = Err(SportsFailure::UNSTATED);
                        return Some(Enriched { permit, outcome });
                    }
                    Err(RequestError::Failed(Failure { wait, .. })) => Err(SportsFailure { wait }),
                };
                side.finish(|_| ())?;
                Some(Enriched { permit, outcome })
            })?;
        Some((sent, request))
    }

    /// Turns sharing this device's Watch History with the saved Hub on or
    /// off, from a sheet showing the settings of `shown`: on, earlier
    /// viewings are sent too, and the other devices' are read; off,
    /// nothing more is sent or read, and what was counted and what was
    /// received are forgotten, so turning it on again sends and reads
    /// everything again. At once a pass or read running ends and none
    /// starts; the change is made in turn with
    /// the other commands, by writing the settings record, and is published
    /// only once written. So the state never shows sharing the record does
    /// not hold. Asking for what already holds, or is being written, does
    /// nothing and succeeds. The reply says whether what was written may
    /// not be kept after a restart.
    ///
    /// `None`, with nothing queued, while a Save or Remove waits or a Save
    /// press waits for its draft, from any sheet: the press is ignored, as
    /// Test is. This is the one place that decides it. The future resolves
    /// to `None` when the Hub stopped first.
    pub fn share_history(
        &self,
        shown: HubRevision,
        on: bool,
    ) -> Option<impl Future<Output = Option<Result<Durability, HubShareError>>> + Send + 'static>
    {
        let (reply, answer) = oneshot::channel();
        let mut model = self.sides.shared.model();
        if model.changes > 0 || model.presses.awaiting_draft() {
            return None;
        }
        if model.queue(Command::Share { shown, on, reply }) {
            model.sharing_changes += 1;
            model.end_stale_requests();
            self.sides.shared.publish(&model);
        }
        drop(model);
        Some(async move { answer.await.ok() })
    }

    /// Checks the saved settings, when nothing else is queued or running.
    /// A check a driver queued, the only one, becomes this press's: it
    /// runs as a Test would. The status tells how it went.
    pub fn test(&self) {
        let mut model = self.sides.shared.model();
        if model.settings.saved_settings().is_none() {
            return;
        }
        if model.pending == 0 {
            let asked = model.presses.ask();
            model.queue_check(Command::Check {
                asked,
                by: Asker::Owner,
            });
        } else if model.pending == model.checks {
            model.owner_asked = true;
        }
    }

    /// The automatic check of a run. It waits for the settings to be read
    /// and checks them only if, when its turn comes, still nothing has been
    /// pressed and nothing has checked them. Once the settings are read it
    /// waits behind nothing: a command running or queued then is a Test,
    /// which checks them, or a change.
    pub fn check_at_start_up(&self) {
        let mut model = self.sides.shared.model();
        let due = match model.settings.setup() {
            Setup::Loading => true,
            Setup::Saved {
                check: HubCheck::Unchecked,
                ..
            } => model.pending == 0,
            Setup::Off | Setup::Saved { .. } => false,
        };
        if model.presses.none_pressed() && due {
            model.queue_check(Command::StartUpCheck);
        }
    }

    /// Records a press of Save on a sheet showing the settings of `shown`.
    /// It is the newest press from now on, and the running request ends.
    /// Hand the result to [`Self::save`] with the draft; until then, or
    /// until it drops or another press supersedes it, no history goes out.
    /// `None`, with nothing changed, when the worker has ended: no Save can
    /// run.
    pub fn begin_save(&self, shown: HubRevision) -> Option<HubSavePress> {
        let mut model = self.sides.shared.model();
        if !model.running() {
            return None;
        }
        let (press, awaited) = model.presses.press_for_draft();
        model.end_request(|_| true);
        model.end_side_requests();
        self.sides.shared.publish(&model);
        Some(HubSavePress {
            press,
            shown,
            draft: DraftAwaited {
                shared: Some(Arc::clone(&self.sides.shared)),
                awaited,
            },
        })
    }

    /// Checks the settings the two fields describe and stores them if the
    /// Hub accepts them and `press` is still the newest. A blank field means
    /// the saved settings the sheet showed at the press; see
    /// [`HubSettings::from_draft`]. Queuing it ends a running check of the
    /// saved Hub. A Save whose press is no longer the newest is
    /// [`HubSaveError::Superseded`] at once and changes nothing, so it ends
    /// no check a newer press allowed. `None`: the Hub stopped first.
    pub fn save(
        &self,
        press: HubSavePress,
        address: String,
        token: String,
    ) -> impl Future<Output = Option<Result<Durability, HubSaveError>>> + Send + 'static {
        let HubSavePress {
            press,
            shown,
            draft,
        } = press;
        let (reply, answer) = oneshot::channel();
        let mut model = self.sides.shared.model();
        let mut unredeemed = None;
        if !model.presses.is_newest(&press) {
            let _ = reply.send(Err(HubSaveError::Superseded));
            unredeemed = Some(draft);
        } else if !model.running() {
            unredeemed = Some(draft);
        } else {
            // Redeemed: from here the queued Save holds history back, and
            // the state is published once, with it counted.
            draft.redeem(&mut model);
            if model.queue(Command::Save {
                press,
                shown,
                address,
                token,
                reply,
            }) {
                model.changes += 1;
                model.end_request(|target| target == HubChecking::Saved);
                // A request admitted between the press and the draft
                // ends here: it would otherwise talk to the old Hub
                // until the write, and its answer could land on the new
                // settings.
                model.end_stale_requests();
            }
            self.sides.shared.publish(&model);
        }
        // An unredeemed press drops once the lock is released, and stops
        // holding history back.
        drop(model);
        drop(unredeemed);
        async move { answer.await.ok() }
    }

    /// Forgets the Hub. From the press, no request goes out with the
    /// settings and no draft resolves against them; the removal itself runs
    /// in turn and always runs. `None`: the Hub stopped first.
    pub fn remove(
        &self,
    ) -> impl Future<Output = Option<Result<Durability, HubSettingsUnavailable>>> + Send + 'static
    {
        let (reply, answer) = oneshot::channel();
        let mut model = self.sides.shared.model();
        if model.queue(Command::Remove { reply }) {
            model.press();
            model.removals += 1;
            model.changes += 1;
            self.sides.shared.publish(&model);
        }
        drop(model);
        async move { answer.await.ok() }
    }
}

#[cfg(test)]
impl Hub {
    /// Resolves once every command queued before it has run.
    /// And once every write of what was received that those asked for
    /// is made.
    fn settled(&self) -> impl Future<Output = ()> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        self.sides.shared.model().queue(Command::Settled(reply));
        let shared = Arc::clone(&self.sides.shared);
        async move {
            answer.await.unwrap();
            let written = shared.model().writes_made();
            let _ = written.await;
        }
    }
}

impl Drop for Hub {
    /// Takes the worker's queue, so the worker runs what was queued and
    /// then ends, releasing the catalog, even on a catalog runtime that
    /// lives on; it ends sooner if that runtime stops. Then shuts the Hub's
    /// own runtime down in the background, ending a request in flight, and
    /// returns at once: a stalled lookup must not hold up exit.
    fn drop(&mut self) {
        {
            let mut model = self.sides.shared.model();
            model.commands = None;
            model.end_side_requests();
            // The drivers learn of the stop from this.
            self.sides.shared.publish(&model);
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Shared {
    fn model(&self) -> MutexGuard<'_, Model> {
        self.model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn publish(&self, model: &Model) {
        self.state.send_replace(Self::published(model));
    }

    /// Publishes only what changed, so that a request's answer that
    /// changes nothing the Hub shows wakes no one.
    fn publish_changes(&self, model: &Model) {
        let state = Self::published(model);
        self.state.send_if_modified(|published| {
            let changed = *published != state;
            if changed {
                *published = state;
            }
            changed
        });
    }

    fn published(model: &Model) -> HubState {
        // Every change that could stop a request beside the checks ends it
        // in the same locked step (see `Model::end_stale_requests`), which
        // is what lets a request that still holds its slot act on its
        // answer, a refusal included, as the saved Hub's. Asserted here, on
        // the thread that made the change, rather than in the request's
        // task, where a panic would read as an ended request.
        debug_assert!(
            (model.enrichment.as_ref()).is_none_or(|running| running.permit.may_run(model)),
            "an enrich request outlived its permit"
        );
        debug_assert!(
            (model.history.as_ref()).is_none_or(|running| running.permit.may_run(model)),
            "an upload or a read outlived its permit"
        );
        debug_assert!(
            (model.follows.as_ref()).is_none_or(|running| running.permit.may_run(model)),
            "a round of Follows outlived its permit"
        );
        let permit = model.settings.permit();
        let follows_sync = matches!(model.settings.setup(), Setup::Saved { .. })
            .then(|| model.follows_round.sync(permit));
        let setup = match model.settings.setup() {
            Setup::Loading => HubSetup::Loading,
            Setup::Off => HubSetup::Off,
            Setup::Saved {
                stored,
                check,
                last_contact,
            } => HubSetup::Saved(SavedHub {
                address: stored.settings().address().clone(),
                check: *check,
                last_contact: *last_contact,
            }),
        };
        HubState {
            setup,
            activity: model.activity(),
            revision: model.settings.revision(),
            permit,
            history: model.history_permit(),
            follows: permit
                .map(FollowsPermit)
                .filter(|permit| permit.may_run(model)),
            follows_sync,
            sharing: model.settings.sharing_status(),
            received: model.settings.received(),
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "the tests seed and read the store under the owner"
)]
mod tests;
