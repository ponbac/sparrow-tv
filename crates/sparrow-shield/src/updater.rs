#![forbid(unsafe_code)]

//! Process-scoped self-updater worker for Android TV (Shield) and Android handhelds/tablets.

use std::sync::PoisonError;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Once},
};

use sparrow_core::{Clock as _, SystemClock};
use sparrow_guide_session::{UpdatePhase, UpdateSnapshot};
use sparrow_language::{Text, text};
use sparrow_updater::{
    AndroidApk, AvailableRelease, InstallCallbackAction, InstallCallbackOutcome,
    InstallSessionTracker, ProductVersion, ReleaseAssetKind, SplitAbi, UpdateClient, UpdateError,
    sha256_reader,
};
use tokio::task::AbortHandle;

use crate::{CATALOG, activity, playback};

/// A TV can keep the process for days, so opening the Guide checks again after this long.
const RECHECK_AFTER_SECONDS: i64 = 12 * 60 * 60;

/// Follows the library Android loaded, so an update keeps the ABI the app already runs.
const WANTED_APK: AndroidApk = if cfg!(target_arch = "aarch64") {
    AndroidApk::Split(SplitAbi::Arm64V8a)
} else if cfg!(target_arch = "arm") {
    AndroidApk::Split(SplitAbi::ArmeabiV7a)
} else {
    AndroidApk::Universal
};

const OUTCOME_PENDING_USER_ACTION: i32 = 0;
const OUTCOME_SUCCESS: i32 = 1;
const OUTCOME_ABORTED: i32 = 2;

static INIT: Once = Once::new();
static UPDATER: LazyLock<AndroidUpdater> = LazyLock::new(AndroidUpdater::new);

struct StagedApk {
    version: ProductVersion,
    sha256: [u8; 32],
    path: PathBuf,
    /// Set for an automatic download until Android gets it. After that, the viewer has to ask.
    install_when_ready: bool,
}

struct UpdaterInner {
    current: Option<ProductVersion>,
    cache_dir: Option<PathBuf>,
    client: Option<UpdateClient>,
    phase: UpdatePhase,
    revision: u64,
    available: Option<AvailableRelease>,
    staged: Option<StagedApk>,
    sessions: InstallSessionTracker,
    /// The release whose download the viewer cancelled.
    skipped: Option<ProductVersion>,
    op_id: u64,
    /// Unix time.
    last_silent_check: Option<i64>,
    /// `(op_id, manual)` while a release check is in flight so a manual check can join a silent one.
    in_flight_check: Option<(u64, bool)>,
    active_task: Option<(u64, AbortHandle)>,
}

struct AndroidUpdater {
    inner: Arc<Mutex<UpdaterInner>>,
}

