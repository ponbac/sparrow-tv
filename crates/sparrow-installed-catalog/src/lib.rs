//! Shared composition for Sparrow's on-device catalog and private storage.

mod config_store;
mod follows;
mod guide_preferences;
mod hub_received;
mod hub_settings;
mod hub_sync;
mod retry_store;
mod watch_history;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use sparrow_core::{
    BackgroundRefreshCancel, CatalogAccess, CatalogStatus, CoreAdapters, CoreError, FollowState,
    FollowTarget, HubFollow, SourceConfiguration, SparrowCore, SystemClock,
};
use sparrow_snapshot_store::{AtomicFileSnapshotStore, InstanceLock, InstanceLockError};
use sparrow_source_http::HttpSourceAccess;
use tokio::{runtime::Handle, sync::Mutex};

pub use config_store::{ConfigurationStoreError, SavedSourceLocations, ensure_private_directory};
pub use follows::{
    AcknowledgedFollows, FollowsBatch, FollowsError, FollowsState, FollowsToSend, PreparedFollows,
};
pub use guide_preferences::{
    GuideBackdrop, GuidePreferenceChange, GuidePreferenceError, GuidePreferenceWrite,
    GuidePreferences,
};
pub use hub_received::{HubCursor, HubReceived, ReceivedFile, ReceivedViewings};
pub use hub_settings::{
    Durability, HubAddress, HubDraftError, HubSettings, HubSettingsUnavailable, HubToken, StoredHub,
};
pub use hub_sync::{DeviceId, HubPosition, HubSync, SharingId};

/// The text a viewing takes, defined once where the Hub's wire form reads
/// it too.
pub use sparrow_core::SubjectText;
pub use watch_history::{
    WatchHistory, WatchHistoryError, WatchHistoryState, WatchRecord, WatchRecordId, WatchSubject,
    WatchedChannel,
};

use config_store::{SourceConfigurationStore, StoredSourceConfiguration};
use follows::FollowsStore;
use guide_preferences::GuidePreferenceStore;
use retry_store::InstalledRetryPolicyStore;
use watch_history::WatchHistoryStore;

const PRIVATE_DIRECTORY: &str = "private-v1";
const SNAPSHOT_DIRECTORY: &str = "snapshots-v1";

pub struct InstalledCatalog {
    core: SparrowCore,
    runtime: Handle,
    private_root: PathBuf,
    configuration_store: SourceConfigurationStore,
    configuration_mutation: Arc<Mutex<()>>,
    guide_preferences: GuidePreferenceStore,
    watch_history: WatchHistoryStore,
    follows: FollowsStore,
    hub_settings_mutation: Arc<Mutex<()>>,
    hub_received_mutation: Arc<Mutex<()>>,
}

/// Holds the instance lock across synchronous preparation and async catalog bootstrap.
pub struct PreparedInstalledCatalog {
    private_root: PathBuf,
    configuration_store: SourceConfigurationStore,
    configuration: Option<SourceConfiguration>,
    instance_lock: InstanceLock,
}

impl InstalledCatalog {
    pub fn prepare(app_data: &Path) -> Result<PreparedInstalledCatalog, CatalogStartupError> {
        prepare_app_data(app_data)?;
        let private_root = app_data.join(PRIVATE_DIRECTORY);
        ensure_private_directory(&private_root).map_err(|_| CatalogStartupError::Configuration)?;
        let instance_lock = InstanceLock::acquire(&private_root).map_err(|error| match error {
            InstanceLockError::AlreadyRunning => CatalogStartupError::AlreadyRunning,
            InstanceLockError::Unavailable => CatalogStartupError::AppData,
        })?;
        let configuration_store = SourceConfigurationStore::open(&private_root)
            .map_err(|_| CatalogStartupError::Configuration)?;
        let configuration = match configuration_store.load() {
            Ok(stored) => stored.and_then(|stored| {
                SparrowCore::parse_source_configuration(stored.source_input()).ok()
            }),
            Err(ConfigurationStoreError::Corrupt) => None,
            Err(_) => return Err(CatalogStartupError::Configuration),
        };
        Ok(PreparedInstalledCatalog {
            private_root,
            configuration_store,
            configuration,
            instance_lock,
        })
    }

    pub fn core(&self) -> &CatalogAccess {
        self.core.catalog()
    }

