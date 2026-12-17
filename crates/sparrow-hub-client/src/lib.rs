//! The connection to the owner's optional Hub.
//!
//! A Hub is a service the owner runs for themselves. Sparrow works fully
//! without one: nothing here runs on the way to the first frame, a tune, a
//! catalog refresh, a clear or shutdown. The only requests are the check on
//! Save and on Test, at most one after start-up, and the enrich requests
//! Home asks for, one at a time.

mod transport;

mod presses {
    /// A press of Save or Remove, or the newest one when a check was asked
    /// for. Only [`Presses`] makes one, and it can only say whether one is
    /// still the newest: nothing reads a count out of it.
    #[derive(Debug)]
    pub(crate) struct Press(u64);

    /// Counts the Save and Remove presses of a run.
    #[derive(Default)]
    pub(crate) struct Presses {
        newest: u64,
    }

    impl Presses {
        /// A Save or Remove press: the newest from now on.
        pub(crate) fn press(&mut self) -> Press {
            self.newest += 1;
            Press(self.newest)
        }

        /// The newest press, for a check asked for now.
        pub(crate) const fn ask(&self) -> Press {
            Press(self.newest)
        }

        pub(crate) const fn is_newest(&self, press: &Press) -> bool {
            press.0 == self.newest
        }

        /// Nothing was pressed in this run.
        pub(crate) const fn none_pressed(&self) -> bool {
            self.newest == 0
        }
    }
}

mod settings {
    use std::time::Instant;

    use sparrow_installed_catalog::HubSettings;

    use crate::{HubCheck, HubError, HubPermit, HubRevision};

    pub(crate) enum Setup {
        Loading,
        Off,
        Saved {
            settings: HubSettings,
            check: HubCheck,
            last_contact: Option<Instant>,
        },
    }

    /// The saved settings, their last check and their revision. Only the
    /// methods here change them.
    pub(crate) struct Settings {
        setup: Setup,
        revision: u64,
        /// The Hub refused the saved token, to a check or to an enrich
        /// request. Only different settings or a check that succeeds clear
        /// it; a check that fails otherwise leaves it.
        refused: bool,
        /// How many refusals a check that succeeded cleared. With the
        /// revision it names the permit, so leave given again for the same
        /// settings is a new permit.
        cleared: u64,
    }

    impl Settings {
        pub(crate) const LOADING: Self = Self {
            setup: Setup::Loading,
            revision: 0,
            refused: false,
            cleared: 0,
        };

        pub(crate) const fn setup(&self) -> &Setup {
            &self.setup
        }

        pub(crate) const fn revision(&self) -> HubRevision {
            HubRevision(self.revision)
        }

        /// Whether `shown` describes the settings saved now.
        pub(crate) const fn showed(&self, shown: HubRevision) -> bool {
            shown.0 == self.revision
        }

        pub(crate) const fn saved_settings(&self) -> Option<&HubSettings> {
            match &self.setup {
                Setup::Saved { settings, .. } => Some(settings),
                Setup::Loading | Setup::Off => None,
            }
        }

        /// The one place the settings change. The revision advances when
        /// they differ from the saved ones. `connected_at`: a check of them
        /// succeeded then; otherwise they are unchecked.
        pub(crate) fn replace_settings(
            &mut self,
            settings: Option<HubSettings>,
            connected_at: Option<Instant>,
        ) {
            let differs = match (&self.setup, &settings) {
                (
                    Setup::Saved {
                        settings: saved, ..
                    },
                    Some(settings),
                ) => saved != settings,
                (Setup::Off, None) => false,
                _ => true,
            };
            if differs {
                self.revision += 1;
                self.refused = false;
            }
            self.setup = match settings {
                Some(settings) => Setup::Saved {
                    settings,
                    check: if connected_at.is_some() {
                        HubCheck::Connected
                    } else {
                        HubCheck::Unchecked
                    },
                    last_contact: connected_at,
                },
                None => Setup::Off,
            };
        }

