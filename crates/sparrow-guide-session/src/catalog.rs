//! Installed catalog, bounded reads, and window lifecycle delivery.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use chrono::{DateTime, Utc};
use sparrow_bounded_blocking::BoundedBlocking;
use sparrow_channel_icons::disk::DiskCache;
use sparrow_core::{
    BackgroundRefreshCancel, BackgroundRefreshResult, BootstrapDiagnostics, CatalogAccess,
    CatalogStatus, CoreError, CoreEvent, CoreScheduleIntent, FollowState, FollowTarget, InputField,
    LifecycleSignal, RefreshOutcome, RefreshReport, RefreshSkipReason, RefreshTrigger, SourceState,
};
use sparrow_hub_client::{Hub, HubSetup, HubState, NoHub};
#[cfg(feature = "test-support")]
use sparrow_installed_catalog::FollowsState;
use sparrow_installed_catalog::{
    Durability, FollowsError, GuidePreferenceChange, InstalledCatalog, PublishedFollows,
    SavedSourceLocations, SourceConfigurationUpdate, WatchHistoryState,
};
use sparrow_installed_playback::{
    tv::{TvPlaybackCommand, TvPlaybackRunner},
    watch_history::{WatchPolicy, record_watch_history},
};

use crate::{
    FollowsDiagnostics, GuideDiagnostics, HubDiagnostics, PlaybackHost, Shown, WorkflowDiagnostics,
};
use sparrow_tv_guide::VariantPreferences;
use sparrow_tv_guide::search::{SearchCompletion, SearchRead};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{mpsc, oneshot, watch},
};

use std::time::Duration;

/// How long the start-up check of a saved Hub waits after the first catalog
/// generation is published.
const HUB_CHECK_AFTER_FIRST_GENERATION: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Starting,
    Unconfigured,
    Unavailable,
    Ready,
    StartupFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpsProbe {
    Idle,
    #[cfg(feature = "fixture")]
    Running,
    #[cfg(feature = "fixture")]
    Verified,
    #[cfg(feature = "fixture")]
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FixtureSeed {
    Idle,
    #[cfg(feature = "fixture")]
    Running,
    #[cfg(feature = "fixture")]
    Complete,
    #[cfg(feature = "fixture")]
    Failed,
}

/// Allowlisted catalog diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub phase: Phase,
    pub generation_changes: u64,
    pub active: bool,
    pub refreshing: bool,
    pub https: HttpsProbe,
    pub seed: FixtureSeed,
}