impl AndroidUpdater {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(UpdaterInner {
                current: None,
                cache_dir: None,
                client: None,
                phase: UpdatePhase::Disabled,
                revision: 1,
                available: None,
                staged: None,
                sessions: InstallSessionTracker::default(),
                skipped: None,
                op_id: 0,
                last_silent_check: None,
                in_flight_check: None,
                active_task: None,
            })),
        }
    }

    fn snapshot(&self) -> UpdateSnapshot {
        snapshot_from(&self.inner.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn broadcast(&self, snapshot: UpdateSnapshot) {
        crate::broadcast_update(snapshot);
    }
}

fn set_phase(inner: &mut UpdaterInner, phase: UpdatePhase) -> UpdateSnapshot {
    inner.revision = inner.revision.wrapping_add(1).max(1);
    inner.phase = phase;
    snapshot_from(inner)
}

fn snapshot_from(inner: &UpdaterInner) -> UpdateSnapshot {
    UpdateSnapshot {
        revision: inner.revision,
        current_version: inner.current.map(|v| v.to_string()),
        phase: inner.phase.clone(),
    }
}

fn build_update_client(release_build: bool) -> Result<UpdateClient, UpdateError> {
    if release_build {
        return UpdateClient::new_production();
    }
    #[cfg(feature = "loopback-update")]
    {
        let base = option_env!("SPARROW_LOOPBACK_UPDATE_BASE_URL").unwrap_or("");
        if !base.is_empty() {
            return UpdateClient::new_loopback(base);
        }
    }
    UpdateClient::new_production()
}

/// Initializes the process-scoped updater once per process.
/// Production releases (`release_build == true`) unconditionally pin the GitHub release origin.
pub(super) fn init_once(cache_dir: Option<PathBuf>, version_name: &str, release_build: bool) {
    INIT.call_once(|| {
        let current = ProductVersion::parse(version_name).ok();
        let allow_updates = release_build || cfg!(feature = "loopback-update");
        let updates_dir = cache_dir.map(|dir| dir.join("updates"));
        let client = (allow_updates && current.is_some() && updates_dir.is_some())
            .then(|| build_update_client(release_build).ok())
            .flatten();
        let enabled = client.is_some();

        let snapshot = {
            let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.current = current;
            guard.cache_dir = updates_dir;
            guard.client = client;
            set_phase(
                &mut guard,
                if enabled {
                    UpdatePhase::Idle
                } else {
                    UpdatePhase::Disabled
                },
            )
        };
        UPDATER.broadcast(snapshot);
    });
}

pub(super) fn snapshot() -> UpdateSnapshot {
    UPDATER.snapshot()
}

pub(super) fn on_activity_resumed(host_id: u64, can_install: bool) {
    let broadcast = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.sessions.on_activity_resumed(host_id);
        if can_install && matches!(guard.phase, UpdatePhase::PermissionRequired { .. }) {
            if let Some(staged) = &guard.staged {
                let version = staged.version.to_string();
                Some(set_phase(
                    &mut guard,
                    UpdatePhase::ReadyToInstall { version },
                ))
            } else if let Some(available) = &guard.available {
                let version = available.version.to_string();
                Some(set_phase(&mut guard, UpdatePhase::Available { version }))
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(snapshot) = broadcast {
        UPDATER.broadcast(snapshot);
    }
}

pub(super) fn on_activity_paused(host_id: u64) {
    UPDATER
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .on_activity_paused(host_id);
}

pub(super) fn on_activity_started() {
    UPDATER
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .on_activity_started();
}

pub(super) fn on_activity_stopped() {
    UPDATER
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .on_activity_stopped();
    install_automatically();
}

pub(super) fn set_prompt_eligible(host_id: u64, eligible: bool) {
    let replay_session = UPDATER
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .set_prompt_eligible(host_id, eligible);
    if let Some(session_id) = replay_session {
        launch_or_recover_confirmation(host_id, session_id);
    } else if eligible {
        install_automatically();
    }
}

pub(super) fn check_for_update(manual: bool) {
    let Some(runtime) = CATALOG.runtime().map(|rt| rt.handle().clone()) else {
        return;
    };
    let (client, current, my_op_id) = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(
            guard.phase,
            UpdatePhase::Disabled
                | UpdatePhase::Checking
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::ReadyToInstall { .. }
                | UpdatePhase::PermissionRequired { .. }
                | UpdatePhase::Installing { .. }
        ) {
            return;
        }
        let now = SystemClock.now().timestamp();
        let checked_recently = guard
            .last_silent_check
            .is_some_and(|at| (0..RECHECK_AFTER_SECONDS).contains(&(now - at)));
        if !manual && (checked_recently || guard.staged.is_some()) {
            return;
        }
        // If a silent check is already in flight, join it instead of spawning a second request.
        if let Some((check_op, was_manual)) = guard.in_flight_check {
            if manual && !was_manual {
                guard.in_flight_check = Some((check_op, true));
                let snapshot = set_phase(&mut guard, UpdatePhase::Checking);
                drop(guard);
                UPDATER.broadcast(snapshot);
            }
            return;
        }
        let (Some(client), Some(current)) = (guard.client.clone(), guard.current) else {
            return;
        };
        if !manual {
            guard.last_silent_check = Some(now);
        }
        guard.op_id = guard.op_id.wrapping_add(1);
        let op_id = guard.op_id;
        guard.in_flight_check = Some((op_id, manual));
        if manual {
            let snapshot = set_phase(&mut guard, UpdatePhase::Checking);
            drop(guard);
            UPDATER.broadcast(snapshot);
        }
        (client, current, op_id)
    };

    let inner = Arc::clone(&UPDATER.inner);
    let handle = runtime.spawn(async move {
        let result = client
            .check_latest(current, ReleaseAssetKind::AndroidApk(WANTED_APK))
            .await;
        let snapshot = {
            let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.op_id != my_op_id {
                return;
            }
            let joined_manual = guard
                .in_flight_check
                .take()
                .is_some_and(|(id, is_manual)| id == my_op_id && is_manual);
            if guard
                .active_task
                .as_ref()
                .is_some_and(|(id, _)| *id == my_op_id)
            {
                guard.active_task = None;
            }
            let next_phase = match result {
                Ok(Some(release)) => {
                    let version = release.version.to_string();
                    if let Some(staged) = guard.staged.take() {
                        if staged.version == release.version && staged.sha256 == release.sha256 {
                            guard.staged = Some(staged);
                        } else {
                            fs::remove_file(&staged.path).ok();
                        }
                    }
                    guard.available = Some(release);
                    if guard.staged.is_some() {
                        UpdatePhase::ReadyToInstall { version }
                    } else {
                        UpdatePhase::Available { version }
                    }
                }
                Ok(None) => {
                    guard.available = None;
                    if joined_manual {
                        UpdatePhase::UpToDate
                    } else {
                        UpdatePhase::Idle
                    }
                }
                Err(err) => {
                    if joined_manual {
                        UpdatePhase::Failed {
                            version: guard.available.as_ref().map(|r| r.version.to_string()),
                            message: err.user_message(),
                        }
                    } else {
                        guard.last_silent_check = None;
                        guard.phase.clone()
                    }
                }
            };
            set_phase(&mut guard, next_phase)
        };
        UPDATER.broadcast(snapshot);
    });
    let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.op_id != my_op_id {
        handle.abort();
    } else if guard.in_flight_check.is_some_and(|(id, _)| id == my_op_id) {
        guard.active_task = Some((my_op_id, handle.abort_handle()));
    }
}

pub(super) fn start_update(automatic: bool) {
    if automatic && !activity::is_network_unmetered() {
        return;
    }
    let Some(runtime) = CATALOG.runtime().map(|rt| rt.handle().clone()) else {
        return;
    };
    let (client, updates_dir, release, my_op_id) = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(
            guard.phase,
            UpdatePhase::Disabled
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::Installing { .. }
        ) {
            return;
        }
        // A running check may find a newer release, and reports back when it is done.
        if automatic
            && (!matches!(guard.phase, UpdatePhase::Available { .. })
                || guard.in_flight_check.is_some()
                || guard.available.as_ref().map(|r| r.version) == guard.skipped)
        {
            return;
        }
        // If we already have a verified staged APK for the target release, retry install
        // directly instead of deleting and re-downloading it.
        if let (Some(staged), Some(release)) = (&guard.staged, &guard.available)
            && staged.version == release.version
            && staged.sha256 == release.sha256
            && staged.path.is_file()
        {
            let host = guard.sessions.resumed_host();
            let version = staged.version.to_string();
            let snapshot = set_phase(&mut guard, UpdatePhase::ReadyToInstall { version });
            drop(guard);
            UPDATER.broadcast(snapshot);
            if let Some(host_id) = host {
                begin_install_or_request_permission(host_id, true);
            }
            return;
        }
        let (Some(client), Some(updates_dir), Some(release)) = (
            guard.client.clone(),
            guard.cache_dir.clone(),
            guard.available.clone(),
        ) else {
            return;
        };
        if let Some((_, prior)) = guard.active_task.take() {
            prior.abort();
        }
        guard.in_flight_check = None;
        guard.op_id = guard.op_id.wrapping_add(1);
        let op_id = guard.op_id;
        if let Some(old) = guard.staged.take() {
            fs::remove_file(&old.path).ok();
        }
        let snapshot = set_phase(
            &mut guard,
            UpdatePhase::Downloading {
                version: release.version.to_string(),
                percent: Some(0),
            },
        );
        drop(guard);
        UPDATER.broadcast(snapshot);
        (client, updates_dir, release, op_id)
    };

    let inner = Arc::clone(&UPDATER.inner);
    let handle = runtime.spawn(async move {
        let dir_for_setup = updates_dir.clone();
        let setup_ok = tokio::task::spawn_blocking(move || {
            // Wait for one-time process startup cache sweep before creating update files.
            activity::await_startup_reconciliation();
            fs::create_dir_all(&dir_for_setup).is_ok()
        })
        .await
        .unwrap_or(false);
        if !setup_ok {
            finish_android_download_error(
                &inner,
                my_op_id,
                &release.version.to_string(),
                text(
                    "Couldn’t store the downloaded update.",
                    "Kunde inte spara den hämtade uppdateringen.",
                ),
            );
            return;
        }

        let version_text = release.version.to_string();
        let temp = match client
            .download_verified(&release, &updates_dir, |progress| {
                let snapshot = {
                    let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.op_id == my_op_id
                        && matches!(guard.phase, UpdatePhase::Downloading { .. })
                    {
                        Some(set_phase(
                            &mut guard,
                            UpdatePhase::Downloading {
                                version: version_text.clone(),
                                percent: progress.percent(),
                            },
                        ))
                    } else {
                        None
                    }
                };
                if let Some(snapshot) = snapshot {
                    UPDATER.broadcast(snapshot);
                }
            })
            .await
        {
            Ok(temp) => temp,
            Err(err) => {
                finish_android_download_error(&inner, my_op_id, &version_text, err.user_message());
                return;
            }
        };

        // Synchronized commit point: cancellation and persistence are mutually exclusive.
        {
            let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.op_id != my_op_id || !matches!(guard.phase, UpdatePhase::Downloading { .. }) {
                drop(temp);
                return;
            }
            guard.active_task = None;
            let snapshot = set_phase(
                &mut guard,
                UpdatePhase::Installing {
                    version: version_text.clone(),
                },
            );
            drop(guard);
            UPDATER.broadcast(snapshot);
        }

        let dest = updates_dir.join(format!("sparrow-{}.apk", release.version));
        let persisted = tokio::task::spawn_blocking(move || {
            fs::remove_file(&dest).ok();
            temp.persist(&dest)
                .map(|_| dest)
                .map_err(|_| UpdateError::Storage)
        })
        .await
        .unwrap_or(Err(UpdateError::Storage));

        let (snapshot, auto_install_host) = {
            let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.op_id != my_op_id {
                if let Ok(path) = persisted {
                    fs::remove_file(path).ok();
                }
                return;
            }
            match persisted {
                Ok(path) => {
                    guard.staged = Some(StagedApk {
                        version: release.version,
                        sha256: release.sha256,
                        path,
                        install_when_ready: automatic,
                    });
                    let eligible_host = guard.sessions.eligible_resumed_host();
                    let snapshot = set_phase(
                        &mut guard,
                        UpdatePhase::ReadyToInstall {
                            version: version_text,
                        },
                    );
                    (snapshot, eligible_host)
                }
                Err(err) => {
                    let snapshot = set_phase(
                        &mut guard,
                        UpdatePhase::Failed {
                            version: Some(version_text),
                            message: err.user_message(),
                        },
                    );
                    (snapshot, None)
                }
            }
        };
        UPDATER.broadcast(snapshot);

        if automatic {
            install_automatically();
        } else if let Some(host_id) = auto_install_host {
            begin_install_or_request_permission(host_id, false);
        }
    });
    let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.op_id != my_op_id {
        handle.abort();
    } else if matches!(guard.phase, UpdatePhase::Downloading { .. }) {
        guard.active_task = Some((my_op_id, handle.abort_handle()));
    }
}

fn finish_android_download_error(
    inner: &Arc<Mutex<UpdaterInner>>,
    my_op_id: u64,
    version: &str,
    message: Text,
) {
    let snapshot = {
        let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.op_id != my_op_id {
            return;
        }
        if guard
            .active_task
            .as_ref()
            .is_some_and(|(id, _)| *id == my_op_id)
        {
            guard.active_task = None;
        }
        set_phase(
            &mut guard,
            UpdatePhase::Failed {
                version: Some(version.to_owned()),
                message,
            },
        )
    };
    UPDATER.broadcast(snapshot);
}

pub(super) fn cancel_update() {
    let (snapshot, session_to_abandon) = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(guard.phase, UpdatePhase::Downloading { .. }) {
            return;
        }
        guard.op_id = guard.op_id.wrapping_add(1);
        guard.skipped = guard.available.as_ref().map(|r| r.version);
        if let Some((_, task)) = guard.active_task.take() {
            task.abort();
        }
        let session = guard.sessions.cancel();
        if let Some(staged) = guard.staged.take() {
            fs::remove_file(&staged.path).ok();
        }
        let next_phase = match &guard.available {
            Some(release) => UpdatePhase::Available {
                version: release.version.to_string(),
            },
            None => UpdatePhase::Idle,
        };
        (set_phase(&mut guard, next_phase), session)
    };
    if let Some(session_id) = session_to_abandon {
        activity::abandon_update_session(session_id);
    }
    UPDATER.broadcast(snapshot);
}