        /// Records a check of the saved settings. It cannot change them.
        pub(crate) fn record_check(&mut self, result: Result<(), HubError>, answered: Instant) {
            if let Setup::Saved {
                check,
                last_contact,
                ..
            } = &mut self.setup
            {
                *check = match result {
                    Ok(()) => {
                        *last_contact = Some(answered);
                        if self.refused {
                            self.refused = false;
                            self.cleared += 1;
                        }
                        HubCheck::Connected
                    }
                    Err(error) => {
                        self.refused |= error == HubError::Refused;
                        HubCheck::Failed(error)
                    }
                };
            }
        }

        /// Leave to ask the saved Hub about Events: a Hub is saved and has
        /// not refused its token. It is the same while those facts hold,
        /// whatever else happens, a Save that fails or saves these same
        /// settings included.
        pub(crate) fn permit(&self) -> Option<HubPermit> {
            self.saved_settings().filter(|_| !self.refused)?;
            Some(HubPermit {
                revision: self.revision(),
                cleared: self.cleared,
            })
        }
    }
}

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use sparrow_core::{EventText, SportsFailure, SportsOutcome};
pub use sparrow_installed_catalog::{Durability, HubDraftError};
use sparrow_installed_catalog::{
    HubAddress, HubDraft, HubSettings, HubSettingsUnavailable, InstalledCatalog,
};
use tokio::{
    runtime::{Builder, Handle, Runtime},
    sync::{mpsc, oneshot, watch},
    task::AbortHandle,
};

use presses::{Press, Presses};
use settings::{Settings, Setup};
pub use transport::HubError;
use transport::{EnrichBody, EnrichError, HubClient};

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
#[derive(Clone, Debug)]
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
#[derive(Clone, Debug)]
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
#[derive(Clone, Debug)]
pub struct HubState {
    setup: HubSetup,
    activity: HubActivity,
    revision: HubRevision,
    permit: Option<HubPermit>,
}

impl HubState {
    pub const LOADING: Self = Self {
        setup: HubSetup::Loading,
        activity: HubActivity::Idle,
        revision: HubRevision(0),
        permit: None,
    };

    /// No Hub, as when the settings cannot be read or the client cannot start.
    pub const OFF: Self = Self {
        setup: HubSetup::Off,
        activity: HubActivity::Idle,
        revision: HubRevision(1),
        permit: None,
    };

    /// The saved Hub that may be asked, while it has not refused its
    /// token: see [`HubPermit`].
    pub const fn permit(&self) -> Option<HubPermit> {
        self.permit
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
/// [`Hub::save`].
#[derive(Debug)]
pub struct HubSavePress {
    press: Press,
    shown: HubRevision,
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

/// Why a Remove removed nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubRemoveError {
    /// Another Hub than the one the sheet showed is saved, and stays.
    #[error("the saved Hub settings changed before they were removed")]
    Changed,
    #[error(transparent)]
    Storage(#[from] HubSettingsUnavailable),
}

/// What the owner reads and writes: the catalog's private store.
pub(crate) trait Store: Send + Sync + 'static {
    fn load(&self) -> Pending<Result<Option<HubSettings>, HubSettingsUnavailable>>;
    fn save(&self, settings: HubSettings) -> Pending<Result<Durability, HubSettingsUnavailable>>;
    fn remove(&self) -> Pending<Result<Durability, HubSettingsUnavailable>>;
}

pub(crate) type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[expect(
    clippy::disallowed_methods,
    reason = "the owner is the one way to the Hub settings"
)]
impl Store for Arc<InstalledCatalog> {
    fn load(&self) -> Pending<Result<Option<HubSettings>, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.load_hub_settings().await })
    }

    fn save(&self, settings: HubSettings) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.save_hub_settings(settings).await })
    }

    fn remove(&self) -> Pending<Result<Durability, HubSettingsUnavailable>> {
        let catalog = Arc::clone(self);
        Box::pin(async move { catalog.remove_hub_settings().await })
    }
}