    /// Reads the current view and activates background source automation on the
    /// catalog runtime, including when the host calls from its UI thread.
    pub fn status(&self) -> CatalogStatus {
        let status = self.core().status();
        let _runtime = self.runtime.enter();
        self.core().activate_automation();
        status
    }

    pub fn private_root(&self) -> &Path {
        &self.private_root
    }

    /// The active snapshot, or defaults until an installed client loads preferences.
    pub fn guide_preferences(&self) -> Arc<GuidePreferences> {
        self.guide_preferences.snapshot()
    }

    /// Observes the initial load and later activated writes independently of Activity lifetime.
    pub fn subscribe_guide_preferences(
        &self,
    ) -> tokio::sync::watch::Receiver<Arc<GuidePreferences>> {
        self.guide_preferences.subscribe()
    }

    /// Lazily reads the private Guide settings on the catalog's blocking pool.
    /// Missing or invalid preference records recover to defaults.
    pub async fn load_guide_preferences(
        self: &Arc<Self>,
    ) -> Result<Arc<GuidePreferences>, GuidePreferenceError> {
        if let Some(loaded) = self.guide_preferences.loaded_snapshot() {
            return Ok(loaded);
        }
        let mutation = Arc::clone(&self.guide_preferences.mutation)
            .lock_owned()
            .await;
        let catalog = Arc::clone(self);
        self.runtime
            .spawn_blocking(move || {
                let _mutation = mutation;
                catalog.guide_preferences.load(&catalog.private_root)
            })
            .await
            .map_err(|_| GuidePreferenceError::Unavailable)?
    }

    /// Writes a batch in order and publishes it after the file is activated,
    /// even if confirming the rename's durability fails.
    /// Once admitted, the operation owns the instance lease through completion.
    pub async fn update_guide_preferences(
        self: &Arc<Self>,
        changes: impl Into<GuidePreferenceWrite>,
    ) -> Result<Arc<GuidePreferences>, GuidePreferenceError> {
        let changes = changes.into();
        let mutation = Arc::clone(&self.guide_preferences.mutation)
            .lock_owned()
            .await;
        let catalog = Arc::clone(self);
        self.runtime
            .spawn_blocking(move || {
                let _mutation = mutation;
                catalog
                    .guide_preferences
                    .update(&catalog.private_root, changes)
            })
            .await
            .map_err(|_| GuidePreferenceError::Unavailable)?
    }

    /// The closed Watch History records, empty until the history is loaded.
    pub fn watch_history(&self) -> Arc<WatchHistory> {
        self.watch_history.snapshot()
    }

    /// Observes whether Watch History is loading, ready or off, and each
    /// history that becomes active once it is ready.
    pub fn subscribe_watch_history(&self) -> tokio::sync::watch::Receiver<WatchHistoryState> {
        self.watch_history.subscribe()
    }

    /// Reads Watch History once, on the catalog's blocking pool. A leftover
    /// checkpoint becomes a record as it is. An error means recording is off
    /// for the run; the files are left as they were whenever they cannot be
    /// read as version 1.
    pub async fn load_watch_history(
        self: &Arc<Self>,
    ) -> Result<Arc<WatchHistory>, WatchHistoryError> {
        self.with_watch_history(WatchHistoryStore::load).await
    }

    /// Replaces the checkpoint of the open viewing.
    pub async fn checkpoint_viewing(
        self: &Arc<Self>,
        viewing: WatchRecord,
    ) -> Result<(), WatchHistoryError> {
        self.with_watch_history(move |store, root| store.checkpoint(root, &viewing))
            .await
    }

    /// Appends a closed viewing, then removes its checkpoint.
    pub async fn close_viewing(
        self: &Arc<Self>,
        record: WatchRecord,
    ) -> Result<(), WatchHistoryError> {
        self.with_watch_history(move |store, root| store.close(root, record))
            .await
    }

    /// Empties Watch History and removes the open viewing's checkpoint and
    /// any abandoned pending file, then tells subscribers. Refused, with
    /// every file untouched, unless the history loaded as version 1.
    pub async fn clear_watch_history(self: &Arc<Self>) -> Result<(), WatchHistoryError> {
        self.with_watch_history(WatchHistoryStore::clear).await
    }