pub(super) fn finish_update(host_id: u64) {
    begin_install_or_request_permission(host_id, true);
}

/// Installing without a dialog closes Zippa, so nobody may be using it.
fn viewer_is_away(sessions: &InstallSessionTracker) -> bool {
    sessions.in_background() && !playback::is_casting()
}

/// Installs a finished automatic download once it is a good moment. Without a confirmation
/// dialog that is after the viewer left. With one, it is while the Guide is showing.
pub(super) fn install_automatically() {
    let (away, host) = {
        let guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !guard
            .staged
            .as_ref()
            .is_some_and(|staged| staged.install_when_ready)
            || !matches!(guard.phase, UpdatePhase::ReadyToInstall { .. })
            || !CATALOG.automatic_updates()
        {
            return;
        }
        (
            viewer_is_away(&guard.sessions),
            guard.sessions.eligible_resumed_host(),
        )
    };
    let unattended = activity::can_install_unattended();
    if unattended && away {
        stage_install(true);
    } else if !unattended && let Some(host_id) = host {
        begin_install_or_request_permission(host_id, false);
    }
}

fn begin_install_or_request_permission(host_id: u64, user_initiated: bool) {
    let can_install = activity::can_request_package_installs(host_id);
    if !can_install {
        let can_open_settings = activity::can_open_unknown_sources_settings(host_id);
        // Publish PermissionRequired BEFORE posting the settings launch so a fast
        // main-thread failure callback (`on_settings_launch_failed`) cannot race ahead of it.
        let snapshot = {
            let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(version) = guard
                .staged
                .as_ref()
                .map(|s| s.version.to_string())
                .or_else(|| guard.available.as_ref().map(|a| a.version.to_string()))
            else {
                return;
            };
            set_phase(
                &mut guard,
                UpdatePhase::PermissionRequired {
                    version,
                    can_open_settings,
                },
            )
        };
        UPDATER.broadcast(snapshot);
        if user_initiated && can_open_settings && !activity::open_unknown_sources_settings(host_id)
        {
            on_settings_launch_failed();
        }
        return;
    }

    let pending_session = UPDATER
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .pending_confirmation();
    if let Some(session_id) = pending_session {
        if activity::launch_pending_update_confirmation(host_id, session_id) {
            // Wait for Android's main-thread claim + acknowledgement (`on_confirm_launched`)
            // before clearing pending confirmation so an Activity finishing mid-dispatch keeps it.
            return;
        }
        // Only abandon if still pending (never abandon a session already claimed by a replay).
        let abandoned = UPDATER
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sessions
            .abandon_unlaunched_pending(session_id);
        let Some(id) = abandoned else {
            return;
        };
        activity::abandon_update_session(id);
    }
    stage_install(false);
}