/// The one owner of the Hub settings and of every request made with them.
///
/// One worker holds the settings, runs every check and performs every
/// write, one command at a time, in the order the commands were queued;
/// reading the settings is its first. A press is recorded at once, on the
/// caller's thread: a Save or a Remove press is the newest press from that
/// moment and ends the running request, and a Remove press publishes
/// "removing" before its command runs. A request starts, and its answer is
/// acted on, only in the same locked step that finds no press since it was
/// asked for. A write that has begun finishes; the newest press then wins
/// by running after it.
///
/// The worker holds the catalog, so it runs on the catalog's runtime and
/// ends with it at the latest, like every other task holding the catalog.
/// Only the request runs on the Hub's own runtime, holding the client and
/// the settings and never the catalog: a host lookup blocks a thread that
/// no timeout interrupts, so it takes none of the catalog's threads, and
/// that runtime is left behind at once when the Hub drops.
pub struct Hub {
    shared: Arc<Shared>,
    runtime: Option<Runtime>,
    client: HubClient,
}

struct Shared {
    model: Mutex<Model>,
    state: watch::Sender<HubState>,
}

/// Held only between awaits.
struct Model {
    /// The worker's queue, until the worker ends or the Hub drops: the
    /// worker's `Drop` and `Hub::drop` each take it, so from then on
    /// nothing is queued or counted.
    commands: Option<mpsc::UnboundedSender<Command>>,
    settings: Settings,
    presses: Presses,
    /// The running request, which a press ends.
    request: Option<Request>,
    /// The running enrich request, which a press or new settings end. It
    /// runs beside the worker's commands, never behind them.
    enrichment: Option<Enrichment>,
    next_enrichment: u64,
    /// Remove commands queued or running.
    removals: usize,
    /// Save and Remove commands queued or running. A check of the saved
    /// Hub never runs in front of one.
    changes: usize,
    /// Commands queued or running.
    pending: usize,
}

struct Request {
    target: HubChecking,
    abort: AbortHandle,
}

struct Enrichment {
    id: u64,
    /// The permit it was asked under. It ends when that is not the
    /// permit any more.
    permit: HubPermit,
    abort: AbortHandle,
}

/// Clears the enrichment slot when the task holding it ends, unless a
/// newer request took it.
struct EnrichmentSlot {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for EnrichmentSlot {
    fn drop(&mut self) {
        let mut model = self.shared.model();
        if model
            .enrichment
            .as_ref()
            .is_some_and(|running| running.id == self.id)
        {
            model.enrichment = None;
        }
    }
}

enum Command {
    Load,
    /// Test, asked for when `asked` was the newest press.
    Check {
        asked: Press,
    },
    /// The start-up check, which runs only while nothing has been pressed.
    StartUpCheck,
    Save {
        press: HubSavePress,
        draft: HubDraft,
        reply: oneshot::Sender<Result<Durability, HubSaveError>>,
    },
    Remove {
        shown: HubRevision,
        reply: oneshot::Sender<Result<Durability, HubRemoveError>>,
    },
    /// Answers once everything queued before it has run.
    #[cfg(test)]
    Settled(oneshot::Sender<()>),
}

/// How a request ended.
enum Ended<T> {
    /// The Hub answered, or the request failed on its own, and the answer
    /// was acted on.
    Answered(T),
    /// A press came since the request was asked for.
    Pressed,
    /// The Hub's runtime stopped with no press since.
    Stopped,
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