/// Live scheduling intent for an OS background job scheduler.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScheduleIntent {
    Starting,
    Unconfigured {
        epoch: u64,
    },
    Scheduled {
        epoch: u64,
        next_attempt_at: DateTime<Utc>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OpenOutcome {
    Pending,
    Ready,
    Cancelled,
    Failed,
}

#[derive(Default)]
enum OpenState {
    #[default]
    Uninitialized,
    Opening {
        foreground_requested: bool,
        cancel: BackgroundRefreshCancel,
        done: watch::Sender<OpenOutcome>,
    },
    Ready,
}

pub struct Catalog {
    state: Arc<State>,
    worker: OnceLock<Option<Worker>>,
    foreground_attached: AtomicBool,
    guide: Mutex<(GuideDiagnostics, WorkflowDiagnostics)>,
    icon_cache: OnceLock<Arc<DiskCache>>,
}

struct State {
    catalog: OnceLock<Arc<InstalledCatalog>>,
    open_state: Mutex<OpenState>,
    playback: Option<Arc<dyn PlaybackHost>>,
    runner: OnceLock<TvPlaybackRunner>,
    publication: watch::Sender<Publication>,
    next_group_write: AtomicU64,
    searches: BoundedBlocking,
    variant_preferences: watch::Sender<Arc<VariantPreferences>>,
    /// Follows the installed catalog's Watch History on the foreground path.
    watch_history: watch::Sender<WatchHistoryState>,
    /// Follows the installed catalog's Follows on the foreground path,
    /// with the count of the viewer's edits that made them.
    follows: watch::Sender<PublishedFollows>,
    #[cfg(feature = "test-support")]
    follow_edits: OnceLock<mpsc::UnboundedSender<FollowEdit>>,
    /// Set once the foreground catalog is open, and before its Watch
    /// History is forwarded: the Hub, or [`NoHub`] when it did not start.
    hub: OnceLock<Result<Hub, NoHub>>,
    /// How this run starts its Hub: [`Hub::start`], which only a test
    /// replaces.
    start_hub: StartHub,
    hub_state: watch::Sender<HubState>,
    /// Set once a Guide surface has presented its first frame.
    presented: watch::Sender<bool>,
    /// Set once the first catalog generation is published.
    generated: watch::Sender<bool>,
    playback_queries: BoundedBlocking,
    playback_subject_queries: BoundedBlocking,
    schedule_changed: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    foreground_attach_count: AtomicU64,
    #[cfg(test)]
    headless_open_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Receives the outcome when the Watch History recorder ends.
    #[cfg(test)]
    watch_history_done: Mutex<
        Option<std::sync::mpsc::Sender<Result<(), sparrow_installed_catalog::WatchHistoryError>>>,
    >,
}

enum PreferenceWrite {
    Backdrop {
        choice: sparrow_installed_catalog::GuideBackdrop,
        completed: oneshot::Sender<bool>,
    },
    SetAmbientLight {
        enabled: bool,
        completed: oneshot::Sender<bool>,
    },
    Group {
        change: GuidePreferenceChange,
        completed: oneshot::Sender<bool>,
    },
    Variant {
        change: GuidePreferenceChange,
        completed: oneshot::Sender<bool>,
    },
}

/// The Guide's typed catalog state and the host that owns each active window.
pub struct Publication {
    snapshot: Snapshot,
    active_hosts: HashMap<u64, u64>,
    next_activation: u64,
    pub status: Option<Arc<CatalogStatus>>,
    pub status_revision: u64,
}

impl Publication {
    pub fn activation(&self, host: u64) -> Option<u64> {
        self.active_hosts.get(&host).copied()
    }

    /// Whether `host` becoming `active` is the last host stopping: no host
    /// window is then active, and a warm process with none, as during a
    /// background refresh, sends no history.
    fn last_host_stopping(&self, host: u64, active: bool) -> bool {
        !active && self.active_hosts.len() == 1 && self.active_hosts.contains_key(&host)
    }

    pub fn phase(&self) -> Phase {
        self.snapshot.phase
    }

    /// Whether the M3U Source or the EPG Source is refreshing.
    pub fn refreshing(&self) -> bool {
        self.snapshot.refreshing
    }

    fn set_status(&mut self, status: CatalogStatus, reconcile: bool) -> bool {
        if self.status.as_deref() == Some(&status) && !reconcile {
            return false;
        }
        let generation = status.generation();
        if generation
            != self
                .status
                .as_ref()
                .and_then(|previous| previous.generation())
        {
            self.snapshot.generation_changes = self.snapshot.generation_changes.wrapping_add(1);
        }
        self.snapshot.refreshing = matches!(status.m3u(), SourceState::Refreshing { .. })
            || matches!(status.epg(), Some(SourceState::Refreshing { .. }));
        self.snapshot.phase = if generation.is_some() {
            Phase::Ready
        } else if !status.configuration().is_configured() {
            Phase::Unconfigured
        } else if self.snapshot.refreshing {
            Phase::Starting
        } else {
            Phase::Unavailable
        };
        self.status = Some(Arc::new(status));
        self.status_revision = self.status_revision.wrapping_add(1);
        true
    }
}

struct Worker {
    commands: mpsc::UnboundedSender<Command>,
    preference_changes: mpsc::Sender<PreferenceWrite>,
    pending_receivers: Mutex<
        Option<(
            mpsc::UnboundedReceiver<Command>,
            mpsc::Receiver<PreferenceWrite>,
        )>,
    >,
    runtime: Runtime,
}

enum Command {
    HostActive {
        id: u64,
        active: bool,
    },
    HostDestroyed {
        id: u64,
        finishing: bool,
    },
    ReconcileStatus,
    ClearWatchHistory {
        completed: oneshot::Sender<bool>,
        /// Whether what was received through the Hub is forgotten on disk
        /// too. Made at the press that confirmed the clear, so no upload
        /// pass or read starts while the command waits its turn; it holds
        /// the clear until it resolves.
        received: ReceivedForgotten,
    },
    SetFollow {
        target: FollowTarget,
        want: FollowState,
        completed: oneshot::Sender<Result<Durability, FollowsError>>,
    },
    #[cfg(feature = "fixture")]
    Seed {
        m3u: String,
        epg: String,
        completed: oneshot::Sender<bool>,
    },
    #[cfg(feature = "fixture")]
    CheckHttps(String),
}

/// A Follow edit a test took from the store, with the reply it sends when it
/// chooses.
#[cfg(feature = "test-support")]
pub struct FollowEdit {
    pub target: FollowTarget,
    pub want: FollowState,
    pub reply: oneshot::Sender<Result<Durability, FollowsError>>,
}

/// The Follow edits of a catalog whose test answers them. Dropped, an edit can
/// no longer be sent, as when the catalog worker stopped.
#[cfg(feature = "test-support")]
pub struct FollowEdits {
    sent: mpsc::UnboundedReceiver<FollowEdit>,
    state: Arc<State>,
}

#[cfg(feature = "test-support")]
impl FollowEdits {
    /// The oldest edit sent and not taken yet.
    pub fn take(&mut self) -> Option<FollowEdit> {
        self.sent.try_recv().ok()
    }

    /// Publishes `follows` as an edit of the viewer's does, telling
    /// subscribers.
    pub fn publish(&self, follows: FollowsState) {
        self.state.follows.send_modify(|published| {
            published.state = follows;
            published.edits += 1;
        });
    }

    /// Publishes `follows` as a write of what the Hub answered does,
    /// telling subscribers.
    pub fn publish_pulled(&self, follows: FollowsState) {
        self.state
            .follows
            .send_modify(|published| published.state = follows);
    }

    /// Stores `follows` as an edit's publication without telling
    /// subscribers yet, as one the Guide has not woken for.
    pub fn publish_unseen(&self, follows: FollowsState) {
        self.state.follows.send_if_modified(|published| {
            published.state = follows;
            published.edits += 1;
            false
        });
    }

    /// Tells subscribers of the Follows already published: the late wake for
    /// [`Self::publish_unseen`].
    pub fn wake(&self) {
        self.state.follows.send_modify(|_| {});
    }
}

/// How a run starts its Hub.
type StartHub = fn(
    Arc<InstalledCatalog>,
    watch::Sender<HubState>,
    &tokio::runtime::Handle,
) -> Result<Hub, NoHub>;

/// Whether a clear forgot what was received through the Hub on disk.
type ReceivedForgotten = std::pin::Pin<Box<dyn Future<Output = bool> + Send>>;

impl Catalog {
    pub fn new(playback: Option<Arc<dyn PlaybackHost>>) -> Self {
        Self::starting_hub(playback, Hub::start)
    }

    fn starting_hub(playback: Option<Arc<dyn PlaybackHost>>, start_hub: StartHub) -> Self {
        Self {
            state: Arc::new(State {
                catalog: OnceLock::new(),
                open_state: Mutex::new(OpenState::Uninitialized),
                playback,
                runner: OnceLock::new(),
                next_group_write: AtomicU64::new(0),
                searches: BoundedBlocking::serial(),
                variant_preferences: watch::channel(Arc::new(VariantPreferences::default())).0,
                watch_history: watch::channel(WatchHistoryState::Loading).0,
                follows: watch::channel(PublishedFollows::default()).0,
                #[cfg(feature = "test-support")]
                follow_edits: OnceLock::new(),
                hub: OnceLock::new(),
                start_hub,
                hub_state: watch::channel(HubState::LOADING).0,
                presented: watch::channel(false).0,
                generated: watch::channel(false).0,
                playback_queries: BoundedBlocking::serial(),
                playback_subject_queries: BoundedBlocking::serial(),
                publication: watch::channel(Publication {
                    snapshot: Snapshot {
                        phase: Phase::Starting,
                        generation_changes: 0,
                        active: false,
                        refreshing: false,
                        https: HttpsProbe::Idle,
                        seed: FixtureSeed::Idle,
                    },
                    active_hosts: HashMap::new(),
                    next_activation: 0,
                    status: None,
                    status_revision: 0,
                })
                .0,
                schedule_changed: OnceLock::new(),
                #[cfg(test)]
                foreground_attach_count: AtomicU64::new(0),
                #[cfg(test)]
                headless_open_hook: Mutex::new(None),
                #[cfg(test)]
                watch_history_done: Mutex::new(None),
            }),
            worker: OnceLock::new(),
            foreground_attached: AtomicBool::new(false),
            guide: Mutex::default(),
            icon_cache: OnceLock::new(),
        }
    }

    /// Takes over Follow edits from the store, for a test that answers them
    /// and publishes Follows when it chooses.
    #[cfg(feature = "test-support")]
    pub fn take_follow_edits(&self) -> FollowEdits {
        let (send, sent) = mpsc::unbounded_channel();
        assert!(self.state.follow_edits.set(send).is_ok(), "taken once");
        FollowEdits {
            sent,
            state: Arc::clone(&self.state),
        }
    }

    pub fn playback(&self) -> Option<&dyn PlaybackHost> {
        self.state.playback.as_deref()
    }

    pub fn runner(&self) -> Option<&TvPlaybackRunner> {
        self.state.runner.get()
    }

    pub fn runtime(&self) -> Option<&Runtime> {
        self.worker.get()?.as_ref().map(|worker| &worker.runtime)
    }

    pub fn icon_cache(&self) -> Option<Arc<DiskCache>> {
        self.icon_cache.get().cloned()
    }

    pub fn publish_guide(
        &self,
        shown: Shown,
        screen: &sparrow_tv_guide::guide_screen::GuideScreen,
        home: &sparrow_tv_guide::home::HomeScreen,
        focused_dock: Option<u32>,
        follows: Option<sparrow_tv_guide::follows_list::FollowsListFocus>,
        workflows: WorkflowDiagnostics,
    ) {
        *self.guide.lock().unwrap() = (
            crate::diagnostics::guide_diagnostics(shown, screen, home, focused_dock, follows),
            workflows,
        );
    }

    pub fn guide_diagnostics(&self) -> (GuideDiagnostics, WorkflowDiagnostics) {
        *self.guide.lock().unwrap()
    }

    /// How the Hub connection stands now, for every diagnostic that names
    /// it, with `sports` the labelled Event cards Home counts. A report that
    /// also counts Home's rows passes the count from the same copy of
    /// [`GuideDiagnostics`] it reads them from, so a render in between
    /// cannot report more labels than cards.
    pub fn hub_diagnostics(&self, sports: u16) -> HubDiagnostics {
        let follows = self.state.follows.borrow().state.clone();
        HubDiagnostics::of(&self.state.hub_state.borrow(), &follows, sports)
    }

    /// What this run's Follows hold now, for every diagnostic that names
    /// them.
    pub fn follows_diagnostics(&self) -> FollowsDiagnostics {
        FollowsDiagnostics::of(&self.state.follows.borrow().state)
    }

    fn ensure_worker(&self) -> Option<&Worker> {
        self.worker
            .get_or_init(|| {
                let runtime = Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .max_blocking_threads(4)
                    .thread_name("sparrow-catalog")
                    .build()
                    .ok()?;
                let (commands, pending) = mpsc::unbounded_channel();
                let (preference_changes, preference_updates) = mpsc::channel(64);
                Some(Worker {
                    commands,
                    preference_changes,
                    pending_receivers: Mutex::new(Some((pending, preference_updates))),
                    runtime,
                })
            })
            .as_ref()
    }

    pub fn start(&self, data_dir: PathBuf) {
        let Some(worker) = self.ensure_worker() else {
            self.state.startup_failed();
            return;
        };
        self.icon_cache
            .get_or_init(|| Arc::new(DiskCache::new(&data_dir.join("cache"))));
        if !self.foreground_attached.swap(true, Ordering::AcqRel) {
            if self.state.catalog.get().is_none() {
                self.state
                    .modify_snapshot(|state| state.phase = Phase::Starting);
            }
            if let Some((pending, preference_updates)) =
                worker.pending_receivers.lock().unwrap().take()
            {
                worker.runtime.spawn(Arc::clone(&self.state).run_foreground(
                    data_dir,
                    pending,
                    preference_updates,
                ));
            }
        }
    }

    /// Runs a headless background catalog refresh without activating foreground
    /// schedulers, playback runners, or UI loops. Blocks the caller's background
    /// worker thread until completion or cooperative cancellation.
    pub fn run_background_refresh(
        &self,
        data_dir: PathBuf,
        cancel: BackgroundRefreshCancel,
    ) -> BackgroundRefreshResult {
        if cancel.is_cancelled() {
            return BackgroundRefreshResult::Cancelled;
        }
        let Some(worker) = self.ensure_worker() else {
            return BackgroundRefreshResult::Cancelled;
        };
        let state = Arc::clone(&self.state);
        worker.runtime.block_on(async move {
            let Some(catalog) = state.open_catalog_headless(data_dir, &cancel).await else {
                return BackgroundRefreshResult::Cancelled;
            };
            catalog.core().refresh_background(cancel).await
        })
    }

    /// Non-blocking snapshot of the current configuration epoch and earliest
    /// automatic refresh deadline for OS job scheduling.
    fn schedule_intent(&self) -> ScheduleIntent {
        let Some(catalog) = self.state.catalog.get() else {
            return ScheduleIntent::Starting;
        };
        match catalog.core().schedule_intent() {
            (epoch, CoreScheduleIntent::Scheduled(next_attempt_at)) => ScheduleIntent::Scheduled {
                epoch,
                next_attempt_at,
            },
            (_, CoreScheduleIntent::Transitioning) => ScheduleIntent::Starting,
            (epoch, CoreScheduleIntent::Unconfigured) => ScheduleIntent::Unconfigured { epoch },
        }
    }

    /// Non-blocking `(config_epoch, delay_millis)` encoding for native job
    /// schedulers: `-2` while starting, `-1` when unconfigured, `>= 0` delay to
    /// the earliest due refresh across configured Sources.
    pub fn schedule_intent_delay_millis(&self) -> (u64, i64) {
        match self.schedule_intent() {
            ScheduleIntent::Starting => (0, -2),
            ScheduleIntent::Unconfigured { epoch } => (epoch, -1),
            ScheduleIntent::Scheduled {
                epoch,
                next_attempt_at,
            } => {
                let delay = next_attempt_at
                    .signed_duration_since(Utc::now())
                    .num_milliseconds()
                    .max(0);
                (epoch, delay)
            }
        }
    }

    /// Registers a process-wide callback invoked on a blocking thread whenever
    /// an admitted Source Configuration save finishes updating the catalog.
    pub fn set_schedule_changed_listener(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.state.schedule_changed.set(listener).ok();
    }

    /// Cold-bootstrap cache hit signal and cumulative raw parse counts.
    pub fn bootstrap_diagnostics(&self) -> BootstrapDiagnostics {
        self.state
            .catalog
            .get()
            .map(|catalog| catalog.core().bootstrap_diagnostics())
            .unwrap_or_default()
    }

    /// Fixture-only verification helper returning the first Channel name and its
    /// first Programme title from the live catalog without touching the network.
    #[cfg(feature = "fixture")]
    pub fn fixture_proof_summary(&self) -> Option<(String, Option<String>)> {
        use sparrow_core::{ChannelQuery, PageLimit, PageRequest, ScheduleQuery};
        let catalog = self.state.catalog.get()?;
        let core = catalog.core();
        let page = core
            .list_channels(ChannelQuery::all(PageRequest::first(
                PageLimit::new(1).ok()?,
            )))
            .ok()?;
        let channel = page.items().first()?;
        let name = channel.name().to_owned();
        let schedule = core
            .schedule(ScheduleQuery::new(
                channel.id().clone(),
                PageRequest::first(PageLimit::new(1).ok()?),
            ))
            .ok();
        let programme = schedule
            .as_ref()
            .and_then(|page| page.items().first())
            .map(|programme| programme.title().to_owned());
        Some((name, programme))
    }

    #[cfg(feature = "fixture")]
    pub fn seed_fixture(&self, m3u: String, epg: String) -> Option<oneshot::Receiver<bool>> {
        let (completed, result) = oneshot::channel();
        self.send(Command::Seed {
            m3u,
            epg,
            completed,
        })
        .then_some(result)
    }

    #[cfg(feature = "fixture")]
    pub fn probe_https(&self, url: String) -> bool {
        self.send(Command::CheckHttps(url))
    }

    fn send(&self, command: Command) -> bool {
        self.worker
            .get()
            .and_then(Option::as_ref)
            .is_some_and(|worker| worker.commands.send(command).is_ok())
    }

    pub fn set_active(&self, id: u64, active: bool) {
        self.send(Command::HostActive { id, active });
    }

    pub fn host_destroyed(&self, id: u64, finishing: bool) {
        if let Some(playback) = self.playback() {
            playback.host_destroyed(id);
        }
        self.send(Command::HostDestroyed { id, finishing });
    }

    pub fn set_start_failed(&self) {
        // A later host cannot replace a running foreground catalog.
        if !self.foreground_attached.load(Ordering::Acquire) {
            self.state.startup_failed();
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Publication> {
        self.state.publication.subscribe()
    }

    /// Whether Watch History is loading, ready or off.
    pub fn watch_history(&self) -> watch::Receiver<WatchHistoryState> {
        self.state.watch_history.subscribe()
    }

    /// Whether Follows are loading, ready or off, each list an edit or the
    /// Hub's answer publishes, and which made it.
    pub fn follows(&self) -> watch::Receiver<PublishedFollows> {
        self.state.follows.subscribe()
    }

    /// Follows as last published, with the count of the viewer's edits
    /// that made them.
    pub fn published_follows(&self) -> PublishedFollows {
        self.state.follows.borrow().clone()
    }

    /// Makes the Follow with `target`'s identity `want`, one edit at a
    /// time. Resolves once [`Self::follows`] publishes the outcome: on
    /// `Ok`, the Follows published by then hold the edit.
    pub fn set_follow(
        &self,
        target: FollowTarget,
        want: FollowState,
    ) -> Option<oneshot::Receiver<Result<Durability, FollowsError>>> {
        let (completed, result) = oneshot::channel();
        #[cfg(feature = "test-support")]
        if let Some(edits) = self.state.follow_edits.get() {
            let reply = completed;
            let edit = FollowEdit {
                target,
                want,
                reply,
            };
            return edits.send(edit).is_ok().then_some(result);
        }
        self.send(Command::SetFollow {
            target,
            want,
            completed,
        })
        .then_some(result)
    }

    /// A Guide surface presented its first frame.
    pub fn guide_presented(&self) {
        self.state.presented.send_replace(true);
    }

    /// How the Hub connection stands.
    pub fn hub_state(&self) -> watch::Receiver<HubState> {
        self.state.hub_state.subscribe()
    }

    /// The Hub connection, once the catalog is open.
    pub fn hub(&self) -> Option<&Hub> {
        self.state.hub()
    }

    /// Clears Watch History, through the recorder when one is running.
    /// Resolves to whether it was cleared. Call it at the press that
    /// confirms the clear: from then until the clear has finished, an
    /// upload pass or read running ends and none starts.
    pub fn clear_watch_history(&self) -> Option<oneshot::Receiver<bool>> {
        // The guard is taken here, so the press needs the Hub decided:
        // started, or known not to start. The catalog decides it before it
        // forwards Watch History, which the control waits for; a press
        // that still comes sooner fails rather than clear unguarded.
        let received: ReceivedForgotten = match self.state.hub.get()? {
            Ok(hub) => Box::pin(hub.clearing().received_forgotten()),
            Err(no_hub) => Box::pin(no_hub.received_forgotten()),
        };
        let (completed, result) = oneshot::channel();
        self.send(Command::ClearWatchHistory {
            completed,
            received,
        })
        .then_some(result)
    }

    pub fn status(&self) -> Option<Arc<CatalogStatus>> {
        self.state.publication.borrow().status.clone()
    }

    pub fn search(&self, read: SearchRead) -> Option<tokio::task::JoinHandle<SearchCompletion>> {
        let worker = self.worker.get()?.as_ref()?;
        let catalog = self.state.catalog.get()?.core().clone();
        let searches = self.state.searches.clone();
        Some(worker.runtime.spawn(async move {
            let unavailable = read.unavailable();
            searches
                .run_with_cancellation(read.cancellation(), move |_| read.run(&catalog))
                .await
                .unwrap_or(unavailable)
        }))
    }

    /// Saves the draft and returns the catalog status once its first refresh ends.
    pub fn save_sources(
        &self,
        m3u: String,
        epg: Option<String>,
    ) -> Option<tokio::task::JoinHandle<Result<CatalogStatus, SourceSaveFailure>>> {
        let worker = self.worker.get()?.as_ref()?;
        let catalog = Arc::clone(self.state.catalog.get()?);
        let state = Arc::clone(&self.state);
        let commands = worker.commands.clone();
        Some(worker.runtime.spawn(async move {
            let update =
                SourceConfigurationUpdate::parse(m3u, epg).map_err(|error| match error {
                    CoreError::InvalidInput {
                        field: InputField::M3u,
                        ..
                    } => SourceSaveFailure::M3u,
                    CoreError::InvalidInput {
                        field: InputField::Epg,
                        ..
                    } => SourceSaveFailure::Epg,
                    _ => SourceSaveFailure::Unavailable,
                })?;
            let _playback_fence = if let Some(runner) = state.runner.get() {
                Some(
                    runner
                        .stop_for_source_change()
                        .await
                        .map_err(|_| SourceSaveFailure::Unavailable)?,
                )
            } else {
                None
            };
            let status = catalog
                .replace_configuration(update)
                .await
                .map_err(|_| SourceSaveFailure::Unavailable)?;
            state.notify_schedule_changed().await;
            commands.send(Command::ReconcileStatus).ok();
            Ok(status)
        }))
    }

    /// The saved Source Configuration, for prefilling a draft. `Err` means the
    /// private record could not be read, which differs from nothing saved.
    pub fn saved_source_locations(
        &self,
    ) -> Option<tokio::task::JoinHandle<Result<Option<SavedSourceLocations>, ()>>> {
        let worker = self.worker.get()?.as_ref()?;
        let catalog = Arc::clone(self.state.catalog.get()?);
        Some(
            worker
                .runtime
                .spawn(async move { catalog.saved_source_locations().await.map_err(|_| ()) }),
        )
    }

    /// Refreshes the sources now and reports how it went.
    pub fn refresh_now(&self) -> Option<tokio::task::JoinHandle<RefreshReport>> {
        let worker = self.worker.get()?.as_ref()?;
        let core = self.state.catalog.get()?.core().clone();
        let commands = worker.commands.clone();
        Some(worker.runtime.spawn(async move {
            let report = core.refresh(RefreshTrigger::Manual).await;
            commands.send(Command::ReconcileStatus).ok();
            report
        }))
    }

    pub fn group_exclusions(&self) -> Option<HashSet<String>> {
        let preferences = self.state.catalog.get()?.guide_preferences();
        Some(preferences.excluded_groups().clone())
    }

    pub fn variant_preferences(&self) -> watch::Receiver<Arc<VariantPreferences>> {
        self.state.variant_preferences.subscribe()
    }

    pub fn ambient_light(&self) -> bool {
        self.state
            .catalog
            .get()
            .is_none_or(|catalog| catalog.guide_preferences().ambient_light())
    }

    pub fn set_ambient_light(&self, enabled: bool) -> Option<oneshot::Receiver<bool>> {
        let (completed, result) = oneshot::channel();
        self.worker
            .get()?
            .as_ref()?
            .preference_changes
            .try_send(PreferenceWrite::SetAmbientLight { enabled, completed })
            .ok()?;
        Some(result)
    }

    pub fn prefer_variant(
        &self,
        group: String,
        normalized_title: String,
        quality: sparrow_core::ChannelQuality,
    ) -> Option<oneshot::Receiver<bool>> {
        let worker = self.worker.get()?.as_ref()?;
        let change = GuidePreferenceChange::PreferVariant {
            group,
            normalized_title,
            quality,
        };
        let (completed, result) = oneshot::channel();
        worker
            .preference_changes
            .try_send(PreferenceWrite::Variant { change, completed })
            .ok()?;
        Some(result)
    }

    pub fn playback_query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&CatalogAccess) -> T + Send + 'static,
    ) -> Option<tokio::task::JoinHandle<Option<T>>> {
        self.bounded_read(&self.state.playback_queries, query)
    }

    pub fn playback_subject_query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&CatalogAccess) -> T + Send + 'static,
    ) -> Option<tokio::task::JoinHandle<Option<T>>> {
        self.bounded_read(&self.state.playback_subject_queries, query)
    }

    fn bounded_read<T: Send + 'static>(
        &self,
        requests: &BoundedBlocking,
        query: impl FnOnce(&CatalogAccess) -> T + Send + 'static,
    ) -> Option<tokio::task::JoinHandle<Option<T>>> {
        let worker = self.worker.get()?.as_ref()?;
        let catalog = self.state.catalog.get()?.core().clone();
        let requests = requests.clone();
        Some(
            worker
                .runtime
                .spawn(async move { requests.run(move |_| query(&catalog)).await.ok() }),
        )
    }

    pub fn backdrop(&self) -> sparrow_installed_catalog::GuideBackdrop {
        self.state
            .catalog
            .get()
            .map(|catalog| catalog.guide_preferences().backdrop())
            .unwrap_or_default()
    }

    pub fn save_backdrop(
        &self,
        choice: sparrow_installed_catalog::GuideBackdrop,
    ) -> Option<oneshot::Receiver<bool>> {
        let worker = self.worker.get()?.as_ref()?;
        let (completed, result) = oneshot::channel();
        worker
            .preference_changes
            .try_send(PreferenceWrite::Backdrop { choice, completed })
            .ok()?;
        Some(result)
    }

    pub fn save_group_visibility(
        &self,
        change: GuidePreferenceChange,
    ) -> Option<(u64, oneshot::Receiver<bool>)> {
        let worker = self.worker.get()?.as_ref()?;
        let sequence = self.state.next_group_write.fetch_add(1, Ordering::Relaxed) + 1;
        let (completed, result) = oneshot::channel();
        worker
            .preference_changes
            .try_send(PreferenceWrite::Group { change, completed })
            .ok()?;
        Some((sequence, result))
    }

    pub fn reconcile_status(&self) {
        if let Some(Some(worker)) = self.worker.get() {
            worker.commands.send(Command::ReconcileStatus).ok();
        }
    }

    pub fn diagnostics(&self) -> (Snapshot, usize) {
        (
            self.state.publication.borrow().snapshot,
            self.state.publication.receiver_count(),
        )
    }

    pub fn read<R: Send + 'static>(
        &self,
        read: impl FnOnce(&CatalogAccess) -> R + Send + 'static,
    ) -> Option<tokio::task::JoinHandle<R>> {
        let worker = self.worker.get()?.as_ref()?;
        let core = self.state.catalog.get()?.core().clone();
        Some(worker.runtime.spawn_blocking(move || read(&core)))
    }
}