    async fn with_watch_history<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&WatchHistoryStore, &Path) -> Result<T, WatchHistoryError>
        + Send
        + 'static,
    ) -> Result<T, WatchHistoryError> {
        let mutation = Arc::clone(&self.watch_history.mutation).lock_owned().await;
        let catalog = Arc::clone(self);
        self.runtime
            .spawn_blocking(move || {
                let _mutation = mutation;
                operation(&catalog.watch_history, &catalog.private_root)
            })
            .await
            .map_err(|_| WatchHistoryError::Unavailable)?
    }

    /// Observes whether Follows are loading, ready or off, and each list
    /// an edit publishes.
    pub fn subscribe_follows(&self) -> tokio::sync::watch::Receiver<FollowsState> {
        self.follows.subscribe()
    }

    /// Counts the edits [`Self::set_follow`] made that changed Follows in
    /// this run, each counted once its Follows are published. Writes of
    /// what the Hub answers are not counted.
    pub fn subscribe_follow_edits(&self) -> tokio::sync::watch::Receiver<u64> {
        self.follows.subscribe_edits()
    }

    /// Follows as last published.
    pub fn follows(&self) -> FollowsState {
        self.follows.state()
    }

    /// Reads Follows once, on the catalog's blocking pool. An error means
    /// Follows are off for the run, and the file is left as it was.
    pub async fn load_follows(self: &Arc<Self>) -> Result<(), FollowsError> {
        self.with_follows(|store, root| store.load(root)).await
    }

    /// Makes the Follow with `target`'s identity `want`, as of `now`, one
    /// edit at a time. On `Err` nothing changed; on `Ok` the new list is in
    /// place and published, durably or not.
    pub async fn set_follow(
        self: &Arc<Self>,
        target: FollowTarget,
        want: FollowState,
        now: DateTime<Utc>,
    ) -> Result<Durability, FollowsError> {
        self.with_follows(move |store, root| store.set(root, &target, want, now))
            .await
    }

    /// Merges the Hub's list into Follows, one write at a time, against
    /// the Follows as they are when it runs, and writes them when that
    /// changed them. `still` is asked once, when the write holds the lock
    /// and before anything is written; false withdraws it. A write it
    /// admits finishes. Records to post come only with a durable result,
    /// exactly as written.
    pub async fn prepare_hub_follows(
        self: &Arc<Self>,
        list: Vec<HubFollow>,
        still: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<PreparedFollows, FollowsError> {
        self.with_follows(move |store, root| store.prepare(root, &list, still))
            .await
    }

    /// Takes in the Hub's reply to a POST of `sent`, one write at a time,
    /// as [`Self::prepare_hub_follows`] does.
    pub async fn acknowledge_hub_follows(
        self: &Arc<Self>,
        sent: FollowsBatch,
        stored: Vec<HubFollow>,
        still: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<AcknowledgedFollows, FollowsError> {
        self.with_follows(move |store, root| store.acknowledge(root, &sent, &stored, still))
            .await
    }

    async fn with_follows<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&FollowsStore, &Path) -> Result<T, FollowsError> + Send + 'static,
    ) -> Result<T, FollowsError> {
        let mutation = Arc::clone(&self.follows.mutation).lock_owned().await;
        let catalog = Arc::clone(self);
        self.runtime
            .spawn_blocking(move || {
                let _mutation = mutation;
                operation(&catalog.follows, &catalog.private_root)
            })
            .await
            .map_err(|_| FollowsError::Unavailable)?
    }

    /// Reads the Hub settings record on the catalog's blocking pool.
    pub async fn load_hub_settings(
        self: &Arc<Self>,
    ) -> Result<Option<StoredHub>, HubSettingsUnavailable> {
        self.with_hub_settings(hub_settings::load).await
    }

    /// Replaces the Hub settings record atomically: on `Ok` it is in place,
    /// durably or not; on `Err` the record before it stands.
    pub async fn save_hub_settings(
        self: &Arc<Self>,
        stored: StoredHub,
    ) -> Result<Durability, HubSettingsUnavailable> {
        self.with_hub_settings(move |root| hub_settings::save(root, &stored))
            .await
    }

    /// Removes the Hub settings record, and the consent to share with it.
    /// Removing none succeeds. On `Ok` it is gone, durably or not.
    pub async fn remove_hub_settings(
        self: &Arc<Self>,
    ) -> Result<Durability, HubSettingsUnavailable> {
        self.with_hub_settings(hub_settings::remove).await
    }

    /// Reads what this device keeps about sharing with the Hub. Nothing
    /// saved, or a record that is not what a save wrote, reads as nothing
    /// kept (`None`); only a file that cannot be read is an error.
    pub async fn load_hub_sync(
        self: &Arc<Self>,
    ) -> Result<Option<HubSync>, HubSettingsUnavailable> {
        self.with_hub_settings(hub_sync::load).await
    }

    /// Replaces what this device keeps about sharing with the Hub
    /// atomically. On `Ok` it is in place, durably or not.
    pub async fn save_hub_sync(
        self: &Arc<Self>,
        sync: HubSync,
    ) -> Result<Durability, HubSettingsUnavailable> {
        self.with_hub_settings(move |root| hub_sync::save(root, &sync))
            .await
    }

    /// Reads what this device received through the Hub: no file, what a
    /// save wrote, or a file that is not that. Only a file that cannot be
    /// read is an error.
    pub async fn load_hub_received(
        self: &Arc<Self>,
    ) -> Result<ReceivedFile, HubSettingsUnavailable> {
        self.with_private_file(&self.hub_received_mutation, hub_received::load)
            .await
    }

    /// Replaces what this device received through the Hub atomically. On
    /// `Ok` it is in place, durably or not.
    pub async fn save_hub_received(
        self: &Arc<Self>,
        received: HubReceived,
    ) -> Result<Durability, HubSettingsUnavailable> {
        self.with_private_file(&self.hub_received_mutation, move |root| {
            hub_received::save(root, &received)
        })
        .await
    }

    /// Forgets the viewings this device received through the Hub and keeps
    /// the consent and where reading stands, without knowing what the file
    /// holds: see [`InstalledCatalog::load_hub_received`]. A file that is not
    /// what a save writes is removed. On `Ok` none is kept, durably or not.
    pub async fn forget_hub_received_viewings(
        self: &Arc<Self>,
    ) -> Result<Durability, HubSettingsUnavailable> {
        self.with_private_file(&self.hub_received_mutation, hub_received::forget_viewings)
            .await
    }

    /// Removes what this device received through the Hub. Removing none
    /// succeeds. On `Ok` it is gone, durably or not.
    pub async fn remove_hub_received(
        self: &Arc<Self>,
    ) -> Result<Durability, HubSettingsUnavailable> {
        self.with_private_file(&self.hub_received_mutation, hub_received::remove)
            .await
    }

    async fn with_hub_settings<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&Path) -> Result<T, ConfigurationStoreError> + Send + 'static,
    ) -> Result<T, HubSettingsUnavailable> {
        self.with_private_file(&self.hub_settings_mutation, operation)
            .await
    }

    /// Runs `operation` on the blocking pool, one at a time under
    /// `mutation`.
    async fn with_private_file<T: Send + 'static>(
        self: &Arc<Self>,
        mutation: &Arc<Mutex<()>>,
        operation: impl FnOnce(&Path) -> Result<T, ConfigurationStoreError> + Send + 'static,
    ) -> Result<T, HubSettingsUnavailable> {
        let mutation = Arc::clone(mutation).lock_owned().await;
        let catalog = Arc::clone(self);
        self.runtime
            .spawn_blocking(move || {
                let _mutation = mutation;
                operation(&catalog.private_root)
            })
            .await
            .map_err(|_| HubSettingsUnavailable)?
            .map_err(HubSettingsUnavailable::from)
    }

    /// Reads the saved locations on the catalog's blocking pool, so a native
    /// editor can start from them. Waits for any configuration change in flight.
    pub async fn saved_source_locations(
        self: &Arc<Self>,
    ) -> Result<Option<SavedSourceLocations>, ConfigurationStoreError> {
        let mutation = Arc::clone(&self.configuration_mutation).lock_owned().await;
        let catalog = Arc::clone(self);
        self.runtime
            .spawn_blocking(move || {
                let _mutation = mutation;
                catalog
                    .configuration_store
                    .load()
                    .map(|stored| stored.map(SavedSourceLocations::new))
            })
            .await
            .map_err(|_| ConfigurationStoreError::Unavailable)?
    }

    /// Runs on Tokio. Once admitted, the save and core replacement finish even if the caller stops waiting.
    pub async fn replace_configuration(
        self: &Arc<Self>,
        update: SourceConfigurationUpdate,
    ) -> Result<CatalogStatus, ConfigurationStoreError> {
        let mutation = Arc::clone(&self.configuration_mutation).lock_owned().await;
        let catalog = Arc::clone(self);
        tokio::spawn(async move {
            let _mutation = mutation;
            // The blocking save must hold the instance lock even if its Tokio task is dropped.
            let persistence = Arc::clone(&catalog);
            tokio::task::spawn_blocking(move || {
                persistence.configuration_store.save(&update.stored)
            })
            .await
            .map_err(|_| ConfigurationStoreError::Unavailable)??;
            Ok(catalog
                .core
                .replace_source_configuration(Some(update.configuration))
                .await)
        })
        .await
        .map_err(|_| ConfigurationStoreError::Unavailable)?
    }
}