    /// Whether the worker still takes commands.
    fn running(&self) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|commands| !commands.is_closed())
    }

    /// A Save or Remove press: the newest from now on. The running request
    /// and the running enrich request end.
    fn press(&mut self) -> Press {
        let press = self.presses.press();
        self.end_request(|_| true);
        self.end_enrichment();
        press
    }

    fn end_enrichment(&mut self) {
        if let Some(enrichment) = self.enrichment.take() {
            enrichment.abort.abort();
        }
    }

    /// The one way the saved settings are replaced. A request asked under
    /// another permit ends in the same step.
    fn replace_settings(&mut self, settings: Option<HubSettings>, connected_at: Option<Instant>) {
        self.settings.replace_settings(settings, connected_at);
        self.end_stale_enrichment();
    }

    /// The one way a check is recorded. A request asked under a permit the
    /// check withdrew ends in the same step.
    fn record_check(&mut self, result: Result<(), HubError>, answered: Instant) {
        self.settings.record_check(result, answered);
        self.end_stale_enrichment();
    }

    /// Ends the running enrich request unless it was asked under the
    /// permit now. Run wherever the permit can change, it is what lets a
    /// request that still holds its slot read its answer as the saved
    /// Hub's.
    fn end_stale_enrichment(&mut self) {
        let permit = self.settings.permit();
        if self
            .enrichment
            .as_ref()
            .is_some_and(|running| Some(running.permit) != permit)
        {
            self.end_enrichment();
        }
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
}

impl Hub {
    /// Starts the Hub's runtime for its requests and, on `catalog_runtime`,
    /// the worker that reads the saved settings into `state`. Makes no
    /// request.
    pub fn start(
        catalog: Arc<InstalledCatalog>,
        state: watch::Sender<HubState>,
        catalog_runtime: &Handle,
    ) -> Option<Self> {
        Self::with(catalog, state, catalog_runtime, HubClient::new()?)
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
        let shared = Arc::new(Shared {
            model: Mutex::new(Model {
                commands: Some(commands),
                settings: Settings::LOADING,
                presses: Presses::default(),
                request: None,
                enrichment: None,
                next_enrichment: 0,
                removals: 0,
                changes: 0,
                pending: 0,
            }),
            state,
        });
        let worker = Worker {
            shared: Arc::clone(&shared),
            store: Box::new(store),
            client: client.clone(),
            requests: runtime.handle().clone(),
        };
        worker_runtime.spawn(worker.run(queue));
        shared.model().queue(Command::Load);
        Some(Self {
            shared,
            runtime: Some(runtime),
            client,
        })
    }

    /// Asks the saved Hub which Sport each of `events` is, packing as many
    /// of the first ones as one request holds: how many, and the answer.
    /// `None`, with nothing sent, unless `permit` is the permit now (see
    /// [`HubState::permit`]), no Save or Remove is queued or running, and
    /// no enrich request is running: the caller backs off and asks again.
    ///
    /// The request runs on the Hub's own runtime, beside the worker's
    /// commands, and takes the settings in the locked step that checks the
    /// permit. A Save or Remove press ends it, as does a Save entering the
    /// queue or anything that withdraws its permit; the future then
    /// resolves to `None`, as it does when the Hub stops. A refused token
    /// marks the saved Hub refused, as a check would.
    pub fn enrich(
        &self,
        permit: HubPermit,
        events: &[EventText],
    ) -> Option<(usize, impl Future<Output = Option<Enriched>> + Send + use<>)> {
        let body = EnrichBody::pack(events)?;
        let sent = body.events();
        let asked = events[..sent].to_vec();
        let runtime = self.runtime.as_ref()?.handle();
        let mut model = self.shared.model();
        let admitted = model.running()
            && model.changes == 0
            && model.enrichment.is_none()
            && model.settings.permit() == Some(permit);
        if !admitted {
            return None;
        }
        let settings = model.settings.saved_settings()?.clone();
        let client = self.client.clone();
        let id = model.next_enrichment;
        model.next_enrichment += 1;
        let shared = Arc::clone(&self.shared);
        let task = runtime.spawn(async move {
            // Frees the slot however the task ends, a panic included.
            let _slot = EnrichmentSlot {
                shared: Arc::clone(&shared),
                id,
            };
            let outcome = client.enrich(&settings, body).await;
            let mut model = shared.model();
            // A press or new settings took the request when they ended it.
            if model
                .enrichment
                .as_ref()
                .is_none_or(|running| running.id != id)
            {
                return None;
            }
            // The slot is still this request's, so its permit is still the
            // permit: the permit changes only where `Model` replaces the
            // settings or records a check, and both end a request asked
            // under another permit in the same locked step. `publish`
            // asserts it, where a break fails a test.
            model.enrichment = None;
            let outcome = match outcome {
                Ok(answers) => Ok(answers
                    .into_iter()
                    .map(|(index, answer)| (asked[index].clone(), answer))
                    .collect()),
                Err(EnrichError::Refused) => {
                    // A refusal speaks of the token the request carried,
                    // which, the permit being current, is the saved one.
                    model.record_check(Err(HubError::Refused), Instant::now());
                    shared.publish(&model);
                    Err(SportsFailure::UNSTATED)
                }
                Err(EnrichError::Failed { wait }) => Err(SportsFailure { wait }),
            };
            Some(Enriched { permit, outcome })
        });
        model.enrichment = Some(Enrichment {
            id,
            permit,
            abort: task.abort_handle(),
        });
        Some((sent, async move { task.await.ok().flatten() }))
    }