#[derive(Clone, Copy)]
pub enum SourceSaveFailure {
    M3u,
    Epg,
    Unavailable,
}

pub fn refresh_summary(report: &RefreshReport) -> &'static str {
    match report.m3u() {
        RefreshOutcome::Failed { .. } => "The channel source couldn’t refresh.",
        _ if matches!(report.epg(), Some(RefreshOutcome::Failed { .. })) => {
            "The Programme Guide couldn’t refresh."
        }
        RefreshOutcome::Skipped {
            reason: RefreshSkipReason::Fresh,
            ..
        } => "The channel source was already fresh, so only the guide was refreshed.",
        RefreshOutcome::NotModified { .. } => {
            "The channel source has not changed since the last check."
        }
        _ if report.status().generation().is_none() => "No catalog is available yet.",
        _ => "The catalog is up to date.",
    }
}

impl State {
    async fn notify_schedule_changed(&self) {
        if let Some(listener) = self.schedule_changed.get().cloned() {
            tokio::task::spawn_blocking(move || listener()).await.ok();
        }
    }

    async fn open_catalog_headless(
        self: &Arc<Self>,
        data_dir: PathBuf,
        job_cancel: &BackgroundRefreshCancel,
    ) -> Option<Arc<InstalledCatalog>> {
        loop {
            if job_cancel.is_cancelled() {
                return None;
            }
            let wait_rx = {
                let mut state = self.open_state.lock().unwrap();
                match &*state {
                    OpenState::Ready => return self.catalog.get().cloned(),
                    OpenState::Opening { done, .. } => done.subscribe(),
                    OpenState::Uninitialized => {
                        let open_cancel = BackgroundRefreshCancel::new();
                        let (done_tx, done_rx) = watch::channel(OpenOutcome::Pending);
                        *state = OpenState::Opening {
                            foreground_requested: false,
                            cancel: open_cancel.clone(),
                            done: done_tx.clone(),
                        };
                        self.spawn_open_task(data_dir.clone(), open_cancel, done_tx);
                        done_rx
                    }
                }
            };
            let mut rx = wait_rx;
            let outcome = loop {
                let current = *rx.borrow();
                if current != OpenOutcome::Pending {
                    break Some(current);
                }
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            break Some(OpenOutcome::Failed);
                        }
                    }
                    _ = job_cancel.notified() => {
                        break None;
                    }
                }
            };
            match outcome {
                Some(OpenOutcome::Ready) => return self.catalog.get().cloned(),
                Some(OpenOutcome::Cancelled) if !job_cancel.is_cancelled() => continue,
                Some(OpenOutcome::Cancelled | OpenOutcome::Failed) => return None,
                Some(OpenOutcome::Pending) => unreachable!(),
                None => {
                    // Cancel the in-flight open only if foreground has not taken ownership.
                    let should_wait_drain = {
                        let state = self.open_state.lock().unwrap();
                        match &*state {
                            OpenState::Opening {
                                foreground_requested: false,
                                cancel,
                                ..
                            } => {
                                cancel.cancel();
                                true
                            }
                            _ => false,
                        }
                    };
                    if should_wait_drain {
                        while *rx.borrow() == OpenOutcome::Pending {
                            if rx.changed().await.is_err() {
                                break;
                            }
                        }
                    }
                    return None;
                }
            }
        }
    }

    async fn open_catalog_foreground(
        self: &Arc<Self>,
        data_dir: PathBuf,
    ) -> Option<Arc<InstalledCatalog>> {
        loop {
            let wait_rx = {
                let mut state = self.open_state.lock().unwrap();
                match &mut *state {
                    OpenState::Ready => return self.catalog.get().cloned(),
                    OpenState::Opening {
                        foreground_requested,
                        done,
                        ..
                    } => {
                        *foreground_requested = true;
                        done.subscribe()
                    }
                    OpenState::Uninitialized => {
                        let open_cancel = BackgroundRefreshCancel::new();
                        let (done_tx, done_rx) = watch::channel(OpenOutcome::Pending);
                        *state = OpenState::Opening {
                            foreground_requested: true,
                            cancel: open_cancel.clone(),
                            done: done_tx.clone(),
                        };
                        self.spawn_open_task(data_dir.clone(), open_cancel, done_tx);
                        done_rx
                    }
                }
            };
            let mut rx = wait_rx;
            let outcome = loop {
                let current = *rx.borrow();
                if current != OpenOutcome::Pending {
                    break current;
                }
                if rx.changed().await.is_err() {
                    break OpenOutcome::Failed;
                }
            };
            match outcome {
                OpenOutcome::Ready => return self.catalog.get().cloned(),
                OpenOutcome::Cancelled => {
                    // Cancellation had already won inside the blocking open before
                    // foreground arrived. Loop and retry non-cancellably.
                    continue;
                }
                OpenOutcome::Failed => return None,
                OpenOutcome::Pending => unreachable!(),
            }
        }
    }

    fn spawn_open_task(
        self: &Arc<Self>,
        data_dir: PathBuf,
        open_cancel: BackgroundRefreshCancel,
        done_tx: watch::Sender<OpenOutcome>,
    ) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            #[cfg(test)]
            {
                let hook = state.headless_open_hook.lock().unwrap().take();
                if let Some(hook) = hook {
                    tokio::task::spawn_blocking(move || hook()).await.ok();
                }
            }
            if open_cancel.is_cancelled() {
                let mut guard = state.open_state.lock().unwrap();
                *guard = OpenState::Uninitialized;
                drop(guard);
                done_tx.send_replace(OpenOutcome::Cancelled);
                return;
            }
            let prepared =
                tokio::task::spawn_blocking(move || InstalledCatalog::prepare(&data_dir)).await;
            let Ok(Ok(prepared)) = prepared else {
                // Reset to Uninitialized before notifying waiters so transient
                // failures do not permanently wedge subsequent retries or launches.
                let mut guard = state.open_state.lock().unwrap();
                *guard = OpenState::Uninitialized;
                drop(guard);
                done_tx.send_replace(OpenOutcome::Failed);
                return;
            };
            match prepared.finish_open_cancellable(&open_cancel).await {
                Ok(Some(catalog)) => {
                    state.catalog.set(catalog).ok();
                    let mut guard = state.open_state.lock().unwrap();
                    *guard = OpenState::Ready;
                    drop(guard);
                    done_tx.send_replace(OpenOutcome::Ready);
                }
                Ok(None) => {
                    // Cancelled cleanly: instance lock is dropped, reset to Uninitialized
                    // so a subsequent job or foreground Activity opens cleanly.
                    let mut guard = state.open_state.lock().unwrap();
                    *guard = OpenState::Uninitialized;
                    drop(guard);
                    done_tx.send_replace(OpenOutcome::Cancelled);
                }
                Err(_) => {
                    let mut guard = state.open_state.lock().unwrap();
                    *guard = OpenState::Uninitialized;
                    drop(guard);
                    done_tx.send_replace(OpenOutcome::Failed);
                }
            }
        });
    }

    async fn run_foreground(
        self: Arc<Self>,
        data_dir: PathBuf,
        mut commands: mpsc::UnboundedReceiver<Command>,
        preference_updates: mpsc::Receiver<PreferenceWrite>,
    ) {
        let Some(catalog) = self.open_catalog_foreground(data_dir).await else {
            self.startup_failed();
            return;
        };
        #[cfg(test)]
        self.foreground_attach_count.fetch_add(1, Ordering::SeqCst);
        catalog.load_guide_preferences().await.ok();
        self.publish_variant_preferences(&catalog);
        let mut signals = None;
        if let Some(host) = self.playback.as_deref()
            && let Some((runner, viewings)) = host.start(&catalog)
        {
            self.runner.set(runner).ok();
            signals = viewings;
        }
        tokio::spawn(Arc::clone(&self).write_preferences(Arc::clone(&catalog), preference_updates));
        let core = catalog.core();
        let mut events = core.subscribe();
        self.publish_status(catalog.status(), false);
        // Watch History loads only after the status is out, so it never
        // delays the first Guide frame.
        let recorded = Arc::clone(&catalog);
        #[cfg(test)]
        let recorder_done = self.watch_history_done.lock().unwrap().take();
        tokio::spawn(async move {
            let outcome = record_watch_history(recorded, signals, WatchPolicy::STANDARD).await;
            if let Err(error) = outcome {
                // Logged here because Android's log filter passes this crate
                // and not the recorder's. Every message of the error is fixed
                // text, so it names no Channel and no file.
                log::warn!("Watch History recording is off for this run: {error}");
            }
            #[cfg(test)]
            if let Some(done) = recorder_done {
                done.send(outcome).ok();
            }
        });
        // The Hub is decided before Watch History is forwarded, so no
        // clear can be confirmed before its guard can be taken.
        self.start_hub(&catalog);
        let mut history = catalog.subscribe_watch_history();
        let forwarded = Arc::clone(&self);
        tokio::spawn(async move {
            loop {
                let state = history.borrow_and_update().clone();
                forwarded.watch_history.send_replace(state);
                if history.changed().await.is_err() {
                    break;
                }
            }
        });
        // Follows load here only, after the status, and never on the
        // headless refresh.
        let mut follows = catalog.subscribe_follows();
        let (forwarded, loaded) = (Arc::clone(&self), Arc::clone(&catalog));
        tokio::spawn(async move {
            if loaded.load_follows().await.is_err() {
                log::warn!("Follows are off for this run");
            }
        });
        let source = Arc::clone(&catalog);
        tokio::spawn(async move {
            loop {
                follows.mark_unchanged();
                forwarded.forward_follows(&source);
                if follows.changed().await.is_err() {
                    break;
                }
            }
        });

        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::HostActive { id, active }) => {
                        self.close_history_if_last_host_stops(id, active);
                        if let Some(runner) = self.runner.get() {
                            if let Some(playback) = self.playback.as_deref() {
                                playback.host_active(id, active);
                            }
                            runner.host_visibility(id, active).await.ok();
                        }
                        self.publish_host(core, id, active);
                    }
                    Some(Command::HostDestroyed { id, finishing }) => {
                        self.close_history_if_last_host_stops(id, false);
                        if let Some(runner) = self.runner.get() {
                            runner.commands().send(TvPlaybackCommand::HostDestroyed { host: id, finishing }).await.ok();
                        }
                        self.publish_host(core, id, false);
                    }
                    Some(Command::ReconcileStatus) => self.publish_status(core.status(), true),
                    Some(Command::ClearWatchHistory { completed, received }) => {
                        self.clear_watch_history(&catalog, completed, received);
                    }
                    Some(Command::SetFollow { target, want, completed }) => {
                        let (state, catalog) = (Arc::clone(&self), Arc::clone(&catalog));
                        tokio::spawn(async move {
                            state.set_follow(&catalog, target, want, |outcome| {
                                completed.send(outcome).ok();
                            }).await;
                        });
                    }
                    #[cfg(feature = "fixture")]
                    Some(Command::Seed { m3u, epg, completed }) => self.seed_fixture(&catalog, m3u, epg, completed),
                    #[cfg(feature = "fixture")]
                    Some(Command::CheckHttps(url)) => self.check_https(url),
                    None => break,
                },
                event = events.recv() => match event {
                    // The event can be queued behind a reconciliation or resume that
                    // already published newer state. Read the latest status here.
                    Some(CoreEvent::CatalogStatusChanged { .. }) => self.publish_status(core.status(), false),
                    Some(_) => {}
                    None => break,
                }
            }
        }
    }

    /// Reads the Hub settings, and checks a saved Hub once, a while after
    /// the first frame and the first catalog generation, so the check never
    /// competes with the first frames, the first tune or the first refresh.
    /// Without a saved Hub nothing waits. The Hub's requests run on its own
    /// runtime.
    fn start_hub(self: &Arc<Self>, catalog: &Arc<InstalledCatalog>) {
        // Its worker holds the catalog, so it runs on the catalog's runtime,
        // which this runs on, and ends with it.
        let catalog_runtime = tokio::runtime::Handle::current();
        let hub = match (self.start_hub)(
            Arc::clone(catalog),
            self.hub_state.clone(),
            &catalog_runtime,
        ) {
            Ok(hub) => hub,
            Err(no_hub) => {
                log::warn!("The Hub connection is unavailable for this run.");
                // As when the settings cannot be read: the sheet offers a
                // Hub, and a Save says it could not save.
                self.hub_state.send_replace(HubState::OFF);
                self.hub.set(Err(no_hub)).ok();
                return;
            }
        };
        // No host has been taken in yet: commands are first taken after
        // this. Told now all the same, so the Hub starts from the record.
        hub.hosts_active(self.publication.borrow().snapshot.active);
        if self.hub.set(Ok(hub)).is_err() {
            return;
        }
        let state = Arc::clone(self);
        let mut read = self.hub_state.subscribe();
        let (presented, generated) = (self.first_frame(), self.first_generation());
        tokio::spawn(async move {
            let saved = async {
                let read = read.wait_for(|hub| !matches!(hub.setup(), HubSetup::Loading));
                read.await.is_ok_and(|hub| hub.saved().is_some())
            };
            if start_up_check_due(saved, presented, generated).await
                && let Some(hub) = state.hub()
            {
                hub.check_at_start_up();
            }
        });
        // The history and Follows drivers wait for the same two, so no
        // upload pass, read or round of Follows competes with the first
        // frames, the first tune or the first refresh, and each pauses while
        // no host window is active.
        let ready = || {
            let (presented, generated) = (self.first_frame(), self.first_generation());
            async move {
                let (presented, generated) = tokio::join!(presented, generated);
                presented && generated
            }
        };
        if let Some(hub) = self.hub() {
            tokio::spawn(hub.history_driver(ready()));
            tokio::spawn(hub.follows_driver(ready()));
        }
    }

    /// Resolves true once a Guide surface has drawn its first frame.
    fn first_frame(&self) -> impl Future<Output = bool> + Send + 'static {
        let mut presented = self.presented.subscribe();
        async move { presented.wait_for(|presented| *presented).await.is_ok() }
    }

    /// Resolves true once the first catalog generation exists.
    fn first_generation(&self) -> impl Future<Output = bool> + Send + 'static {
        let mut generated = self.generated.subscribe();
        async move { generated.wait_for(|generated| *generated).await.is_ok() }
    }

    /// Queues the clear behind the viewing signals already sent, and awaits
    /// it off the foreground loop. Without a running recorder, the catalog
    /// clears it directly.
    fn clear_watch_history(
        &self,
        catalog: &Arc<InstalledCatalog>,
        completed: oneshot::Sender<bool>,
        received: ReceivedForgotten,
    ) {
        let through_recorder = self.runner.get().map(TvPlaybackRunner::clear_watch_history);
        // What was received through the Hub is forgotten beside the local
        // history, in no promised order, by a writer that never waits for
        // the network; the clear succeeds only when both are cleared. The
        // clear holds until it is.
        let catalog = Arc::clone(catalog);
        tokio::spawn(async move {
            let handled = match through_recorder {
                Some(cleared) => cleared.await,
                None => None,
            };
            let cleared = match handled {
                Some(cleared) => cleared,
                None => catalog.clear_watch_history().await,
            };
            let received = received.await;
            completed.send(cleared.is_ok() && received).ok();
        });
    }

    fn publish_variant_preferences(&self, catalog: &InstalledCatalog) {
        let preferences = catalog.guide_preferences();
        self.variant_preferences
            .send_replace(Arc::new(VariantPreferences::from_normalized(
                preferences.variant_choices(),
            )));
    }

    async fn write_preferences(
        self: Arc<Self>,
        catalog: Arc<InstalledCatalog>,
        mut requests: mpsc::Receiver<PreferenceWrite>,
    ) {
        while let Some(request) = requests.recv().await {
            match request {
                PreferenceWrite::Backdrop { choice, completed } => {
                    let saved = catalog
                        .update_guide_preferences(
                            sparrow_installed_catalog::GuidePreferenceWrite::SetBackdrop(choice),
                        )
                        .await
                        .is_ok();
                    completed.send(saved).ok();
                }
                PreferenceWrite::SetAmbientLight { enabled, completed } => {
                    let saved = catalog
                        .update_guide_preferences(
                            sparrow_installed_catalog::GuidePreferenceWrite::SetAmbientLight {
                                enabled,
                            },
                        )
                        .await
                        .is_ok();
                    completed.send(saved).ok();
                }
                PreferenceWrite::Group { change, completed } => {
                    let saved = catalog.update_guide_preferences(vec![change]).await.is_ok();
                    completed.send(saved).ok();
                }
                PreferenceWrite::Variant { change, completed } => {
                    let saved = catalog.update_guide_preferences(vec![change]).await.is_ok();
                    self.publish_variant_preferences(&catalog);
                    completed.send(saved).ok();
                }
            }
        }
    }

    /// The Hub, once started.
    fn hub(&self) -> Option<&Hub> {
        self.hub.get()?.as_ref().ok()
    }

    /// When the last host stops, the Hub is told first: before playback's
    /// teardown is awaited and before no host is published, so no batch
    /// or page is admitted in between. This loop is the only writer of the hosts,
    /// so what it reads here is what [`Self::publish_host`] then changes.
    fn close_history_if_last_host_stops(&self, id: u64, active: bool) {
        let stopping = self.publication.borrow().last_host_stopping(id, active);
        if stopping && let Some(hub) = self.hub() {
            hub.hosts_active(false);
        }
    }

    fn publish_host(&self, core: &CatalogAccess, id: u64, active: bool) {
        let mut first_started = false;
        self.publication.send_if_modified(|state| {
            let was_active = state.snapshot.active;
            if active == state.active_hosts.contains_key(&id) {
                return false;
            }
            if active {
                state.next_activation = state.next_activation.wrapping_add(1);
                state.active_hosts.insert(id, state.next_activation);
            } else {
                state.active_hosts.remove(&id);
            }
            // An older Activity may stop after its replacement has already started.
            state.snapshot.active = !state.active_hosts.is_empty();
            first_started = state.snapshot.active && !was_active;
            if state.snapshot.active != was_active && self.runner.get().is_none() {
                let signal = if state.snapshot.active {
                    LifecycleSignal::Resumed
                } else {
                    LifecycleSignal::Suspended
                };
                core.report_lifecycle(signal);
            }
            if active {
                state.set_status(core.status(), false);
            }
            true
        });
        // A first host is told after it is published, once the lock is
        // released; the last one stopping was told before anything else.
        if first_started && let Some(hub) = self.hub() {
            hub.hosts_active(true);
        }
    }

    fn modify_snapshot(&self, update: impl FnOnce(&mut Snapshot)) {
        self.publication.send_if_modified(|state| {
            let previous = state.snapshot;
            update(&mut state.snapshot);
            state.snapshot != previous
        });
    }

    /// Makes a Follow edit, publishes its outcome, then answers it with
    /// `answer`: whichever of the two the surface sees first, the answer
    /// finds the outcome published.
    async fn set_follow(
        &self,
        catalog: &Arc<InstalledCatalog>,
        target: FollowTarget,
        want: FollowState,
        answer: impl FnOnce(Result<Durability, FollowsError>),
    ) {
        let outcome = catalog.set_follow(target, want, Utc::now()).await;
        self.forward_follows(catalog);
        answer(outcome);
    }

    /// Publishes the installed catalog's Follows as they are now. Each
    /// call reads them inside the send, so two callers cannot publish them
    /// out of order, and the same list is not published twice.
    fn forward_follows(&self, catalog: &InstalledCatalog) {
        self.follows.send_if_modified(|published| {
            let current = catalog.published_follows();
            let changed = *published != current;
            *published = current;
            changed
        });
    }

    fn startup_failed(&self) {
        log::warn!("Channel Catalog startup failed");
        self.modify_snapshot(|state| state.phase = Phase::StartupFailed);
    }

    fn publish_status(&self, status: CatalogStatus, reconcile: bool) {
        if status.generation().is_some() {
            self.generated.send_replace(true);
        }
        self.publication
            .send_if_modified(|state| state.set_status(status, reconcile));
    }

    #[cfg(feature = "fixture")]
    fn seed_fixture(
        self: &Arc<Self>,
        catalog: &Arc<InstalledCatalog>,
        m3u: String,
        epg: String,
        completed: oneshot::Sender<bool>,
    ) {
        if self.publication.borrow().snapshot.seed == FixtureSeed::Running {
            return;
        }
        self.modify_snapshot(|state| state.seed = FixtureSeed::Running);
        let catalog = Arc::clone(catalog);
        let state = Arc::clone(self);
        tokio::spawn(async move {
            let update = SourceConfigurationUpdate::parse(m3u, Some(epg));
            let ready = match update {
                Ok(update) => match catalog.replace_configuration(update).await {
                    Ok(status) => {
                        state.notify_schedule_changed().await;
                        fixture_ready(&status)
                    }
                    Err(_) => false,
                },
                Err(_) => false,
            };
            state.modify_snapshot(|state| {
                state.seed = if ready {
                    FixtureSeed::Complete
                } else {
                    FixtureSeed::Failed
                };
            });
            completed.send(ready).ok();
        });
    }

    #[cfg(feature = "fixture")]
    fn check_https(self: &Arc<Self>, url: String) {
        if self.publication.borrow().snapshot.https == HttpsProbe::Running {
            return;
        }
        self.modify_snapshot(|state| state.https = HttpsProbe::Running);
        let state = Arc::clone(self);
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .build();
            let verified = match client {
                Ok(client) => client.head(url).send().await.is_ok(),
                Err(_) => false,
            };
            state.modify_snapshot(|state| {
                state.https = if verified {
                    HttpsProbe::Verified
                } else {
                    HttpsProbe::Failed
                };
            });
        });
    }
}