impl PreparedInstalledCatalog {
    pub async fn finish_open(self) -> Result<Arc<InstalledCatalog>, CatalogStartupError> {
        let cancel = BackgroundRefreshCancel::new();
        Ok(self
            .finish_open_cancellable(&cancel)
            .await?
            .expect("uncancellable catalog open cannot cancel"))
    }

    /// Cooperatively cancellable catalog open for headless background jobs.
    /// Returns `Ok(None)` and releases the instance lock when `cancel` aborts
    /// bootstrap before the catalog is constructed.
    pub async fn finish_open_cancellable(
        self,
        cancel: &BackgroundRefreshCancel,
    ) -> Result<Option<Arc<InstalledCatalog>>, CatalogStartupError> {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let runtime = Handle::current();
        let source =
            Arc::new(HttpSourceAccess::new().map_err(|_| CatalogStartupError::SourceAdapter)?);
        let snapshot_dir = self.private_root.join(SNAPSHOT_DIRECTORY);
        let instance_lock = self.instance_lock;
        let snapshots = tokio::task::spawn_blocking(move || {
            AtomicFileSnapshotStore::open_for_instance(snapshot_dir, instance_lock)
        })
        .await
        .map_err(|_| CatalogStartupError::SnapshotAdapter)?
        .map_err(|_| CatalogStartupError::SnapshotAdapter)?;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let retry_store = Arc::new(InstalledRetryPolicyStore::new(self.private_root.clone()));
        let adapters = CoreAdapters::new(source, Arc::new(snapshots), Arc::new(SystemClock))
            .with_retry_policy_store(retry_store);
        let Some(core) =
            SparrowCore::bootstrap_installed_cancellable(self.configuration, adapters, cancel)
                .await
                .map_err(|_| CatalogStartupError::Core)?
        else {
            return Ok(None);
        };
        Ok(Some(Arc::new(InstalledCatalog {
            core,
            runtime,
            private_root: self.private_root,
            configuration_store: self.configuration_store,
            configuration_mutation: Arc::new(Mutex::new(())),
            guide_preferences: GuidePreferenceStore::new(),
            watch_history: WatchHistoryStore::new(),
            follows: FollowsStore::new(),
            hub_settings_mutation: Arc::new(Mutex::new(())),
            hub_received_mutation: Arc::new(Mutex::new(())),
        })))
    }
}

