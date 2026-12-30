//! Installed catalog, bounded reads, and window lifecycle delivery.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use chrono::{DateTime, Local, Utc};
use sparrow_bounded_blocking::BoundedBlocking;
use sparrow_channel_icons::disk::DiskCache;
use sparrow_core::{
    BackgroundRefreshCancel, BackgroundRefreshResult, BootstrapDiagnostics, CatalogAccess,
    CatalogGeneration, CatalogStatus, ChannelGroupView, CoreError, CoreEvent, CoreScheduleIntent,
    GuideWindowChannel, GuideWindowQuery, InputField, Interest, LifecycleSignal, Page, PageRequest,
    RefreshOutcome, RefreshReport, RefreshSkipReason, RefreshTrigger, SourceState, SportsEvent,
};
use sparrow_installed_catalog::{
    GuidePreferenceChange, GuidePreferenceWrite, HomeLine, InstalledCatalog, SavedSourceLocations,
    SourceConfigurationUpdate,
};
use sparrow_installed_playback::tv::{TvPlaybackCommand, TvPlaybackRunner};

use crate::{
    FormFactor, GuideDiagnostics, PlaybackHost, WorkflowDiagnostics,
    channel_icons::disk_budget,
    viewing::{HomeLog, ViewingLog},
};
use sparrow_language::{Language, Text, text};
use sparrow_tv_guide::VariantPreferences;
use sparrow_tv_guide::guide_screen::{GuideRead, GuideScreen};
use sparrow_tv_guide::home::{Taste, Topic};
use sparrow_tv_guide::preview::{PreviewProgramme, select_programme};
use sparrow_tv_guide::search::{SearchCompletion, SearchRead};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{mpsc, oneshot, watch},
};

#[cfg(feature = "fixture")]
use std::time::Duration;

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

/// One disk-cached channel icon already decoded into RGBA with its dominant hue
/// off the UI thread so Frame 1 renders zero blank icon placeholders.
pub struct StartupIcon {
    pub location: Arc<str>,
    pub width: u32,
    pub height: u32,
    pub source: (u32, u32),
    pub rgba: Vec<u8>,
    pub tint: Option<f32>,
    pub stale: bool,
}

/// First-screen Guide data pre-hydrated on the catalog worker in parallel with
/// GPU/surface startup so Frame 1 renders the settled Guide atomically.
pub struct StartupGuide {
    pub generation: CatalogGeneration,
    pub group_exclusions: HashSet<String>,
    pub groups_query: Option<PageRequest>,
    pub groups_page: Option<Page<ChannelGroupView>>,
    pub guide_query: Option<GuideWindowQuery>,
    pub guide_page: Option<Page<GuideWindowChannel>>,
    pub preview: Option<(PreviewProgramme, Option<String>)>,
    pub icons: Vec<StartupIcon>,
    pub events: Vec<SportsEvent>,
}

const STARTUP_ICON_LIMIT: usize = 18;

pub struct Catalog {
    state: Arc<State>,
    worker: OnceLock<Option<Worker>>,
    foreground_attached: AtomicBool,
    guide: Mutex<(GuideDiagnostics, WorkflowDiagnostics)>,
}