#[cfg(feature = "fixture")]
fn fixture_ready(status: &CatalogStatus) -> bool {
    status.generation().is_some()
        && matches!(
            status.epg(),
            Some(
                SourceState::Fresh { .. }
                    | SourceState::Stale { .. }
                    | SourceState::Refreshing {
                        validated_at: Some(_),
                        ..
                    }
                    | SourceState::Deferred {
                        validated_at: Some(_),
                        ..
                    }
                    | SourceState::Failed {
                        validated_at: Some(_),
                        ..
                    }
            )
        )
}

/// Whether the start-up check may run, decided once. Without a Hub saved when
/// the settings are read there is nothing to check, and no clock starts. With
/// one it starts when the Guide has drawn its first frame and the first catalog
/// generation exists, both: a generation read from the cache does not start it
/// before the window has drawn.
async fn start_up_check_due(
    saved: impl Future<Output = bool>,
    presented: impl Future<Output = bool>,
    generated: impl Future<Output = bool>,
) -> bool {
    if !saved.await {
        return false;
    }
    let (presented, generated) = tokio::join!(presented, generated);
    if !(presented && generated) {
        return false;
    }
    tokio::time::sleep(HUB_CHECK_AFTER_FIRST_GENERATION).await;
    true
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Condvar, Mutex, atomic::Ordering},
        time::Duration,
    };

    use std::os::unix::fs::PermissionsExt as _;

    use sparrow_core::ReceivedViewing;
    use sparrow_core::{BackgroundRefreshCancel, BackgroundRefreshResult};
    use sparrow_hub_client::NoHub;
    use sparrow_installed_catalog::{
        HubCursor, HubReceived, InstalledCatalog, ReceivedFile, ReceivedViewings, SharingId,
    };
    use tempfile::TempDir;

    use super::{
        Catalog, HUB_CHECK_AFTER_FIRST_GENERATION, Phase, ScheduleIntent, start_up_check_due,
    };

    /// The start-up check of a saved Hub starts its clock at the later of the
    /// first frame and the first generation, and is decided once.
    #[tokio::test(start_paused = true)]
    async fn the_start_up_check_waits_for_the_first_frame_and_a_generation() {
        let (frame, mut presented) = tokio::sync::watch::channel(false);
        let (generation, mut generated) = tokio::sync::watch::channel(0_u32);
        let due = tokio::spawn(async move {
            start_up_check_due(
                std::future::ready(true),
                async { presented.wait_for(|drawn| *drawn).await.is_ok() },
                async { generated.wait_for(|count| *count > 0).await.is_ok() },
            )
            .await
        });

        // A generation from the cache, long before the window draws.
        generation.send_replace(1);
        tokio::time::sleep(HUB_CHECK_AFTER_FIRST_GENERATION * 3).await;
        assert!(!due.is_finished(), "a generation alone starts no clock");

        frame.send_replace(true);
        let drawn = tokio::time::Instant::now();
        tokio::time::sleep(HUB_CHECK_AFTER_FIRST_GENERATION / 2).await;
        generation.send_replace(2);
        assert!(!due.is_finished(), "not before the wait");
        assert!(due.await.unwrap());
        assert_eq!(drawn.elapsed(), HUB_CHECK_AFTER_FIRST_GENERATION);

        // A frame alone starts no clock either, and a run that ends first
        // never checks.
        let (frame, mut presented) = tokio::sync::watch::channel(true);
        let (generation, mut generated) = tokio::sync::watch::channel(0_u32);
        let due = tokio::spawn(async move {
            start_up_check_due(
                std::future::ready(true),
                async { presented.wait_for(|drawn| *drawn).await.is_ok() },
                async { generated.wait_for(|count| *count > 0).await.is_ok() },
            )
            .await
        });
        tokio::time::sleep(HUB_CHECK_AFTER_FIRST_GENERATION * 3).await;
        assert!(!due.is_finished(), "a frame alone starts no clock");
        drop(generation);
        assert!(!due.await.unwrap());
        drop(frame);
    }

    /// With no Hub saved, nothing is left to wake the app for.
    #[tokio::test(start_paused = true)]
    async fn without_a_saved_hub_no_start_up_check_waits() {
        let started = tokio::time::Instant::now();
        let ready = || std::future::ready(true);
        let due = start_up_check_due(std::future::ready(false), ready(), ready());
        assert!(!due.await);
        assert!(started.elapsed().is_zero());
    }

    #[test]
    fn headless_open_does_not_activate_foreground_automation_until_foreground_start() {
        let dir = TempDir::new().unwrap();
        let catalog = Catalog::new(None);
        let result = catalog
            .run_background_refresh(dir.path().to_path_buf(), BackgroundRefreshCancel::new());
        assert_eq!(result, BackgroundRefreshResult::NotConfigured);
        assert_eq!(
            catalog.state.foreground_attach_count.load(Ordering::SeqCst),
            0,
            "headless background refresh must not run foreground attachment"
        );
        assert!(matches!(
            catalog.schedule_intent(),
            ScheduleIntent::Unconfigured { .. }
        ));

        // Now foreground Activity attaches and runs foreground attachment once.
        catalog.start(dir.path().to_path_buf());
        catalog.start(dir.path().to_path_buf());
        catalog.set_active(1, true);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !catalog.diagnostics().0.active {
            assert!(
                std::time::Instant::now() < deadline,
                "foreground attachment timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            catalog.state.foreground_attach_count.load(Ordering::SeqCst),
            1
        );
        assert_eq!(catalog.diagnostics().0.phase, Phase::Unconfigured);
    }

    /// The worker's handler answers an edit only once its outcome is
    /// published. This catalog was never started, so nothing else
    /// publishes Follows meanwhile.
    #[test]
    fn a_follow_edit_is_answered_only_once_its_outcome_is_published() {
        use sparrow_core::{FollowState, FollowTarget, FollowText};
        use sparrow_installed_catalog::{Durability, FollowsState};

        let dir = TempDir::new().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let catalog = Catalog::new(None);
        let seen = runtime.block_on(async {
            let installed = Arc::new(
                InstalledCatalog::prepare(dir.path())
                    .unwrap()
                    .finish_open()
                    .await
                    .unwrap(),
            );
            installed.load_follows().await.unwrap();
            assert_eq!(catalog.published_follows().state, FollowsState::Loading);
            let alpha = FollowTarget::Team(FollowText::stored("Alpha FC").unwrap());
            let mut seen = None;
            (catalog.state)
                .set_follow(&installed, alpha, FollowState::Active, |outcome| {
                    seen = Some((outcome, catalog.published_follows().state));
                })
                .await;
            seen
        });
        let Some((Ok(Durability::Durable), FollowsState::Ready(published))) = seen else {
            panic!("answered before the outcome was published: {seen:?}");
        };
        assert_eq!(published.active_teams().collect::<Vec<_>>(), ["alpha fc"]);
    }

    /// Follows load on the foreground path only, and an edit sent through
    /// the worker lands and is published.
    #[test]
    fn follows_load_in_the_foreground_and_an_edit_through_the_worker_lands() {
        use std::{fs, os::unix::fs::PermissionsExt};

        use sparrow_core::{FollowState, FollowTarget, FollowText};
        use sparrow_installed_catalog::{Durability, FollowsState};

        let dir = TempDir::new().unwrap();
        let private = dir.path().join("private-v1");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        let file = private.join("follows-v1.json");
        let corrupt = b"{\"version\":1,\"follows\":[";
        fs::write(&file, corrupt).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();

        let headless = Catalog::new(None);
        let result = headless
            .run_background_refresh(dir.path().to_path_buf(), BackgroundRefreshCancel::new());
        assert_eq!(result, BackgroundRefreshResult::NotConfigured);
        assert_eq!(headless.published_follows().state, FollowsState::Loading);
        let installed = headless.state.catalog.get().unwrap();
        assert_eq!(
            installed.published_follows().state,
            FollowsState::Loading,
            "never opened"
        );
        drop(headless);
        fs::remove_file(&file).unwrap();

        let catalog = Catalog::new(None);
        let mut follows = catalog.follows();
        catalog.start(dir.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ready = follows.wait_for(|published| matches!(published.state, FollowsState::Ready(_)));
        runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(10), ready).await })
            .expect("Follows load in time")
            .unwrap();
        let alpha = FollowTarget::Team(FollowText::stored("Alpha FC").unwrap());
        let reply = catalog
            .set_follow(alpha.clone(), FollowState::Active)
            .unwrap();
        let outcome = runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(10), reply).await })
            .expect("the edit is answered in time")
            .unwrap();
        assert_eq!(outcome, Ok(Durability::Durable));
        let FollowsState::Ready(published) = catalog.published_follows().state else {
            panic!("Follows are ready");
        };
        assert_eq!(published.active_teams().collect::<Vec<_>>(), ["alpha fc"]);
        assert!(file.exists());
    }

    #[test]
    fn only_the_foreground_path_settles_a_leftover_watch_checkpoint() {
        use std::{fs, os::unix::fs::PermissionsExt};

        let dir = TempDir::new().unwrap();
        let private = dir.path().join("private-v1");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        let checkpoint = private.join("watch-open-v1.json");
        let history = private.join("watch-history-v1.json");
        let seeded = br#"{"version":1,"viewing":{"id":"6f1c1a7e-3b2d-4c5e-9f8a-0b1c2d3e4f50","startedAt":"2026-12-05T19:40:00.000Z","endedAt":"2026-12-05T19:50:00.000Z","watchedSeconds":600,"channelName":"Fjord Sport","group":"Fjordline"}}"#;
        fs::write(&checkpoint, seeded).unwrap();
        fs::set_permissions(&checkpoint, fs::Permissions::from_mode(0o600)).unwrap();

        let catalog = Catalog::new(None);
        let result = catalog
            .run_background_refresh(dir.path().to_path_buf(), BackgroundRefreshCancel::new());
        assert_eq!(result, BackgroundRefreshResult::NotConfigured);
        assert_eq!(fs::read(&checkpoint).unwrap(), seeded);
        assert!(!history.exists());

        // Without a playback host, the recorder only loads, then ends.
        let (done, recorded) = std::sync::mpsc::channel();
        *catalog.state.watch_history_done.lock().unwrap() = Some(done);
        catalog.start(dir.path().to_path_buf());
        assert_eq!(
            recorded.recv_timeout(Duration::from_secs(10)).unwrap(),
            Ok(()),
            "the foreground path runs the recorder"
        );
        assert!(!checkpoint.exists());
        assert!(history.exists());
        let installed = catalog.state.catalog.get().unwrap();
        let promoted = installed.watch_history();
        assert_eq!(promoted.records().len(), 1, "promoted exactly once");
        assert_eq!(
            promoted.records()[0].id().as_str(),
            "6f1c1a7e-3b2d-4c5e-9f8a-0b1c2d3e4f50"
        );
    }

    /// Through the recorder, the clear forgets the open viewing, so the stop
    /// after it closes nothing. Through the store, the stop would record it.
    #[test]
    fn a_clear_goes_through_the_running_recorder() {
        use std::io::{Read, Write};

        use sparrow_core::{ChannelQuery, PageLimit, PageRequest};
        use sparrow_installed_catalog::{
            InstalledCatalog, SourceConfigurationUpdate, WatchHistoryState,
        };
        use sparrow_installed_playback::{tv::TvPlaybackRunner, watch_history::ViewingSignals};

        use crate::PlaybackHost;

        struct Recording(Mutex<Option<(TvPlaybackRunner, ViewingSignals)>>);
        impl PlaybackHost for Recording {
            fn start(
                &self,
                _: &InstalledCatalog,
            ) -> Option<(TvPlaybackRunner, Option<ViewingSignals>)> {
                let (runner, signals) = self.0.lock().unwrap().take()?;
                Some((runner, Some(signals)))
            }
        }
        const DEADLINE: Duration = Duration::from_secs(10);

        let dir = TempDir::new().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let location = format!("http://{}/catalog.m3u", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let m3u = "#EXTM3U\n#EXTINF:-1 group-title=\"XYZ SE\",Alpha FC\nhttp://media.fixture.invalid/alpha\n";
            let (mut stream, _) = listener.accept().unwrap();
            assert!(stream.read(&mut [0; 1024]).unwrap() > 0);
            let length = m3u.len();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{m3u}"
            )
            .unwrap();
        });
        // Its own runtime, dropped with every task holding the catalog.
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let seeded = InstalledCatalog::prepare(dir.path())
                .unwrap()
                .finish_open()
                .await;
            let update = SourceConfigurationUpdate::parse(location, None).unwrap();
            seeded.unwrap().replace_configuration(update).await.unwrap();
        });
        server.join().unwrap();

        let (runner, signals, feed) = TvPlaybackRunner::recording_without_owner();
        let catalog = Catalog::new(Some(Arc::new(Recording(Mutex::new(Some((
            runner, signals,
        )))))));
        let mut history = catalog.watch_history();
        catalog.start(dir.path().to_path_buf());
        let runtime = catalog.runtime().unwrap();
        let ready = history.wait_for(|state| matches!(state, WatchHistoryState::Ready(_)));
        let ready = runtime.block_on(async { tokio::time::timeout(DEADLINE, ready).await });
        assert!(ready.unwrap().is_ok(), "Watch History loads");
        let installed = catalog.state.catalog.get().unwrap();
        let first = PageRequest::first(PageLimit::new(1).unwrap());
        let channels = installed
            .core()
            .list_channels(ChannelQuery::all(first))
            .unwrap();

        feed.picture_confirmed(channels.items()[0].id().clone(), Duration::from_secs(120));
        let cleared = catalog.clear_watch_history().unwrap();
        let cleared = runtime.block_on(async { tokio::time::timeout(DEADLINE, cleared).await });
        assert_eq!(cleared.unwrap(), Ok(true));
        feed.session_ended();
        let flushed = catalog.runner().unwrap().flush_watch_history();
        let flushed = runtime.block_on(async { tokio::time::timeout(DEADLINE, flushed).await });
        flushed.unwrap();
        assert!(installed.watch_history().records().is_empty());
    }

    /// A clear takes the Hub's guard at its press, so the Hub is decided
    /// before Watch History, which the Clear control waits for, is
    /// forwarded.
    #[test]
    fn the_hub_is_decided_before_watch_history_is_forwarded() {
        const DEADLINE: Duration = Duration::from_secs(60);
        let dir = TempDir::new().unwrap();
        let catalog = Catalog::new(None);
        let mut history = catalog.watch_history();
        catalog.start(dir.path().to_path_buf());
        let runtime = catalog.runtime().unwrap();
        let ready = history.wait_for(|state| {
            let ready = matches!(
                state,
                sparrow_installed_catalog::WatchHistoryState::Ready(_)
            );
            assert!(
                !ready || catalog.state.hub.get().is_some(),
                "Watch History forwarded before the Hub was decided"
            );
            ready
        });
        let ready = runtime.block_on(async { tokio::time::timeout(DEADLINE, ready).await });
        assert!(ready.unwrap().is_ok(), "Watch History loads");
        let cleared = catalog.clear_watch_history().expect("the Hub is decided");
        let cleared = runtime.block_on(async { tokio::time::timeout(DEADLINE, cleared).await });
        assert_eq!(cleared.unwrap(), Ok(true));
    }

    /// With no Hub in a run, nothing owns what an earlier run received
    /// through it: a Clear forgets its viewings itself and keeps its
    /// consent and where reading stands, as a Hub's clear would, so they
    /// are not read again. It succeeds only once that is on disk, removes a
    /// file it cannot use, and fails while one it cannot read stays. On a
    /// device that never had one it clears as ever.
    #[test]
    fn a_clear_with_no_hub_forgets_what_an_earlier_run_received() {
        const DEADLINE: Duration = Duration::from_secs(60);
        let cursor = HubCursor::parse("c7").unwrap();
        for (case, seeded) in [
            ("none", None),
            ("kept", Some(0o600)),
            ("not private", Some(0o644)),
            ("unusable", Some(0)),
        ] {
            let dir = TempDir::new().unwrap();
            let file = dir.path().join("private-v1").join("hub-received-v1.json");
            let sharing = SharingId::random();
            if let Some(mode) = seeded {
                tokio::runtime::Runtime::new().unwrap().block_on(async {
                    let seeded = InstalledCatalog::prepare(dir.path())
                        .unwrap()
                        .finish_open()
                        .await
                        .unwrap();
                    let record = serde_json::json!({
                        "id": "4d1c0c4e-6f3a-4b8e-9a51-2f0e7c3b9d10",
                        "deviceId": "other-device",
                        "startedAt": "2026-12-06T18:00:00.000Z",
                        "endedAt": "2026-12-06T18:30:00.000Z",
                        "watchedSeconds": 1_200,
                        "channelName": "Coral Sound",
                        "group": "XYZ SE",
                    });
                    let mut viewings = ReceivedViewings::default();
                    viewings.keep(Some(
                        ReceivedViewing::from_page(&record.to_string(), "this-device")
                            .expect("a viewing to seed"),
                    ));
                    let received =
                        HubReceived::new(sharing.clone(), Some(cursor.clone()), viewings);
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "what an earlier run received is seeded before the app starts"
                    )]
                    let saved = seeded.save_hub_received(received).await;
                    assert!(saved.is_ok());
                    #[expect(clippy::disallowed_methods, reason = "the test reads what it seeded")]
                    let seeded = seeded.load_hub_received().await;
                    let Ok(ReceivedFile::Kept(seeded)) = seeded else {
                        panic!("{case}: seeded");
                    };
                    assert_eq!(
                        seeded.into_parts().1.shared().len(),
                        1,
                        "{case}: one viewing"
                    );
                });
                if mode == 0 {
                    std::fs::write(&file, b"{\"version\":1,").unwrap();
                } else {
                    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
                }
            }
            let catalog =
                Catalog::starting_hub(None, |catalog, _, _| Err(NoHub::for_tests(catalog)));
            let mut history = catalog.watch_history();
            catalog.start(dir.path().to_path_buf());
            let runtime = catalog.runtime().unwrap();
            let ready = history.wait_for(|state| {
                matches!(
                    state,
                    sparrow_installed_catalog::WatchHistoryState::Ready(_)
                )
            });
            let ready = runtime.block_on(async { tokio::time::timeout(DEADLINE, ready).await });
            assert!(ready.unwrap().is_ok(), "Watch History loads");
            assert!(catalog.hub().is_none(), "no Hub in this run");
            let cleared = catalog.clear_watch_history().expect("the Hub is decided");
            let cleared = runtime.block_on(async { tokio::time::timeout(DEADLINE, cleared).await });
            let readable = seeded != Some(0o644);
            assert_eq!(cleared.unwrap(), Ok(readable), "{case}");
            if seeded == Some(0o600) {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the test reads what the clear left on disk"
                )]
                let left =
                    runtime.block_on(catalog.state.catalog.get().unwrap().load_hub_received());
                let Ok(ReceivedFile::Kept(left)) = left else {
                    panic!("{case}: the file stays");
                };
                assert_eq!(left.sharing(), &sharing, "{case}: its consent stays");
                let (after, viewings) = left.into_parts();
                assert_eq!(
                    after,
                    Some(cursor.clone()),
                    "{case}: where reading stands stays"
                );
                assert!(viewings.is_empty(), "{case}: none of its viewings");
            } else {
                assert_eq!(file.exists(), !readable, "{case}");
            }
        }
    }

    /// Uploads run only while some host window is active: the snapshot the
    /// Hub is told from says so as hosts come and go, an older host
    /// stopping after its replacement started included, and only the last
    /// one going is the last host stopping.
    #[test]
    fn uploads_follow_whether_any_host_is_active() {
        const DEADLINE: Duration = Duration::from_secs(5);
        let dir = TempDir::new().unwrap();
        let catalog = Catalog::new(None);
        let mut publication = catalog.subscribe();
        catalog.start(dir.path().to_path_buf());
        let runtime = catalog.runtime().unwrap();
        // Whether a host is active once `active` are and `idle` are not,
        // and whether each of `active` stopping would be the last.
        let mut hosts = |active: &[u64], idle: &[u64]| {
            runtime.block_on(async {
                let settled = publication.wait_for(|publication| {
                    active
                        .iter()
                        .all(|host| publication.activation(*host).is_some())
                        && idle
                            .iter()
                            .all(|host| publication.activation(*host).is_none())
                });
                tokio::time::timeout(DEADLINE, settled)
                    .await
                    .unwrap()
                    .unwrap();
            });
            let publication = publication.borrow();
            let last = (active.iter())
                .map(|host| publication.last_host_stopping(*host, false))
                .collect::<Vec<_>>();
            (publication.snapshot.active, last)
        };
        assert_eq!(hosts(&[], &[1, 2]), (false, vec![]), "none at start");
        catalog.set_active(1, true);
        assert_eq!(hosts(&[1], &[]), (true, vec![true]));
        catalog.set_active(2, true);
        assert_eq!(hosts(&[1, 2], &[]), (true, vec![false, false]), "two");
        catalog.set_active(1, false);
        assert_eq!(
            hosts(&[2], &[1]),
            (true, vec![true]),
            "the replacement is active, and the last"
        );
        catalog.host_destroyed(2, false);
        assert_eq!(hosts(&[], &[1, 2]), (false, vec![]), "the last host went");
        catalog.set_active(2, true);
        assert_eq!(hosts(&[2], &[]), (true, vec![true]), "and came back");
    }

    #[test]
    fn foreground_start_after_headless_open_cancellation_retries_attaches_once_and_processes_command()
     {
        let dir = TempDir::new().unwrap();
        let catalog = Arc::new(Catalog::new(None));
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        {
            let gate = Arc::clone(&gate);
            *catalog.state.headless_open_hook.lock().unwrap() = Some(Arc::new(move || {
                let (lock, cvar) = &*gate;
                let mut guard = lock.lock().unwrap();
                guard.0 = true;
                cvar.notify_all();
                while !guard.1 {
                    guard = cvar.wait(guard).unwrap();
                }
            }));
        }

        let cancel = BackgroundRefreshCancel::new();
        let bg_catalog = Arc::clone(&catalog);
        let bg_dir = dir.path().to_path_buf();
        let bg_cancel = cancel.clone();
        let bg_thread =
            std::thread::spawn(move || bg_catalog.run_background_refresh(bg_dir, bg_cancel));

        // Wait until headless open is stalled on the blocking pool.
        {
            let (lock, cvar) = &*gate;
            let mut guard = lock.lock().unwrap();
            while !guard.0 {
                guard = cvar.wait(guard).unwrap();
            }
        }

        // Cancel wins FIRST while headless open is stalled, then foreground attaches!
        cancel.cancel();
        std::thread::sleep(Duration::from_millis(20));
        catalog.start(dir.path().to_path_buf());
        // Queue a real foreground command immediately.
        catalog.set_active(42, true);

        // Release stalled headless open so it exits cancelled; foreground must retry cleanly.
        {
            let (lock, cvar) = &*gate;
            let mut guard = lock.lock().unwrap();
            guard.1 = true;
            cvar.notify_all();
        }

        assert_eq!(
            bg_thread.join().unwrap(),
            BackgroundRefreshResult::Cancelled
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !catalog.diagnostics().0.active {
            assert!(
                std::time::Instant::now() < deadline,
                "foreground retry after headless open cancellation timed out; diag={:?}",
                catalog.diagnostics()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            catalog.state.foreground_attach_count.load(Ordering::SeqCst),
            1,
            "foreground attachment must run exactly once"
        );
    }

    #[test]
    fn transient_headless_open_failure_allows_later_retry_and_start_failed_reporting() {
        let dir = TempDir::new().unwrap();
        // Hold the instance lock so headless open fails transiently with AlreadyRunning.
        let lock_holder = super::InstalledCatalog::prepare(dir.path()).unwrap();
        let catalog = Catalog::new(None);
        let result = catalog
            .run_background_refresh(dir.path().to_path_buf(), BackgroundRefreshCancel::new());
        assert_eq!(result, BackgroundRefreshResult::Cancelled);
        drop(lock_holder);

        // Even though `worker` was initialized by the headless run, a foreground
        // startup failure before foreground attachment must still report StartupFailed.
        catalog.set_start_failed();
        assert_eq!(catalog.diagnostics().0.phase, Phase::StartupFailed);

        // And because OpenState reset to Uninitialized on transient failure, a
        // subsequent background run succeeds cleanly once the lock is released!
        let retry = catalog
            .run_background_refresh(dir.path().to_path_buf(), BackgroundRefreshCancel::new());
        assert_eq!(retry, BackgroundRefreshResult::NotConfigured);
    }

    #[test]
    fn source_save_notifies_schedule_listener_after_host_destroyed() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicU64;

        let dir = TempDir::new().unwrap();
        let catalog = Catalog::new(None);
        let notified = Arc::new(AtomicU64::new(0));
        let notified_hook = Arc::clone(&notified);
        catalog.set_schedule_changed_listener(Arc::new(move || {
            notified_hook.fetch_add(1, Ordering::SeqCst);
        }));
        catalog.start(dir.path().to_path_buf());

        // Wait until the initially unconfigured catalog is open.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !matches!(
            catalog.schedule_intent(),
            ScheduleIntent::Unconfigured { .. }
        ) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }

        // Serve a minimal loopback playlist gated so host_destroyed runs while
        // the first-time save is in flight.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        let server_gate = Arc::clone(&gate);
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            assert!(stream.read(&mut buf).unwrap() > 0);
            let (lock, cvar) = &*server_gate;
            let mut guard = lock.lock().unwrap();
            guard.0 = true;
            cvar.notify_all();
            while !guard.1 {
                guard = cvar.wait(guard).unwrap();
            }
            drop(guard);
            let body = b"#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\",Alpha\nhttp://127.0.0.1/live.ts\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).ok();
            stream.write_all(body).ok();
        });

        let save_handle = catalog
            .save_sources(format!("http://{addr}/catalog.m3u"), None)
            .expect("save_sources accepted");

        // Wait until the save's HTTP refresh is in flight, then finish the host Activity.
        {
            let (lock, cvar) = &*gate;
            let mut guard = lock.lock().unwrap();
            while !guard.0 {
                guard = cvar.wait(guard).unwrap();
            }
        }
        catalog.host_destroyed(1, true);

        // Release HTTP response and wait for the admitted save to complete.
        {
            let (lock, cvar) = &*gate;
            let mut guard = lock.lock().unwrap();
            guard.1 = true;
            cvar.notify_all();
        }
        let runtime = catalog.runtime().expect("worker runtime running");
        let saved = runtime.block_on(save_handle).unwrap();
        assert!(saved.is_ok(), "save must succeed even after host_destroyed");
        server.join().unwrap();

        assert_eq!(
            notified.load(Ordering::SeqCst),
            1,
            "schedule_changed listener must fire independently of Activity lifecycle"
        );
        assert!(
            matches!(catalog.schedule_intent(), ScheduleIntent::Scheduled { .. }),
            "catalog must be Scheduled after first-time save completes"
        );
    }
}