/// A validated change bound to its private on-disk representation.
/// Neither location can be read or formatted through this type.
pub struct SourceConfigurationUpdate {
    stored: StoredSourceConfiguration,
    configuration: SourceConfiguration,
}

impl SourceConfigurationUpdate {
    pub fn parse(m3u_location: String, epg_location: Option<String>) -> Result<Self, CoreError> {
        let stored = StoredSourceConfiguration::normalized(m3u_location, epg_location);
        let configuration = SparrowCore::parse_source_configuration(stored.source_input())?;
        Ok(Self {
            stored,
            configuration,
        })
    }
}

fn prepare_app_data(path: &Path) -> Result<(), CatalogStartupError> {
    fs::create_dir_all(path).map_err(|_| CatalogStartupError::AppData)?;
    let metadata = fs::symlink_metadata(path).map_err(|_| CatalogStartupError::AppData)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(CatalogStartupError::AppData);
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|_| CatalogStartupError::AppData)?;
    Ok(())
}

/// Safe startup failures deliberately discard filesystem and provider context.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CatalogStartupError {
    #[error("the private app-data directory is unavailable")]
    AppData,
    #[error("another Sparrow instance is already running")]
    AlreadyRunning,
    #[error("the source configuration is unavailable")]
    Configuration,
    #[error("the source access adapter could not be initialized")]
    SourceAdapter,
    #[error("the snapshot adapter could not be initialized")]
    SnapshotAdapter,
    #[error("the catalog core could not be initialized")]
    Core,
}