fn stage_install(unattended: bool) {
    let Some(runtime) = CATALOG.runtime().map(|rt| rt.handle().clone()) else {
        return;
    };

    let (apk_path, expected_sha, target_version) = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let has_staged = guard.staged.is_some();
        if !guard.sessions.begin_staging(has_staged) {
            return;
        }
        let Some(staged) = guard.staged.as_ref() else {
            guard.sessions.fail_staging();
            return;
        };
        let path = staged.path.clone();
        let sha = staged.sha256;
        let version = staged.version;
        let snapshot = set_phase(
            &mut guard,
            UpdatePhase::Installing {
                version: version.to_string(),
            },
        );
        drop(guard);
        UPDATER.broadcast(snapshot);
        (path, sha, version)
    };

    runtime.spawn_blocking(move || {
        if !verify_file_sha256(&apk_path, expected_sha) {
            let snapshot = {
                let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
                guard.sessions.fail_staging();
                guard.staged = None;
                fs::remove_file(&apk_path).ok();
                let next_phase = match &guard.available {
                    Some(release) => UpdatePhase::Available {
                        version: release.version.to_string(),
                    },
                    None => UpdatePhase::Failed {
                        version: None,
                        message: text(
                            "Downloaded update was cleared by the system. Download again.",
                            "Systemet tog bort den hämtade uppdateringen. Hämta den igen.",
                        ),
                    },
                };
                set_phase(&mut guard, next_phase)
            };
            UPDATER.broadcast(snapshot);
            return;
        }

        let session_id = match apk_path.to_str() {
            Some(path_str) => activity::stage_and_commit_update(
                path_str,
                i64::from(target_version.android_version_code()),
                unattended,
            ),
            None => -1,
        };
        if session_id == 0 {
            // The moment passed while the APK was being copied.
            let snapshot = {
                let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
                guard.sessions.fail_staging();
                set_phase(
                    &mut guard,
                    UpdatePhase::ReadyToInstall {
                        version: target_version.to_string(),
                    },
                )
            };
            UPDATER.broadcast(snapshot);
            install_automatically();
        } else if session_id < 0 {
            let snapshot = {
                let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
                guard.sessions.fail_staging();
                set_phase(
                    &mut guard,
                    UpdatePhase::Failed {
                        version: Some(target_version.to_string()),
                        message: text(
                            "Couldn’t start the Android installer.",
                            "Kunde inte starta Androids installationsprogram.",
                        ),
                    },
                )
            };
            UPDATER.broadcast(snapshot);
        }
    });
}