    /// Checks the saved settings, when nothing else is queued or running.
    /// The status tells how it went.
    pub fn test(&self) {
        let mut model = self.shared.model();
        if model.pending == 0 && model.settings.saved_settings().is_some() {
            let asked = model.presses.ask();
            model.queue(Command::Check { asked });
        }
    }

    /// The automatic check of a run. It waits for the settings to be read
    /// and checks them only if, when its turn comes, still nothing has been
    /// pressed and nothing has checked them. Once the settings are read it
    /// waits behind nothing: a command running or queued then is a Test,
    /// which checks them, or a change.
    pub fn check_at_start_up(&self) {
        let mut model = self.shared.model();
        let due = match model.settings.setup() {
            Setup::Loading => true,
            Setup::Saved {
                check: HubCheck::Unchecked,
                ..
            } => model.pending == 0,
            Setup::Off | Setup::Saved { .. } => false,
        };
        if model.presses.none_pressed() && due {
            model.queue(Command::StartUpCheck);
        }
    }

    /// Records a press of Save on a sheet showing the settings of `shown`.
    /// It is the newest press from now on, and the running request ends.
    /// Hand the result to [`Self::save`] with the draft. `None`, with
    /// nothing changed, when the worker has ended: no Save can run.
    pub fn begin_save(&self, shown: HubRevision) -> Option<HubSavePress> {
        let mut model = self.shared.model();
        if !model.running() {
            return None;
        }
        let press = model.press();
        self.shared.publish(&model);
        Some(HubSavePress { press, shown })
    }

    /// Checks the settings the draft describes and stores them if the Hub
    /// accepts them and `press` is still the newest. A blank field means
    /// the saved settings the sheet showed at the press, and a typed token
    /// goes to the Hub it was typed for or nowhere; see
    /// [`HubSettings::from_draft`]. Queuing it ends a running check of the
    /// saved Hub. A Save whose press is no longer the newest is
    /// [`HubSaveError::Superseded`] at once and changes nothing, so it ends
    /// no check a newer press allowed. `None`: the Hub stopped first.
    pub fn save(
        &self,
        press: HubSavePress,
        draft: HubDraft,
    ) -> impl Future<Output = Option<Result<Durability, HubSaveError>>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let mut model = self.shared.model();
        if !model.running() {
            drop(reply);
        } else if !model.presses.is_newest(&press.press) {
            let _ = reply.send(Err(HubSaveError::Superseded));
        } else if model.queue(Command::Save {
            press,
            draft,
            reply,
        }) {
            model.changes += 1;
            model.end_request(|target| target == HubChecking::Saved);
            // An enrich request admitted between the press and the draft
            // ends here: it would otherwise talk to the old Hub until the
            // write, and its answer could land on the new settings.
            model.end_enrichment();
            self.shared.publish(&model);
        }
        drop(model);
        async move { answer.await.ok() }
    }

    /// Forgets the Hub the viewer confirmed on a sheet showing the settings
    /// of `shown`. From the press, no request goes out with the settings and
    /// no draft resolves against them; the removal itself runs in turn. When
    /// its turn comes after a write that had begun saved another Hub, that
    /// one stays: [`HubRemoveError::Changed`]. `None`: the Hub stopped first.
    pub fn remove(
        &self,
        shown: HubRevision,
    ) -> impl Future<Output = Option<Result<Durability, HubRemoveError>>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let mut model = self.shared.model();
        if model.queue(Command::Remove { shown, reply }) {
            model.press();
            model.removals += 1;
            model.changes += 1;
            self.shared.publish(&model);
        }
        drop(model);
        async move { answer.await.ok() }
    }
}