struct State {
    catalog: OnceLock<Arc<InstalledCatalog>>,
    open_state: Mutex<OpenState>,
    playback: Option<Arc<dyn PlaybackHost>>,
    runner: OnceLock<TvPlaybackRunner>,
    viewing_log: Mutex<Option<ViewingLog>>,
    home_log: Mutex<Option<HomeLog>>,
    publication: watch::Sender<Publication>,
    next_group_write: AtomicU64,
    searches: BoundedBlocking,
    variant_preferences: watch::Sender<Arc<VariantPreferences>>,
    language: watch::Sender<Language>,
    playback_queries: BoundedBlocking,
    playback_subject_queries: BoundedBlocking,
    schedule_changed: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    icon_cache: OnceLock<Arc<DiskCache>>,
    startup_guide: Mutex<Option<StartupGuide>>,
    #[cfg(test)]
    foreground_attach_count: AtomicU64,
    #[cfg(test)]
    headless_open_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// A queued Channel Group write: its revision, and whether it was saved.
pub type GroupSave = (u64, oneshot::Receiver<bool>);

enum PreferenceWrite {
    Backdrop {
        choice: sparrow_installed_catalog::GuideBackdrop,
        completed: oneshot::Sender<bool>,
    },
    SetAmbientLight {
        enabled: bool,
        completed: oneshot::Sender<bool>,
    },
    Save {
        write: GuidePreferenceWrite,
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
    #[cfg(feature = "fixture")]
    Seed {
        m3u: String,
        epg: String,
        completed: oneshot::Sender<bool>,
    },
    #[cfg(feature = "fixture")]
    CheckHttps(String),
}

impl Catalog {
    pub fn new(playback: Option<Arc<dyn PlaybackHost>>) -> Self {
        Self {
            state: Arc::new(State {
                catalog: OnceLock::new(),
                open_state: Mutex::new(OpenState::Uninitialized),
                playback,
                runner: OnceLock::new(),
                viewing_log: Mutex::default(),
                home_log: Mutex::default(),
                next_group_write: AtomicU64::new(0),
                searches: BoundedBlocking::serial(),
                variant_preferences: watch::channel(Arc::new(VariantPreferences::default())).0,
                language: watch::Sender::default(),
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
                icon_cache: OnceLock::new(),
                startup_guide: Mutex::new(None),
                #[cfg(test)]
                foreground_attach_count: AtomicU64::new(0),
                #[cfg(test)]
                headless_open_hook: Mutex::new(None),
            }),
            worker: OnceLock::new(),
            foreground_attached: AtomicBool::new(false),
            guide: Mutex::default(),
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

    /// Adds a visit to the private Home log.
    pub fn log_home(&self, visit: HomeLine) {
        if let Some(log) = &*self.state.home_log.lock().unwrap() {
            log.add(visit);
        }
    }

    /// Waits until the private logs have everything, and ends them.
    /// Only for an app that is about to quit.
    pub async fn finish_logs(&self) {
        let home = self.state.home_log.lock().unwrap().take();
        if let Some(log) = home {
            log.finish().await;
        }
        let viewing = self.state.viewing_log.lock().unwrap().take();
        if let Some(log) = viewing {
            log.finish().await;
        }
    }

    pub fn icon_cache(&self) -> Option<Arc<DiskCache>> {
        self.state.icon_cache.get().cloned()
    }

    /// Consumes the pre-hydrated first-screen Guide bundle if it matches `generation`.
    pub fn take_startup_guide(&self, generation: CatalogGeneration) -> Option<StartupGuide> {
        let mut slot = self.state.startup_guide.lock().unwrap();
        let matches = slot
            .as_ref()
            .is_some_and(|seed| seed.generation == generation);
        if matches { slot.take() } else { None }
    }

    pub fn publish_guide(
        &self,
        screen: &sparrow_tv_guide::guide_screen::GuideScreen,
        focused_dock: Option<u32>,
        workflows: WorkflowDiagnostics,
    ) {
        *self.guide.lock().unwrap() = (
            crate::diagnostics::guide_diagnostics(screen, focused_dock),
            workflows,
        );
    }

    pub fn guide_diagnostics(&self) -> (GuideDiagnostics, WorkflowDiagnostics) {
        *self.guide.lock().unwrap()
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

    pub fn start(&self, data_dir: PathBuf, form_factor: FormFactor) {
        let Some(worker) = self.ensure_worker() else {
            self.state.startup_failed();
            return;
        };
        self.state.icon_cache.get_or_init(|| {
            Arc::new(DiskCache::new(
                &data_dir.join("cache"),
                disk_budget(form_factor),
            ))
        });
        if !self.foreground_attached.swap(true, Ordering::AcqRel) {
            // The first frame comes before the catalog is open.
            let language = sparrow_installed_catalog::saved_language(&data_dir);
            self.state.language.send_replace(language);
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

    pub fn group_order(&self) -> Option<Vec<String>> {
        let preferences = self.state.catalog.get()?.guide_preferences();
        Some(preferences.group_order().to_vec())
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

    /// The saved choice.
    pub fn language(&self) -> watch::Receiver<Language> {
        self.state.language.subscribe()
    }

    pub fn set_language(&self, language: Language) -> Option<oneshot::Receiver<bool>> {
        self.save_preference(GuidePreferenceWrite::SetLanguage(language))
    }

    /// The saved choice. A change that is still being written doesn't count yet.
    pub fn automatic_updates(&self) -> bool {
        self.state
            .catalog
            .get()
            .is_some_and(|catalog| catalog.guide_preferences().automatic_updates())
    }

    pub fn set_automatic_updates(&self, enabled: bool) -> Option<oneshot::Receiver<bool>> {
        self.save_preference(GuidePreferenceWrite::SetAutomaticUpdates(enabled))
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

    /// What the viewer searched for on this device, newest first.
    pub fn recent_searches(&self) -> Arc<[String]> {
        self.state
            .catalog
            .get()
            .map(|catalog| Arc::clone(catalog.guide_preferences().recent_searches()))
            .unwrap_or_default()
    }

    /// Read [`Self::recent_searches`] again once this completes, whether or not
    /// it was saved.
    pub fn remember_search(&self, search: String) -> Option<oneshot::Receiver<bool>> {
        self.save_preference(GuidePreferenceWrite::RememberSearch(search))
    }

    /// Completes like [`Self::remember_search`].
    pub fn clear_searches(&self) -> Option<oneshot::Receiver<bool>> {
        self.save_preference(GuidePreferenceWrite::ClearSearches)
    }

    fn save_preference(&self, write: GuidePreferenceWrite) -> Option<oneshot::Receiver<bool>> {
        let worker = self.worker.get()?.as_ref()?;
        let (completed, result) = oneshot::channel();
        worker
            .preference_changes
            .try_send(PreferenceWrite::Save { write, completed })
            .ok()?;
        Some(result)
    }

    /// What Home knows about this viewer today.
    pub fn taste(&self) -> Taste {
        let Some(catalog) = self.state.catalog.get() else {
            return Taste::default();
        };
        let preferences = catalog.guide_preferences();
        let home = preferences.home();
        Taste {
            teams: home.teams().map(str::to_owned).collect(),
            interests: home
                .interests()
                .filter_map(|(key, interest)| Some((Topic::from_key(key)?, interest)))
                .collect(),
            minutes: home
                .habits(today())
                .map(|(key, minutes)| (key.to_owned(), minutes))
                .collect(),
        }
    }

    /// Read [`Self::taste`] again once this completes.
    pub fn follow_team(&self, team: &str, follow: bool) -> Option<oneshot::Receiver<bool>> {
        self.save_preference(GuidePreferenceWrite::FollowTeam {
            team: team.to_owned(),
            follow,
        })
    }

    /// Completes like [`Self::follow_team`].
    pub fn set_interest(
        &self,
        topic: &Topic,
        interest: Option<Interest>,
    ) -> Option<oneshot::Receiver<bool>> {
        let key = topic.key();
        self.save_preference(GuidePreferenceWrite::SetInterest { key, interest })
    }

    /// Completes like [`Self::follow_team`].
    pub fn watched(&self, keys: Vec<String>, minutes: u32) -> Option<oneshot::Receiver<bool>> {
        self.save_preference(GuidePreferenceWrite::Watched {
            keys,
            minutes,
            day: today(),
        })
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

    /// Saves every change in one write.
    pub fn save_group_visibility(&self, changes: Vec<GuidePreferenceChange>) -> Option<GroupSave> {
        self.save_groups(changes.into())
    }

    pub fn save_group_order(&self, order: Vec<String>) -> Option<GroupSave> {
        self.save_groups(GuidePreferenceWrite::SetGroupOrder(order))
    }

    fn save_groups(&self, write: GuidePreferenceWrite) -> Option<GroupSave> {
        let worker = self.worker.get()?.as_ref()?;
        let sequence = self.state.next_group_write.fetch_add(1, Ordering::Relaxed) + 1;
        let (completed, result) = oneshot::channel();
        worker
            .preference_changes
            .try_send(PreferenceWrite::Save { write, completed })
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

fn today() -> u32 {
    let days = chrono::Utc::now().timestamp().div_euclid(24 * 60 * 60);
    days.try_into().unwrap_or_default()
}

#[derive(Clone, Copy)]
pub enum SourceSaveFailure {
    M3u,
    Epg,
    Unavailable,
}

pub fn refresh_summary(report: &RefreshReport) -> Text {
    match report.m3u() {
        RefreshOutcome::Failed { .. } => text(
            "The channel source couldn’t refresh.",
            "Kanalkällan kunde inte uppdateras.",
        ),
        _ if matches!(report.epg(), Some(RefreshOutcome::Failed { .. })) => text(
            "The Programme Guide couldn’t refresh.",
            "Programguiden kunde inte uppdateras.",
        ),
        RefreshOutcome::Skipped {
            reason: RefreshSkipReason::Fresh,
            ..
        } => text(
            "The channel source was already fresh, so only the guide was refreshed.",
            "Kanalkällan var redan aktuell, så bara guiden uppdaterades.",
        ),
        RefreshOutcome::NotModified { .. } => text(
            "The channel source has not changed since the last check.",
            "Kanalkällan har inte ändrats sedan den senaste kontrollen.",
        ),
        _ if report.status().generation().is_none() => {
            text("No catalog is available yet.", "Det finns inga kanaler än.")
        }
        _ => text("The catalog is up to date.", "Kanalerna är aktuella."),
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
        *self.home_log.lock().unwrap() = Some(HomeLog::start(Arc::clone(&catalog)));
        if let Some(host) = self.playback.as_deref()
            && let Some(runner) = host.start(&catalog)
        {
            let log = ViewingLog::start(Arc::clone(&catalog), runner.subscribe(), Utc::now);
            *self.viewing_log.lock().unwrap() = Some(log);
            self.runner.set(runner).ok();
        }
        tokio::spawn(Arc::clone(&self).write_preferences(Arc::clone(&catalog), preference_updates));
        let core = catalog.core();
        let mut events = core.subscribe();
        let status = catalog.status();
        if status.generation().is_some() {
            let prefs = catalog.guide_preferences();
            let variants = Arc::new(VariantPreferences::from_normalized(prefs.variant_choices()));
            let exclusions = prefs.excluded_groups().clone();
            let icon_cache = self.icon_cache.get().cloned();
            let catalog_for_seed = Arc::clone(&catalog);
            let status_for_seed = status.clone();
            let (events, seed) = tokio::join!(
                read_startup_events(Arc::clone(&catalog)),
                tokio::task::spawn_blocking(move || {
                    build_startup_guide(
                        &catalog_for_seed,
                        &status_for_seed,
                        exclusions,
                        variants,
                        icon_cache.as_deref(),
                    )
                })
            );
            if let Ok(Some(mut seed)) = seed {
                seed.events = events;
                *self.startup_guide.lock().unwrap() = Some(seed);
            }
        }
        self.publish_status(status, false);
        // Only new icons trigger later sweeps, so a cache left over budget would
        // otherwise stay that way while every visible icon is a hit.
        if let Some(icons) = self.icon_cache.get().cloned() {
            tokio::task::spawn_blocking(move || icons.trim());
        }

        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::HostActive { id, active }) => {
                        if let Some(runner) = self.runner.get() {
                            if let Some(playback) = self.playback.as_deref() {
                                playback.host_active(id, active);
                            }
                            runner.host_visibility(id, active).await.ok();
                        }
                        self.publish_host(core, id, active);
                    }
                    Some(Command::HostDestroyed { id, finishing }) => {
                        if let Some(runner) = self.runner.get() {
                            runner.commands().send(TvPlaybackCommand::HostDestroyed { host: id, finishing }).await.ok();
                        }
                        self.publish_host(core, id, false);
                    }
                    Some(Command::ReconcileStatus) => self.publish_status(core.status(), true),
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

    fn publish_variant_preferences(&self, catalog: &InstalledCatalog) {
        let preferences = catalog.guide_preferences();
        self.variant_preferences
            .send_replace(Arc::new(VariantPreferences::from_normalized(
                preferences.variant_choices(),
            )));
    }

    /// A write that failed can still have replaced the file.
    async fn publish_saved_language(&self, catalog: &Arc<InstalledCatalog>) {
        if let Ok(preferences) = catalog.load_guide_preferences().await {
            let saved = preferences.language();
            self.language
                .send_if_modified(|language| std::mem::replace(language, saved) != saved);
        }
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
                PreferenceWrite::Save { write, completed } => {
                    let saved = catalog.update_guide_preferences(write).await.is_ok();
                    self.publish_saved_language(&catalog).await;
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

    fn publish_host(&self, core: &CatalogAccess, id: u64, active: bool) {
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
    }

    fn modify_snapshot(&self, update: impl FnOnce(&mut Snapshot)) {
        self.publication.send_if_modified(|state| {
            let previous = state.snapshot;
            update(&mut state.snapshot);
            state.snapshot != previous
        });
    }

    fn startup_failed(&self) {
        log::warn!("Channel Catalog startup failed");
        self.modify_snapshot(|state| state.phase = Phase::StartupFailed);
    }

    fn publish_status(&self, status: CatalogStatus, reconcile: bool) {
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

/// Reads beside the rest of the first screen, because it goes over the whole catalog.
async fn read_startup_events(catalog: Arc<InstalledCatalog>) -> Vec<SportsEvent> {
    let read = tokio::task::spawn_blocking(move || {
        let generation = catalog.status().generation()?;
        catalog.core().sports_events(generation, &Local::now()).ok()
    });
    read.await.ok().flatten().unwrap_or_default()
}

fn build_startup_guide(
    catalog: &InstalledCatalog,
    status: &CatalogStatus,
    exclusions: HashSet<String>,
    variants: Arc<VariantPreferences>,
    icon_cache: Option<&DiskCache>,
) -> Option<StartupGuide> {
    let generation = status.generation()?;
    let core = catalog.core();
    let now = Local::now().fixed_offset();
    let mut screen = GuideScreen::new(now.to_utc(), *now.offset(), exclusions.clone());
    screen.set_variant_preferences(variants);
    screen.catalog_status(status);

    let mut groups_query = None;
    let mut groups_page = None;
    let mut guide_query = None;
    let mut guide_page = None;

    for read in screen.take_reads() {
        match read {
            GuideRead::Status => {}
            GuideRead::Groups(request) => {
                let query = request.query().clone();
                if let Ok(page) = core.list_groups(query.clone())
                    && page.generation() == generation
                {
                    groups_query = Some(query);
                    groups_page = Some(page.clone());
                    screen.groups_completed(request, Ok(page));
                }
            }
            GuideRead::Guide(request) => {
                let query = request.query().clone();
                if let Ok(page) = core.guide_window(query.clone())
                    && page.generation() == generation
                {
                    guide_query = Some(query);
                    guide_page = Some(page.clone());
                    screen.guide_completed(request, Ok(page));
                }
            }
        }
    }

    let preview = screen.preview_family().and_then(|family| {
        let (row, programme) = select_programme(
            family,
            screen.variant_preferences(),
            screen.preview_cell(),
            now.to_utc(),
        )?;
        let key = PreviewProgramme::for_row(generation, row, programme)?;
        let description = key.read_description(core, screen.displayed_window().starts_at());
        Some((key, description))
    });

    let mut icons = Vec::new();
    if let Some(disk) = icon_cache {
        let mut seen = HashSet::new();
        for icon in screen
            .preview_family()
            .into_iter()
            .chain(screen.families().iter().take(STARTUP_ICON_LIMIT))
            .filter_map(|family| family.variants().first()?.channel().icon())
        {
            let location = icon.as_str();
            if !seen.insert(location) {
                continue;
            }
            if let Some(hit) = disk.load(location) {
                let source = hit.icon.source_dimensions();
                let (width, height, mut rgba) = hit.icon.into_bgra();
                let tint = crate::channel_icons::dominant_hue(&rgba, width, height);
                for pixel in rgba.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                icons.push(StartupIcon {
                    location: Arc::from(location),
                    width,
                    height,
                    source,
                    rgba,
                    tint,
                    stale: hit.stale,
                });
            }
        }
    }

    Some(StartupGuide {
        generation,
        group_exclusions: exclusions,
        groups_query,
        groups_page,
        guide_query,
        guide_page,
        preview,
        icons,
        events: Vec::new(),
    })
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

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Condvar, Mutex, atomic::Ordering},
        time::Duration,
    };

    use sparrow_core::{BackgroundRefreshCancel, BackgroundRefreshResult};
    use tempfile::TempDir;

    use super::{Catalog, Phase, ScheduleIntent};
    use crate::FormFactor;

    #[test]
    fn startup_shrinks_an_oversized_icon_cache_to_the_device_budget() {
        const MIB: u64 = 1 << 20;
        // Oldest first.
        let sizes = [100, 100, 100, 10, 10].map(|size| size * MIB);
        for (form_factor, kept) in [
            (FormFactor::Television, &sizes[3..]),
            (FormFactor::Handheld, &sizes[1..]),
        ] {
            let dir = TempDir::new().unwrap();
            let icons = dir.path().join("cache/channel-icons-v1");
            std::fs::create_dir_all(&icons).unwrap();
            for (age, size) in sizes.iter().rev().enumerate() {
                let icon = std::fs::File::create(icons.join(format!("{age}"))).unwrap();
                icon.set_len(*size).unwrap();
                let hours = Duration::from_secs(3600 * age as u64);
                icon.set_modified(std::time::SystemTime::now() - hours)
                    .unwrap();
            }
            let remaining = || {
                let mut files = std::fs::read_dir(&icons)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect::<Vec<_>>();
                files.sort();
                files
            };
            let expected = (0..kept.len())
                .map(|age| icons.join(format!("{age}")))
                .collect::<Vec<_>>();

            let catalog = Catalog::new(None);
            catalog.start(dir.path().to_path_buf(), form_factor);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while remaining() != expected {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{form_factor:?} kept {:?}",
                    remaining()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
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
        catalog.start(dir.path().to_path_buf(), FormFactor::Desktop);
        catalog.start(dir.path().to_path_buf(), FormFactor::Desktop);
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
        catalog.start(dir.path().to_path_buf(), FormFactor::Desktop);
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
        catalog.start(dir.path().to_path_buf(), FormFactor::Desktop);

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