/// Called synchronously from `AppUpdater.stageAndCommitApk` BEFORE `session.commit()`.
/// Refuses an unattended install when the viewer came back while the APK was being copied.
pub(super) fn register_install_session(session_id: i32, unattended: bool) -> bool {
    let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
    if (unattended && !viewer_is_away(&guard.sessions))
        || !guard.sessions.register_session(session_id)
    {
        return false;
    }
    if let Some(staged) = &mut guard.staged {
        staged.install_when_ready = false;
    }
    true
}

/// Atomically claims a pending confirmation on Android's main thread immediately before
/// launching the OS dialog, re-verifying live foreground eligibility (not Watch/fullscreen).
pub(super) fn claim_pending_confirmation(host_id: u64, session_id: i32) -> bool {
    UPDATER
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .claim_pending_confirmation(host_id, session_id)
}

/// Called from Android's main thread once `startActivity(confirmIntent)` actually succeeds.
pub(super) fn on_confirm_launched(session_id: i32) {
    let snapshot = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !guard.sessions.is_committed(session_id) {
            return;
        }
        let Some(staged) = &guard.staged else {
            return;
        };
        let version = staged.version.to_string();
        set_phase(&mut guard, UpdatePhase::Installing { version })
    };
    UPDATER.broadcast(snapshot);
}