#[cfg(test)]
impl Hub {
    /// Resolves once every command queued before it has run.
    fn settled(&self) -> impl Future<Output = ()> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        self.shared.model().queue(Command::Settled(reply));
        async move { answer.await.unwrap() }
    }
}

impl Drop for Hub {
    /// Takes the worker's queue, so the worker runs what was queued and
    /// then ends, releasing the catalog, even on a catalog runtime that
    /// lives on; it ends sooner if that runtime stops. Then shuts the Hub's
    /// own runtime down in the background, ending a request in flight, and
    /// returns at once: a stalled lookup must not hold up exit.
    fn drop(&mut self) {
        self.shared.model().commands = None;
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
        // Every change of permit is published, and every one ends an enrich
        // request asked under another permit in the same locked step (see
        // `Model::end_stale_enrichment`), which is what lets a request that
        // still holds its slot take its answer, a refusal included, as the
        // saved Hub's. Asserted here, on the thread that changed the
        // settings, rather than in the request's task, where a panic would
        // read as an ended request.
        debug_assert!(
            (model.enrichment.as_ref())
                .is_none_or(|running| Some(running.permit) == model.settings.permit()),
            "an enrich request outlived its permit"
        );
        let setup = match model.settings.setup() {
            Setup::Loading => HubSetup::Loading,
            Setup::Off => HubSetup::Off,
            Setup::Saved {
                settings,
                check,
                last_contact,
            } => HubSetup::Saved(SavedHub {
                address: settings.address().clone(),
                check: *check,
                last_contact: *last_contact,
            }),
        };
        self.state.send_replace(HubState {
            setup,
            activity: model.activity(),
            revision: model.settings.revision(),
            permit: model.settings.permit(),
        });
    }
}

/// Runs the commands in the order they were queued.
struct Worker {
    shared: Arc<Shared>,
    store: Box<dyn Store>,
    client: HubClient,
    /// The Hub's own runtime, for requests only.
    requests: Handle,
}