/// Called from Android's main thread when `startActivity` fails AFTER claiming the session.
pub(super) fn on_confirm_launch_failed(session_id: i32) {
    let (abandoned, snapshot) = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let abandoned = guard.sessions.fail_claimed_confirmation(session_id);
        if abandoned.is_none() {
            return;
        }
        let next_phase = match &guard.staged {
            Some(staged) => UpdatePhase::ReadyToInstall {
                version: staged.version.to_string(),
            },
            None => guard.phase.clone(),
        };
        (abandoned, set_phase(&mut guard, next_phase))
    };
    if let Some(id) = abandoned {
        activity::abandon_update_session(id);
    }
    UPDATER.broadcast(snapshot);
}

/// Called from Android's main thread when `openUnknownSourcesSettings` throws on launch.
pub(super) fn on_settings_launch_failed() {
    let snapshot = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let UpdatePhase::PermissionRequired {
            version,
            can_open_settings: true,
        } = &guard.phase
        else {
            return;
        };
        let version = version.clone();
        set_phase(
            &mut guard,
            UpdatePhase::PermissionRequired {
                version,
                can_open_settings: false,
            },
        )
    };
    UPDATER.broadcast(snapshot);
}

/// Called by `UpdateInstallReceiver` via JNI when `PackageInstaller.Session` delivers status.
pub(super) fn on_install_status(session_id: i32, outcome: i32, has_confirm_intent: bool) {
    let mapped = match outcome {
        OUTCOME_PENDING_USER_ACTION => {
            InstallCallbackOutcome::PendingUserAction { has_confirm_intent }
        }
        OUTCOME_SUCCESS => InstallCallbackOutcome::Success,
        OUTCOME_ABORTED => InstallCallbackOutcome::Aborted,
        _ => InstallCallbackOutcome::Failed,
    };

    let (launch, snapshot) = {
        let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.sessions.handle_callback(session_id, mapped) {
            InstallCallbackAction::Ignore => return,
            InstallCallbackAction::LaunchConfirmation {
                host_id,
                session_id,
            } => (Some((host_id, session_id)), None),
            InstallCallbackAction::WaitReadyToInstall => {
                let next_phase = match &guard.staged {
                    Some(staged) => UpdatePhase::ReadyToInstall {
                        version: staged.version.to_string(),
                    },
                    None => guard.phase.clone(),
                };
                (None, Some(set_phase(&mut guard, next_phase)))
            }
            InstallCallbackAction::Completed => {
                if let Some(staged) = guard.staged.take() {
                    fs::remove_file(&staged.path).ok();
                }
                guard.available = None;
                (None, Some(set_phase(&mut guard, UpdatePhase::UpToDate)))
            }
            InstallCallbackAction::AbortedReadyToInstall => {
                let next_phase = match &guard.staged {
                    Some(staged) => UpdatePhase::ReadyToInstall {
                        version: staged.version.to_string(),
                    },
                    None => match &guard.available {
                        Some(release) => UpdatePhase::Available {
                            version: release.version.to_string(),
                        },
                        None => UpdatePhase::Idle,
                    },
                };
                (None, Some(set_phase(&mut guard, next_phase)))
            }
            InstallCallbackAction::Failed => {
                let version = guard
                    .staged
                    .as_ref()
                    .map(|s| s.version.to_string())
                    .or_else(|| guard.available.as_ref().map(|a| a.version.to_string()));
                if let Some(staged) = guard.staged.take() {
                    fs::remove_file(&staged.path).ok();
                }
                (
                    None,
                    Some(set_phase(
                        &mut guard,
                        UpdatePhase::Failed {
                            version,
                            message: text(
                                "Android couldn’t install the update.",
                                "Android kunde inte installera uppdateringen.",
                            ),
                        },
                    )),
                )
            }
        }
    };

    if let Some((host_id, session_id)) = launch {
        launch_or_recover_confirmation(host_id, session_id);
    }

    if let Some(snapshot) = snapshot {
        UPDATER.broadcast(snapshot);
    }
}

fn launch_or_recover_confirmation(host_id: u64, session_id: i32) {
    if !activity::launch_pending_update_confirmation(host_id, session_id) {
        let (abandoned, snapshot) = {
            let mut guard = UPDATER.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let abandoned = guard.sessions.abandon_unlaunched_pending(session_id);
            if abandoned.is_none() {
                return;
            }
            let next_phase = match &guard.staged {
                Some(staged) => UpdatePhase::ReadyToInstall {
                    version: staged.version.to_string(),
                },
                None => guard.phase.clone(),
            };
            (abandoned, set_phase(&mut guard, next_phase))
        };
        if let Some(id) = abandoned {
            activity::abandon_update_session(id);
        }
        UPDATER.broadcast(snapshot);
    }
}

fn verify_file_sha256(path: &Path, expected: [u8; 32]) -> bool {
    File::open(path)
        .and_then(|mut file| sha256_reader(&mut file))
        .is_ok_and(|digest| digest == expected)
}