impl Drop for Worker {
    /// However the worker ends, with the queue closed or its runtime gone,
    /// even before it first ran, it takes no more commands, its request
    /// ends too and the state it leaves claims no activity.
    fn drop(&mut self) {
        let mut model = self.shared.model();
        model.commands = None;
        model.end_request(|_| true);
        model.end_enrichment();
        model.removals = 0;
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
        candidate: HubSettings,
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
                candidate,
                connected_at,
                durability,
                press,
            } => {
                model.replace_settings(Some(candidate), Some(connected_at));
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
    async fn run(self, mut queue: mpsc::UnboundedReceiver<Command>) {
        // Each command counts as done before its caller hears of it.
        while let Some(command) = queue.recv().await {
            match command {
                Command::Load => {
                    let settings = self.load().await;
                    self.done(|model| model.replace_settings(settings, None));
                }
                Command::Check { asked } => {
                    self.check_saved(Some(asked)).await;
                    self.done(|_| {});
                }
                Command::StartUpCheck => {
                    self.check_saved(None).await;
                    self.done(|_| {});
                }
                Command::Save {
                    press,
                    draft,
                    reply,
                } => {
                    let ended = self.save(press, &draft).await;
                    // `None`: the Hub stopped, and the caller hears so.
                    self.done_and_reply(reply, |model| {
                        model.changes -= 1;
                        ended.finish(model)
                    });
                }
                Command::Remove { shown, reply } => {
                    let removed = self.remove(shown).await;
                    self.done_and_reply(reply, |model| {
                        if removed.is_ok() {
                            model.replace_settings(None, None);
                        }
                        model.changes -= 1;
                        model.removals -= 1;
                        Some(removed)
                    });
                }
                #[cfg(test)]
                Command::Settled(reply) => {
                    self.done_and_reply(reply, |_| Some(()));
                }
            }
        }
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

    async fn load(&self) -> Option<HubSettings> {
        let loaded = self.store.load().await;
        loaded.unwrap_or_else(|error| {
            log::warn!("The Hub is off for this run: {error}");
            None
        })
    }

    /// Checks the saved settings. Test, asked for at `asked`, runs unless a
    /// press came since or a Save or Remove waits. The start-up check
    /// (`None`) runs only while nothing has been pressed and nothing has
    /// checked them: a Test or another start-up check may have, since it
    /// was queued.
    async fn check_saved(&self, asked: Option<Press>) {
        let (settings, asked) = {
            let model = self.shared.model();
            let Setup::Saved {
                settings, check, ..
            } = model.settings.setup()
            else {
                return;
            };
            let asked = match asked {
                Some(asked) => asked,
                None if model.presses.none_pressed() && *check == HubCheck::Unchecked => {
                    model.presses.ask()
                }
                None => return,
            };
            (settings.clone(), asked)
        };
        // Only this worker changes the settings, so they stay the ones
        // checked until the check ends.
        let _ = self
            .request(
                settings,
                HubChecking::Saved,
                &asked,
                |model, result, answered| {
                    model.record_check(result, answered);
                },
            )
            .await;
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

    async fn save(&self, save: HubSavePress, draft: &HubDraft) -> SaveEnd {
        let HubSavePress { press, shown } = save;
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
                |model, result, answered| {
                    // A check of the saved settings is the saved Hub's check
                    // too, whatever the write then does.
                    if model.settings.saved_settings() == Some(&candidate) {
                        model.record_check(result, answered);
                    }
                    result.map(|()| answered)
                },
            )
            .await;
        let connected_at = match accepted {
            Ended::Answered(Ok(answered)) => answered,
            Ended::Answered(Err(error)) => return SaveEnd::Replied(Some(Err(error.into()))),
            Ended::Pressed => return SaveEnd::Replied(Some(Err(HubSaveError::Superseded))),
            Ended::Stopped => return SaveEnd::Replied(None),
        };
        // The write began in the step that found no press since this one.
        match self.store.save(candidate.clone()).await {
            Ok(durability) => SaveEnd::Written {
                candidate,
                connected_at,
                durability,
                press,
            },
            Err(error) => SaveEnd::Replied(Some(Err(error.into()))),
        }
    }

    /// Sends one request, published as `target`, for a command asked for at
    /// `asked`. Under the model's lock in one step each: it starts only if
    /// no press came since, and once it ends `accept` acts on the answer
    /// only if no press ended it. A press aborts it; so does a Save or
    /// Remove queued behind a check of the saved Hub.
    async fn request<T>(
        &self,
        settings: HubSettings,
        target: HubChecking,
        asked: &Press,
        accept: impl FnOnce(&mut Model, Result<(), HubError>, Instant) -> T,
    ) -> Ended<T> {
        let task = {
            let mut model = self.shared.model();
            if !model.presses.is_newest(asked)
                || (target == HubChecking::Saved && model.changes > 0)
            {
                return Ended::Pressed;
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
            task
        };
        let ended = task.await;
        let mut model = self.shared.model();
        // A press took the request when it ended it. Otherwise it stays
        // published until the command is done.
        if model.request.is_none() {
            return Ended::Pressed;
        }
        let accepted = match ended {
            Ok((result, answered)) => accept(&mut model, result, answered),
            Err(error) if error.is_cancelled() => return Ended::Stopped,
            // A request that panicked failed on its own.
            Err(_) => accept(&mut model, Err(HubError::Unexpected), Instant::now()),
        };
        // What the answer changed is published in the step that made it.
        self.shared.publish(&model);
        Ended::Answered(accepted)
    }
}

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "the tests seed and read the store under the owner"
)]
mod tests;
