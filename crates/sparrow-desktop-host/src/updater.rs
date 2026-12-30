#![allow(
    unsafe_code,
    reason = "Linux AppImage replacement and relaunch use descriptor-relative libc calls"
)]

//! Self-updating Linux x86_64 AppImage support for `sparrow-desktop`.

use std::{
    env,
    ffi::{CString, OsString},
    fs::{self, File, Permissions},
    io::{Read, Seek, SeekFrom},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use sparrow_guide_session::{UpdatePhase, UpdateSnapshot};
use sparrow_language::{Text, text};
use sparrow_updater::{
    AvailableRelease, ProductVersion, ReleaseAssetKind, UpdateClient, UpdateError, sha256_reader,
};
use tokio::{runtime::Handle, sync::mpsc, task::AbortHandle};

const PRODUCT_VERSION_STR: &str = env!("SPARROW_PRODUCT_VERSION");
const FUSE_SUPER_MAGIC: i64 = 0x6573_5546;
const APPIMAGE_TYPE2_MAGIC: &[u8; 3] = b"AI\x02";
const ELF_MAGIC: &[u8; 4] = b"\x7fELF";

const REPLACE_FAILED: Text = text(
    "Couldn’t replace the AppImage on disk.",
    "Kunde inte ersätta AppImage-filen.",
);
const VERIFY_FAILED: Text = text(
    "Couldn’t verify the updated AppImage.",
    "Kunde inte kontrollera den uppdaterade AppImage-filen.",
);

const SCRUBBED_APPIMAGE_ENV: &[&str] = &[
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "APPIMAGE_EXTRACT_AND_RUN",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct InstalledReplacement {
    pub identity: FileIdentity,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AppImageTarget {
    pub path: PathBuf,
    pub parent: PathBuf,
    pub parent_identity: FileIdentity,
    pub file_name: OsString,
    pub baseline: FileIdentity,
    pub extract_and_run: bool,
}

/// Verified executable handle carried past window/Agent Control/mpv shutdown to final exec.
pub struct VerifiedRelaunch {
    fd: OwnedFd,
    path: PathBuf,
    extract_and_run: bool,
    user_args: Vec<OsString>,
}

pub fn product_version() -> ProductVersion {
    ProductVersion::parse(PRODUCT_VERSION_STR).expect("build.rs validates SPARROW_PRODUCT_VERSION")
}

pub struct DesktopUpdater {
    inner: Arc<Mutex<UpdaterInner>>,
    runtime: Option<Handle>,
    events: mpsc::UnboundedSender<UpdateSnapshot>,
    user_args: Vec<OsString>,
    relaunch_slot: Arc<Mutex<Option<VerifiedRelaunch>>>,
    quit_signal: mpsc::UnboundedSender<()>,
}

struct UpdaterInner {
    current: ProductVersion,
    target: Option<AppImageTarget>,
    client: Option<UpdateClient>,
    phase: UpdatePhase,
    revision: u64,
    available: Option<AvailableRelease>,
    installed: Option<InstalledReplacement>,
    /// The release whose download the viewer cancelled.
    skipped: Option<ProductVersion>,
    op_id: u64,
    startup_check_ran: bool,
    restarting: bool,
    /// `(op_id, manual)` while a release check is in flight so a manual check can join a silent one.
    in_flight_check: Option<(u64, bool)>,
    active_task: Option<(u64, AbortHandle)>,
}

impl DesktopUpdater {
    pub fn new(
        runtime: Option<Handle>,
        events: mpsc::UnboundedSender<UpdateSnapshot>,
        user_args: Vec<OsString>,
        relaunch_slot: Arc<Mutex<Option<VerifiedRelaunch>>>,
        quit_signal: mpsc::UnboundedSender<()>,
        disable_updates: bool,
    ) -> Self {
        let current = product_version();
        let target = (!disable_updates).then(detect_appimage_target).flatten();
        let client = target.as_ref().and_then(|_| build_update_client().ok());
        Self::from_parts(
            current,
            target,
            client,
            runtime,
            events,
            user_args,
            relaunch_slot,
            quit_signal,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        current: ProductVersion,
        target: Option<AppImageTarget>,
        client: Option<UpdateClient>,
        runtime: Option<Handle>,
        events: mpsc::UnboundedSender<UpdateSnapshot>,
        user_args: Vec<OsString>,
        relaunch_slot: Arc<Mutex<Option<VerifiedRelaunch>>>,
        quit_signal: mpsc::UnboundedSender<()>,
    ) -> Self {
        let phase = if target.is_some() && client.is_some() {
            UpdatePhase::Idle
        } else {
            UpdatePhase::Disabled
        };

        Self {
            inner: Arc::new(Mutex::new(UpdaterInner {
                current,
                target,
                client,
                phase,
                revision: 1,
                available: None,
                installed: None,
                skipped: None,
                op_id: 0,
                startup_check_ran: false,
                restarting: false,
                in_flight_check: None,
                active_task: None,
            })),
            runtime,
            events,
            user_args,
            relaunch_slot,
            quit_signal,
        }
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        let guard = self.inner.lock().unwrap();
        snapshot_from(&guard)
    }

    pub fn check_for_update(&self, manual: bool) {
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        let (client, current, my_op_id) = {
            let mut guard = self.inner.lock().unwrap();
            if guard.restarting
                || matches!(
                    guard.phase,
                    UpdatePhase::Disabled
                        | UpdatePhase::Checking
                        | UpdatePhase::Downloading { .. }
                        | UpdatePhase::Installing { .. }
                        | UpdatePhase::ReadyToRestart { .. }
                )
            {
                return;
            }
            if !manual && (guard.startup_check_ran || !matches!(guard.phase, UpdatePhase::Idle)) {
                return;
            }
            // If a silent check is already in flight, join it instead of spawning a second request.
            if let Some((check_op, was_manual)) = guard.in_flight_check {
                if manual && !was_manual {
                    guard.in_flight_check = Some((check_op, true));
                    let snapshot = set_phase(&mut guard, UpdatePhase::Checking);
                    self.events.send(snapshot).ok();
                }
                return;
            }
            let Some(client) = guard.client.clone() else {
                return;
            };
            if !manual {
                guard.startup_check_ran = true;
            }
            guard.op_id = guard.op_id.wrapping_add(1);
            let op_id = guard.op_id;
            guard.in_flight_check = Some((op_id, manual));
            if manual {
                let snapshot = set_phase(&mut guard, UpdatePhase::Checking);
                self.events.send(snapshot).ok();
            }
            (client, guard.current, op_id)
        };

        let inner = Arc::clone(&self.inner);
        let events = self.events.clone();
        let handle = runtime.spawn(async move {
            let result = client
                .check_latest(current, ReleaseAssetKind::LinuxAppImage)
                .await;
            let snapshot = {
                let mut guard = inner.lock().unwrap();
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
                        guard.available = Some(release);
                        UpdatePhase::Available { version }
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
                            UpdatePhase::Idle
                        }
                    }
                };
                set_phase(&mut guard, next_phase)
            };
            events.send(snapshot).ok();
        });
        let mut guard = self.inner.lock().unwrap();
        if guard.op_id != my_op_id {
            handle.abort();
        } else if guard.in_flight_check.is_some_and(|(id, _)| id == my_op_id) {
            guard.active_task = Some((my_op_id, handle.abort_handle()));
        }
    }

    pub fn start_update(&self, automatic: bool) {
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        let (client, target, release, my_op_id) = {
            let mut guard = self.inner.lock().unwrap();
            if guard.restarting
                || matches!(
                    guard.phase,
                    UpdatePhase::Disabled
                        | UpdatePhase::Downloading { .. }
                        | UpdatePhase::Installing { .. }
                        | UpdatePhase::ReadyToRestart { .. }
                )
            {
                return;
            }
            if automatic
                && (!matches!(guard.phase, UpdatePhase::Available { .. })
                    || guard.available.as_ref().map(|r| r.version) == guard.skipped)
            {
                return;
            }
            // If replacement already succeeded on disk, retry restart verification instead of
            // re-downloading against the original pre-update inode baseline.
            if guard.installed.is_some() {
                drop(guard);
                self.finish_update();
                return;
            }
            let (Some(client), Some(target), Some(release)) = (
                guard.client.clone(),
                guard.target.clone(),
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
            let snapshot = set_phase(
                &mut guard,
                UpdatePhase::Downloading {
                    version: release.version.to_string(),
                    percent: Some(0),
                },
            );
            self.events.send(snapshot).ok();
            (client, target, release, op_id)
        };

        let inner = Arc::clone(&self.inner);
        let events = self.events.clone();
        let handle = runtime.spawn(async move {
            let version_text = release.version.to_string();
            let lock_target = target.clone();
            let lock = match tokio::task::spawn_blocking(move || {
                ExclusiveLock::try_acquire(&lock_target.parent, lock_target.parent_identity)
            })
            .await
            {
                Ok(Ok(lock)) => lock,
                Ok(Err(message)) => {
                    finish_download_error(&inner, &events, my_op_id, &version_text, message);
                    return;
                }
                Err(_) => {
                    finish_download_error(
                        &inner,
                        &events,
                        my_op_id,
                        &version_text,
                        text(
                            "Couldn’t lock the AppImage folder.",
                            "Kunde inte låsa AppImage-filens mapp.",
                        ),
                    );
                    return;
                }
            };

            let temp = match client
                .download_verified(&release, &target.parent, |progress| {
                    let mut guard = inner.lock().unwrap();
                    if guard.op_id == my_op_id
                        && matches!(guard.phase, UpdatePhase::Downloading { .. })
                    {
                        let snapshot = set_phase(
                            &mut guard,
                            UpdatePhase::Downloading {
                                version: version_text.clone(),
                                percent: progress.percent(),
                            },
                        );
                        events.send(snapshot).ok();
                    }
                })
                .await
            {
                Ok(temp) => temp,
                Err(err) => {
                    finish_download_error(
                        &inner,
                        &events,
                        my_op_id,
                        &version_text,
                        err.user_message(),
                    );
                    return;
                }
            };

            // Synchronized commit point: cancellation and replacement are mutually exclusive.
            {
                let mut guard = inner.lock().unwrap();
                if guard.op_id != my_op_id
                    || !matches!(guard.phase, UpdatePhase::Downloading { .. })
                {
                    drop(temp);
                    drop(lock);
                    return;
                }
                guard.active_task = None;
                let snapshot = set_phase(
                    &mut guard,
                    UpdatePhase::Installing {
                        version: version_text.clone(),
                    },
                );
                events.send(snapshot).ok();
            }

            let expected_sha256 = release.sha256;
            let outcome = tokio::task::spawn_blocking(move || {
                let _held_lock = lock;
                replace_verified_appimage(&target, temp, expected_sha256)
            })
            .await
            .unwrap_or(Err(REPLACE_FAILED));

            let snapshot = {
                let mut guard = inner.lock().unwrap();
                if guard.op_id != my_op_id {
                    return;
                }
                let next_phase = match outcome {
                    Ok(installed) => {
                        guard.installed = Some(installed);
                        UpdatePhase::ReadyToRestart {
                            version: version_text,
                        }
                    }
                    Err(message) => UpdatePhase::Failed {
                        version: Some(version_text),
                        message,
                    },
                };
                set_phase(&mut guard, next_phase)
            };
            events.send(snapshot).ok();
        });

        let mut guard = self.inner.lock().unwrap();
        if guard.op_id != my_op_id {
            handle.abort();
        } else if matches!(guard.phase, UpdatePhase::Downloading { .. }) {
            guard.active_task = Some((my_op_id, handle.abort_handle()));
        }
    }

    pub fn cancel_update(&self) {
        let snapshot = {
            let mut guard = self.inner.lock().unwrap();
            if !matches!(guard.phase, UpdatePhase::Downloading { .. }) {
                return;
            }
            guard.op_id = guard.op_id.wrapping_add(1);
            guard.skipped = guard.available.as_ref().map(|r| r.version);
            if let Some((_, task)) = guard.active_task.take() {
                task.abort();
            }
            let next_phase = match &guard.available {
                Some(release) => UpdatePhase::Available {
                    version: release.version.to_string(),
                },
                None => UpdatePhase::Idle,
            };
            set_phase(&mut guard, next_phase)
        };
        self.events.send(snapshot).ok();
    }

    /// Validates the replaced AppImage (parent dir, identity, header, and full SHA-256) on a
    /// blocking worker while the UI stays responsive, then hands the verified descriptor to
    /// post-shutdown relaunch and requests quit.
    pub fn finish_update(&self) {
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        let (target, installed) = {
            let mut guard = self.inner.lock().unwrap();
            if guard.restarting {
                return;
            }
            let (Some(target), Some(installed)) = (guard.target.clone(), guard.installed) else {
                return;
            };
            guard.restarting = true;
            (target, installed)
        };

        let inner = Arc::clone(&self.inner);
        let events = self.events.clone();
        let relaunch_slot = Arc::clone(&self.relaunch_slot);
        let quit_signal = self.quit_signal.clone();
        let user_args = self.user_args.clone();

        runtime.spawn_blocking(
            move || match open_verified_replacement(&target, installed) {
                Ok(fd) => {
                    *relaunch_slot.lock().unwrap() = Some(VerifiedRelaunch {
                        fd,
                        path: target.path,
                        extract_and_run: target.extract_and_run,
                        user_args,
                    });
                    quit_signal.send(()).ok();
                }
                Err(message) => {
                    let snapshot = {
                        let mut guard = inner.lock().unwrap();
                        guard.restarting = false;
                        let version = guard.available.as_ref().map(|r| r.version.to_string());
                        set_phase(&mut guard, UpdatePhase::Failed { version, message })
                    };
                    events.send(snapshot).ok();
                }
            },
        );
    }
}

fn set_phase(inner: &mut UpdaterInner, phase: UpdatePhase) -> UpdateSnapshot {
    inner.revision = inner.revision.wrapping_add(1).max(1);
    inner.phase = phase;
    snapshot_from(inner)
}

fn finish_download_error(
    inner: &Arc<Mutex<UpdaterInner>>,
    events: &mpsc::UnboundedSender<UpdateSnapshot>,
    my_op_id: u64,
    version: &str,
    message: Text,
) {
    let snapshot = {
        let mut guard = inner.lock().unwrap();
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
    events.send(snapshot).ok();
}

fn snapshot_from(inner: &UpdaterInner) -> UpdateSnapshot {
    UpdateSnapshot {
        revision: inner.revision,
        current_version: Some(inner.current.to_string()),
        phase: inner.phase.clone(),
    }
}

fn build_update_client() -> Result<UpdateClient, UpdateError> {
    #[cfg(all(debug_assertions, feature = "loopback-update"))]
    if let Ok(base) = env::var("SPARROW_LOOPBACK_UPDATE_BASE_URL")
        && !base.is_empty()
    {
        return UpdateClient::new_loopback(&base);
    }
    UpdateClient::new_production()
}

fn detect_appimage_target() -> Option<AppImageTarget> {
    let appdir = env::var_os("APPDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)?;
    let appimage = env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)?;
    let current_exe = env::current_exe().ok()?;
    let fuse_mount = is_fuse_mount(&appdir);
    let runtime_exe = if fuse_mount {
        let meta = fs::symlink_metadata(&appimage).ok()?;
        let expected = FileIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        };
        fuse_daemon_matches_appimage(expected).then_some(expected)?
    } else {
        parent_exe_identity()?
    };
    let extract_and_run =
        env::var_os("APPIMAGE_EXTRACT_AND_RUN").is_some_and(|v| !v.is_empty()) || !fuse_mount;
    resolve_appimage_target(
        &appdir,
        &appimage,
        &current_exe,
        runtime_exe,
        extract_and_run,
    )
}

fn parent_exe_identity() -> Option<FileIdentity> {
    // SAFETY: getppid takes no arguments and has no caller preconditions.
    let ppid = unsafe { libc::getppid() };
    if ppid <= 0 {
        return None;
    }
    let meta = fs::metadata(format!("/proc/{ppid}/exe")).ok()?;
    Some(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

/// In FUSE mode, type2-runtime daemonizes its FUSE server and execs `AppRun` in the
/// original PID while sharing a keepalive pipe between them. Verify a same-UID FUSE
/// server shares one of our single-endpoint pipes and executes the exact `$APPIMAGE` inode.
fn fuse_daemon_matches_appimage(expected: FileIdentity) -> bool {
    use std::collections::HashMap;

    let self_pid = std::process::id();
    // SAFETY: geteuid has no caller preconditions.
    let self_uid = unsafe { libc::geteuid() };
    let mut pipe_counts: HashMap<String, usize> = HashMap::new();
    let Ok(self_fds) = fs::read_dir("/proc/self/fd") else {
        return false;
    };
    for entry in self_fds.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let target = target.to_string_lossy();
        if target.starts_with("pipe:[") {
            *pipe_counts.entry(target.into_owned()).or_insert(0) += 1;
        }
    }
    let external_pipes: Vec<String> = pipe_counts
        .into_iter()
        .filter_map(|(pipe, count)| (count == 1).then_some(pipe))
        .collect();
    if external_pipes.is_empty() {
        return false;
    }

    let Ok(procs) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in procs.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let proc_dir = entry.path();
        let Ok(meta) = fs::metadata(&proc_dir) else {
            continue;
        };
        if meta.uid() != self_uid {
            continue;
        }
        let Ok(exe_meta) = fs::metadata(proc_dir.join("exe")) else {
            continue;
        };
        if exe_meta.dev() != expected.dev || exe_meta.ino() != expected.ino {
            continue;
        }
        let Ok(fds) = fs::read_dir(proc_dir.join("fd")) else {
            continue;
        };
        let mut has_fuse = false;
        let mut shares_pipe = false;
        for fd in fds.flatten() {
            let Ok(target) = fs::read_link(fd.path()) else {
                continue;
            };
            let target = target.to_string_lossy();
            if target == "/dev/fuse" {
                has_fuse = true;
            } else if external_pipes.iter().any(|pipe| pipe == target.as_ref()) {
                shares_pipe = true;
            }
            if has_fuse && shares_pipe {
                return true;
            }
        }
    }
    false
}

fn is_fuse_mount(path: &Path) -> bool {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: All fields of Linux statfs admit zero initialization.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: The CString and writable statfs buffer live through the call.
    let rc = unsafe { libc::statfs(c_path.as_ptr(), &mut stat) };
    rc == 0 && stat.f_type == FUSE_SUPER_MAGIC
}

/// Ensures other unprivileged users cannot unlink or swap entries in `parent`:
/// either owned exclusively by the current user with no group/other write bits,
/// or a root-owned sticky directory (such as `/tmp`).
fn parent_meta_is_safe_for_uid(dir_uid: u32, mode: u32, euid: u32) -> bool {
    let owner_only_writable = dir_uid == euid && (mode & 0o022) == 0;
    let root_sticky = dir_uid == 0 && (mode & 0o1000) != 0;
    owner_only_writable || root_sticky
}

fn open_verified_parent_dir(
    parent: &Path,
    expected_identity: Option<FileIdentity>,
) -> Result<(OwnedFd, FileIdentity), Text> {
    let c_parent = CString::new(parent.as_os_str().as_bytes()).map_err(|_| {
        text(
            "AppImage folder path is invalid.",
            "Sökvägen till AppImage-filens mapp är ogiltig.",
        )
    })?;
    // SAFETY: The path is NUL-terminated and the flags require no mode argument.
    let raw_fd = unsafe {
        libc::open(
            c_parent.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(text(
            "Couldn’t open the AppImage folder.",
            "Kunde inte öppna AppImage-filens mapp.",
        ));
    }
    // SAFETY: The successful open returned a new descriptor with no other owner.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    // SAFETY: All fields of Linux stat admit zero initialization.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: The descriptor is owned here and st is writable for the call.
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
        return Err(text(
            "Couldn’t inspect the AppImage folder.",
            "Kunde inte läsa AppImage-filens mapp.",
        ));
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return Err(text(
            "AppImage parent path is not a directory.",
            "AppImage-filen ligger inte i en mapp.",
        ));
    }
    // SAFETY: geteuid has no caller preconditions.
    let euid = unsafe { libc::geteuid() };
    if !parent_meta_is_safe_for_uid(st.st_uid, st.st_mode, euid) {
        return Err(text(
            "AppImage folder is writable by other users.",
            "Andra användare kan skriva i AppImage-filens mapp.",
        ));
    }
    let identity = FileIdentity {
        dev: st.st_dev,
        ino: st.st_ino,
    };
    if let Some(expected) = expected_identity
        && identity != expected
    {
        return Err(text(
            "AppImage folder changed while updating.",
            "AppImage-filens mapp ändrades under uppdateringen.",
        ));
    }
    Ok((fd, identity))
}

fn fstatat_nofollow(dir_fd: &OwnedFd, name: &CString) -> Result<libc::stat, Text> {
    // SAFETY: All fields of Linux stat admit zero initialization.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: The directory, NUL-terminated name and writable stat buffer remain live.
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(text(
            "The AppImage is no longer at its original path.",
            "AppImage-filen ligger inte kvar där den låg.",
        ));
    }
    Ok(st)
}

fn resolve_appimage_target(
    appdir: &Path,
    appimage: &Path,
    current_exe: &Path,
    parent_exe: FileIdentity,
    extract_and_run: bool,
) -> Option<AppImageTarget> {
    if !appdir.is_absolute() || !appimage.is_absolute() {
        return None;
    }
    let expected_exe = fs::canonicalize(appdir.join("usr/bin/sparrow-desktop")).ok()?;
    let actual_exe = fs::canonicalize(current_exe).ok()?;
    if actual_exe != expected_exe {
        return None;
    }

    let parent = appimage.parent()?.to_path_buf();
    let file_name = appimage.file_name()?.to_os_string();
    let c_name = CString::new(file_name.as_bytes()).ok()?;
    let (parent_fd, parent_identity) = open_verified_parent_dir(&parent, None).ok()?;

    // SAFETY: The directory and CString stay live and the flags require no mode argument.
    let raw_fd = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return None;
    }
    // SAFETY: The successful open returned a new descriptor with no other owner.
    let mut file = unsafe { File::from_raw_fd(raw_fd) };
    // SAFETY: geteuid has no caller preconditions.
    let euid = unsafe { libc::geteuid() };
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file()
        || meta.len() == 0
        || meta.uid() != euid
        || (meta.mode() & 0o022) != 0
    {
        return None;
    }

    let baseline = FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
    };
    if baseline != parent_exe {
        return None;
    }

    if !has_appimage_type2_header(&mut file) {
        return None;
    }

    Some(AppImageTarget {
        path: appimage.to_path_buf(),
        parent,
        parent_identity,
        file_name,
        baseline,
        extract_and_run,
    })
}

fn has_appimage_type2_header(file: &mut File) -> bool {
    if file.seek(SeekFrom::Start(0)).is_err() {
        return false;
    }
    let mut header = [0u8; 16];
    file.read_exact(&mut header).is_ok()
        && &header[0..4] == ELF_MAGIC
        && &header[8..11] == APPIMAGE_TYPE2_MAGIC
}

struct ExclusiveLock {
    _file: File,
}

impl ExclusiveLock {
    fn try_acquire(parent: &Path, expected_parent: FileIdentity) -> Result<Self, Text> {
        let (parent_fd, _) = open_verified_parent_dir(parent, Some(expected_parent))?;
        // SAFETY: geteuid has no caller preconditions.
        let euid = unsafe { libc::geteuid() };
        let lock_name = CString::new(format!(".sparrow-update-{euid}.lock")).map_err(|_| {
            text(
                "Couldn’t construct update lock name.",
                "Kunde inte skapa ett namn på uppdateringens låsfil.",
            )
        })?;
        // SAFETY: The directory and CString stay live and O_CREAT is supplied a mode.
        let raw_fd = unsafe {
            libc::openat(
                parent_fd.as_raw_fd(),
                lock_name.as_ptr(),
                libc::O_CREAT | libc::O_RDWR | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if raw_fd < 0 {
            return Err(text(
                "Couldn’t write to the AppImage folder.",
                "Kunde inte skriva i AppImage-filens mapp.",
            ));
        }
        // SAFETY: The successful open returned a new descriptor with no other owner.
        let file = unsafe { File::from_raw_fd(raw_fd) };
        // SAFETY: The file owns the descriptor for the duration of flock.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(text(
                "Another update is already in progress.",
                "En annan uppdatering pågår redan.",
            ));
        }
        Ok(Self { _file: file })
    }
}

fn replace_verified_appimage(
    target: &AppImageTarget,
    mut temp: tempfile::NamedTempFile,
    expected_sha256: [u8; 32],
) -> Result<InstalledReplacement, Text> {
    let (parent_fd, _) = open_verified_parent_dir(&target.parent, Some(target.parent_identity))?;

    if !has_appimage_type2_header(temp.as_file_mut()) {
        return Err(text(
            "Downloaded file is not a valid AppImage.",
            "Den hämtade filen är ingen giltig AppImage-fil.",
        ));
    }

    let c_dest = CString::new(target.file_name.as_bytes()).map_err(|_| {
        text(
            "The AppImage filename is invalid.",
            "AppImage-filens namn är ogiltigt.",
        )
    })?;
    let dest_st = fstatat_nofollow(&parent_fd, &c_dest)?;
    // SAFETY: geteuid has no caller preconditions.
    let euid = unsafe { libc::geteuid() };
    if (dest_st.st_mode & libc::S_IFMT) != libc::S_IFREG
        || dest_st.st_uid != euid
        || (dest_st.st_mode & 0o022) != 0
        || dest_st.st_dev != target.baseline.dev
        || dest_st.st_ino != target.baseline.ino
    {
        return Err(text(
            "The AppImage changed while downloading. Update cancelled.",
            "AppImage-filen ändrades under hämtningen. Uppdateringen avbröts.",
        ));
    }

    // Derive ordinary permission bits at replacement time, strip group/other write bits,
    // and apply directly to the verified fd.
    let live_mode = ((dest_st.st_mode & 0o777) & !0o022) | 0o100;
    temp.as_file()
        .set_permissions(Permissions::from_mode(live_mode))
        .map_err(|_| {
            text(
                "Couldn’t set permissions on the downloaded update.",
                "Kunde inte ställa in behörigheter för den hämtade uppdateringen.",
            )
        })?;

    let temp_meta = temp.as_file().metadata().map_err(|_| {
        text(
            "Couldn’t verify the staged update.",
            "Kunde inte kontrollera den förberedda uppdateringen.",
        )
    })?;
    let temp_name = temp.path().file_name().ok_or(text(
        "Couldn’t resolve the staged update name.",
        "Kunde inte läsa namnet på den förberedda uppdateringen.",
    ))?;
    let c_temp = CString::new(temp_name.as_bytes()).map_err(|_| {
        text(
            "Staged update filename is invalid.",
            "Den förberedda uppdateringens filnamn är ogiltigt.",
        )
    })?;
    let entry_st = fstatat_nofollow(&parent_fd, &c_temp).map_err(|_| {
        text(
            "Staged update disappeared before replacement.",
            "Den förberedda uppdateringen försvann innan den kunde installeras.",
        )
    })?;
    if (entry_st.st_mode & libc::S_IFMT) != libc::S_IFREG
        || entry_st.st_dev != temp_meta.dev()
        || entry_st.st_ino != temp_meta.ino()
    {
        return Err(text(
            "Staged update changed before replacement.",
            "Den förberedda uppdateringen ändrades innan den kunde installeras.",
        ));
    }

    // SAFETY: The directory and both NUL-terminated names remain live through renameat.
    let rc = unsafe {
        libc::renameat(
            parent_fd.as_raw_fd(),
            c_temp.as_ptr(),
            parent_fd.as_raw_fd(),
            c_dest.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(REPLACE_FAILED);
    }

    // Disarm NamedTempFile cleanup now that the entry has been atomically renamed.
    temp.keep().ok();

    Ok(InstalledReplacement {
        identity: FileIdentity {
            dev: temp_meta.dev(),
            ino: temp_meta.ino(),
        },
        sha256: expected_sha256,
    })
}

fn open_verified_replacement(
    target: &AppImageTarget,
    expected: InstalledReplacement,
) -> Result<OwnedFd, Text> {
    let (parent_fd, _) = open_verified_parent_dir(&target.parent, Some(target.parent_identity))?;
    let c_dest = CString::new(target.file_name.as_bytes()).map_err(|_| {
        text(
            "The updated AppImage filename is invalid.",
            "Den uppdaterade AppImage-filens namn är ogiltigt.",
        )
    })?;
    // SAFETY: The directory and CString stay live and the flags require no mode argument.
    let raw_fd = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_dest.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(text(
            "The updated AppImage is no longer at its install path.",
            "Den uppdaterade AppImage-filen ligger inte kvar där den installerades.",
        ));
    }
    // SAFETY: The successful open returned a new descriptor with no other owner.
    let mut file = unsafe { File::from_raw_fd(raw_fd) };
    // SAFETY: geteuid has no caller preconditions.
    let euid = unsafe { libc::geteuid() };
    let meta = file.metadata().map_err(|_| VERIFY_FAILED)?;
    if !meta.file_type().is_file()
        || meta.uid() != euid
        || meta.dev() != expected.identity.dev
        || meta.ino() != expected.identity.ino
        || (meta.mode() & 0o100) == 0
        || (meta.mode() & 0o022) != 0
    {
        return Err(text(
            "The updated AppImage was modified after installation.",
            "Den uppdaterade AppImage-filen ändrades efter installationen.",
        ));
    }
    if !has_appimage_type2_header(&mut file) {
        return Err(text(
            "The updated AppImage failed header verification.",
            "Den uppdaterade AppImage-filen är ingen giltig AppImage-fil.",
        ));
    }
    if file.seek(SeekFrom::Start(0)).is_err() {
        return Err(VERIFY_FAILED);
    }
    let actual_sha256 = sha256_reader(&mut file).map_err(|_| VERIFY_FAILED)?;
    if actual_sha256 != expected.sha256 {
        return Err(text(
            "The updated AppImage contents changed after installation.",
            "Den uppdaterade AppImage-filens innehåll ändrades efter installationen.",
        ));
    }
    Ok(OwnedFd::from(file))
}

/// Replaces the current process with the already-verified AppImage descriptor after
/// the Guide, Agent Control, playback, and catalog shutdown have completed.
pub fn exec_verified_relaunch(relaunch: VerifiedRelaunch) -> ! {
    mark_extra_fds_cloexec();
    let argv = build_relaunch_argv(
        &relaunch.path,
        relaunch.extract_and_run,
        &relaunch.user_args,
    );
    let envp = build_relaunch_envp(env::vars_os());

    let mut argv_ptrs: Vec<*const libc::c_char> = argv.iter().map(|s| s.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());
    let mut envp_ptrs: Vec<*const libc::c_char> = envp.iter().map(|s| s.as_ptr()).collect();
    envp_ptrs.push(std::ptr::null());

    let empty = c"";
    // SAFETY: The fd and CStrings stay live and both pointer arrays are null-terminated.
    unsafe {
        libc::syscall(
            libc::SYS_execveat,
            relaunch.fd.as_raw_fd(),
            empty.as_ptr(),
            argv_ptrs.as_ptr(),
            envp_ptrs.as_ptr(),
            libc::AT_EMPTY_PATH,
        );
    }
    let err = std::io::Error::last_os_error();
    eprintln!("Couldn’t launch the updated Zippa AppImage: {err}");
    std::process::exit(1);
}

fn mark_extra_fds_cloexec() {
    let Ok(entries) = fs::read_dir("/proc/self/fd") else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(fd) = name.parse::<libc::c_int>() else {
            continue;
        };
        if fd < 3 {
            continue;
        }
        // SAFETY: F_GETFD takes no third argument and F_SETFD takes the integer flags below.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

fn build_relaunch_argv(path: &Path, extract_and_run: bool, user_args: &[OsString]) -> Vec<CString> {
    let mut out = Vec::with_capacity(user_args.len() + 2);
    out.push(CString::new(path.as_os_str().as_bytes()).expect("path has no NUL"));
    if extract_and_run {
        out.push(CString::new("--appimage-extract-and-run").unwrap());
    }
    for arg in user_args {
        if let Ok(c) = CString::new(arg.as_bytes()) {
            out.push(c);
        }
    }
    out
}

fn build_relaunch_envp<I>(vars: I) -> Vec<CString>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut out = Vec::new();
    for (key, value) in vars {
        if SCRUBBED_APPIMAGE_ENV
            .iter()
            .any(|scrubbed| key.as_bytes() == scrubbed.as_bytes())
        {
            continue;
        }
        let mut entry = Vec::with_capacity(key.len() + 1 + value.len());
        entry.extend_from_slice(key.as_bytes());
        entry.push(b'=');
        entry.extend_from_slice(value.as_bytes());
        if let Ok(c) = CString::new(entry) {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::{fs::OpenOptions, io::Write, time::Duration};

    use super::*;

    fn write_fake_appimage(path: &Path, payload: &[u8], mode: u32) -> (FileIdentity, [u8; 32]) {
        let mut bytes = Vec::from(&b"\x7fELF\x02\x01\x01\x00AI\x02\x00\x00\x00\x00\x00"[..]);
        bytes.extend_from_slice(payload);
        fs::write(path, &bytes).unwrap();
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
        let meta = fs::symlink_metadata(path).unwrap();
        let digest = sha256_reader(&mut &bytes[..]).unwrap();
        (
            FileIdentity {
                dev: meta.dev(),
                ino: meta.ino(),
            },
            digest,
        )
    }

    fn setup_fake_appdir(root: &Path) -> (PathBuf, PathBuf) {
        let appdir = root.join("mount");
        let bin_dir = appdir.join("usr/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("sparrow-desktop");
        fs::write(&exe, b"bin").unwrap();
        (appdir, exe)
    }

    #[test]
    fn product_version_matches_active_contract() {
        let version = product_version().to_string();
        #[cfg(all(debug_assertions, feature = "loopback-update"))]
        if let Ok(override_ver) = env::var("SPARROW_LOOPBACK_PRODUCT_VERSION")
            && !override_ver.is_empty()
        {
            assert_eq!(version, override_ver);
            return;
        }
        let pkg: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/package.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(pkg["version"].as_str().unwrap(), version);
    }

    #[test]
    fn parent_directory_safety_rejects_untrusted_sticky_and_shared_writable_dirs() {
        // Owner-only writable directory (0700 / 0755) is safe.
        assert!(parent_meta_is_safe_for_uid(1000, 0o40700, 1000));
        assert!(parent_meta_is_safe_for_uid(1000, 0o40755, 1000));
        // Root-owned sticky directory (/tmp, 1777) is safe.
        assert!(parent_meta_is_safe_for_uid(0, 0o41777, 1000));
        // Group- or world-writable non-sticky directory owned by self is rejected.
        assert!(!parent_meta_is_safe_for_uid(1000, 0o40775, 1000));
        assert!(!parent_meta_is_safe_for_uid(1000, 0o40777, 1000));
        // Sticky directory owned by another unprivileged user is rejected (owner can rename entries).
        assert!(!parent_meta_is_safe_for_uid(2000, 0o41777, 1000));
        // Sticky directory owned by self with world-writable bit is also rejected.
        assert!(!parent_meta_is_safe_for_uid(1000, 0o41777, 1000));
    }

    #[test]
    fn rejects_inherited_foreign_appimage_mismatched_parent_exe_and_unsafe_parent_dir() {
        let dir = tempfile::tempdir().unwrap();
        let (appdir, packaged_exe) = setup_fake_appdir(dir.path());
        let foreign_exe = dir.path().join("target-debug-sparrow");
        fs::write(&foreign_exe, b"dev").unwrap();

        let appimage = dir.path().join("Sparrow.AppImage");
        let (appimage_id, _) = write_fake_appimage(&appimage, b"v1", 0o700);
        let decoy = dir.path().join("OtherApp.AppImage");
        let _ = write_fake_appimage(&decoy, b"other", 0o755);

        // 1. Unpackaged binary inheriting foreign APPIMAGE/APPDIR is rejected.
        assert!(
            resolve_appimage_target(&appdir, &appimage, &foreign_exe, appimage_id, false).is_none()
        );

        // 2. Matching packaged binary + APPDIR, but APPIMAGE points to a different regular file
        //    than the parent runtime executable is rejected.
        assert!(
            resolve_appimage_target(&appdir, &decoy, &packaged_exe, appimage_id, false).is_none()
        );

        // 3. Symlink APPIMAGE is rejected.
        let link = dir.path().join("Sparrow-link.AppImage");
        std::os::unix::fs::symlink(&appimage, &link).unwrap();
        assert!(
            resolve_appimage_target(&appdir, &link, &packaged_exe, appimage_id, false).is_none()
        );

        // 4. World-writable non-sticky parent directory is rejected.
        let shared = dir.path().join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, Permissions::from_mode(0o777)).unwrap();
        let shared_appimage = shared.join("Sparrow.AppImage");
        let (shared_id, _) = write_fake_appimage(&shared_appimage, b"v1", 0o700);
        assert!(
            resolve_appimage_target(&appdir, &shared_appimage, &packaged_exe, shared_id, false)
                .is_none()
        );

        // 5. Group- or world-writable AppImage is rejected so other users cannot rewrite it.
        let writable = dir.path().join("Writable.AppImage");
        let (writable_id, _) = write_fake_appimage(&writable, b"v1", 0o775);
        assert!(
            resolve_appimage_target(&appdir, &writable, &packaged_exe, writable_id, false)
                .is_none()
        );

        // 6. Matching packaged binary + safe owner-only directory succeeds.
        assert!(
            resolve_appimage_target(&appdir, &appimage, &packaged_exe, appimage_id, false)
                .is_some()
        );
    }

    #[test]
    fn preserves_live_permissions_and_rejects_swapped_or_mutated_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let (appdir, packaged_exe) = setup_fake_appdir(dir.path());
        let appimage = dir.path().join("Sparrow.AppImage");
        let (baseline, _) = write_fake_appimage(&appimage, b"v1", 0o755);
        let target =
            resolve_appimage_target(&appdir, &appimage, &packaged_exe, baseline, false).unwrap();

        // Owner tightens permissions from 0755 -> 0700 after Zippa started.
        fs::set_permissions(&appimage, Permissions::from_mode(0o700)).unwrap();

        // Replace destination with a different inode before rename commits -> rejected.
        let swapped = dir.path().join("swapped.tmp");
        write_fake_appimage(&swapped, b"external", 0o700);
        fs::rename(&swapped, &appimage).unwrap();

        let v2_bytes = b"\x7fELF\x02\x01\x01\x00AI\x02\x00\x00\x00\x00\x00v2";
        let v2_sha = sha256_reader(&mut &v2_bytes[..]).unwrap();
        let mut temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        temp.write_all(v2_bytes).unwrap();
        let err = replace_verified_appimage(&target, temp, v2_sha).unwrap_err();
        assert!(
            err.get(sparrow_language::Language::English)
                .contains("changed")
        );

        // Capture new baseline, tighten 0755 -> 0700 again, and verify replacement preserves live 0700.
        fs::set_permissions(&appimage, Permissions::from_mode(0o755)).unwrap();
        let new_meta = fs::symlink_metadata(&appimage).unwrap();
        let target = resolve_appimage_target(
            &appdir,
            &appimage,
            &packaged_exe,
            FileIdentity {
                dev: new_meta.dev(),
                ino: new_meta.ino(),
            },
            false,
        )
        .unwrap();
        fs::set_permissions(&appimage, Permissions::from_mode(0o700)).unwrap();

        let mut temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        temp.write_all(v2_bytes).unwrap();
        let installed = replace_verified_appimage(&target, temp, v2_sha).unwrap();
        assert_eq!(
            fs::symlink_metadata(&appimage).unwrap().mode() & 0o777,
            0o700
        );

        // Verified restart handle succeeds while untouched.
        assert!(open_verified_replacement(&target, installed).is_ok());

        // Widening permissions to group/world-writable before Restart is rejected.
        fs::set_permissions(&appimage, Permissions::from_mode(0o775)).unwrap();
        assert!(open_verified_replacement(&target, installed).is_err());
        fs::set_permissions(&appimage, Permissions::from_mode(0o700)).unwrap();
        assert!(open_verified_replacement(&target, installed).is_ok());

        // In-place overwrite keeping the SAME inode and valid 16-byte header must fail SHA-256 check!
        {
            let mut file = OpenOptions::new().write(true).open(&appimage).unwrap();
            file.seek(SeekFrom::Start(16)).unwrap();
            file.write_all(b"XX").unwrap();
        }
        assert!(open_verified_replacement(&target, installed).is_err());

        // Deletion is also rejected.
        fs::remove_file(&appimage).unwrap();
        assert!(open_verified_replacement(&target, installed).is_err());
    }

    #[test]
    fn exclusive_lock_serializes_concurrent_updates() {
        let dir = tempfile::tempdir().unwrap();
        let meta = fs::symlink_metadata(dir.path()).unwrap();
        let parent_id = FileIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        };
        let first = ExclusiveLock::try_acquire(dir.path(), parent_id).unwrap();
        assert!(ExclusiveLock::try_acquire(dir.path(), parent_id).is_err());
        drop(first);
        assert!(ExclusiveLock::try_acquire(dir.path(), parent_id).is_ok());
    }

    #[test]
    fn manual_check_joins_slow_silent_check_without_duplicate_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::oneshot;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let (arrived_tx, mut arrived_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let release_rx = Arc::new(Mutex::new(Some(release_rx)));
        let requests = Arc::new(AtomicUsize::new(0));
        let req_srv = Arc::clone(&requests);

        let base = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let arrived = arrived_tx.clone();
                    let release_rx = Arc::clone(&release_rx);
                    let reqs = Arc::clone(&req_srv);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 512];
                        if !matches!(stream.read(&mut buf).await, Ok(1..)) { return; }
                        reqs.fetch_add(1, Ordering::SeqCst);
                        arrived.send(()).ok();
                        let rx = release_rx.lock().unwrap().take();
                        if let Some(rx) = rx {
                            rx.await.ok();
                        }
                        let body = format!(
                            "{}  Sparrow_0.11.4_x86_64.AppImage\n{}  Sparrow_0.11.4_universal.apk\n",
                            "a".repeat(64),
                            "b".repeat(64)
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        stream.write_all(resp.as_bytes()).await.ok();
                    });
                }
            });
            format!("http://{addr}/releases")
        });

        let dir = tempfile::tempdir().unwrap();
        let (appdir, packaged_exe) = setup_fake_appdir(dir.path());
        let appimage = dir.path().join("Sparrow.AppImage");
        let (baseline, _) = write_fake_appimage(&appimage, b"v1", 0o700);
        let target =
            resolve_appimage_target(&appdir, &appimage, &packaged_exe, baseline, false).unwrap();

        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let (quit_tx, _) = mpsc::unbounded_channel();
        let updater = DesktopUpdater::from_parts(
            ProductVersion::parse("0.11.4").unwrap(),
            Some(target),
            Some(UpdateClient::new_loopback(&base).unwrap()),
            Some(rt.handle().clone()),
            events_tx,
            Vec::new(),
            Arc::new(Mutex::new(None)),
            quit_tx,
        );

        // Start silent check, wait until the server receives it, then click manual Check -> joins.
        updater.check_for_update(false);

        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), arrived_rx.recv())
                .await
                .expect("silent check request should reach server")
                .expect("arrival signal");
            updater.check_for_update(true);

            let first = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
                .await
                .expect("joined manual check should emit Checking")
                .unwrap();
            assert!(matches!(
                first,
                UpdateSnapshot {
                    phase: UpdatePhase::Checking,
                    ..
                }
            ));
            assert_eq!(requests.load(Ordering::SeqCst), 1);

            release_tx.send(()).ok();
            let done = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
                .await
                .expect("joined check should complete")
                .unwrap();
            assert!(matches!(
                done,
                UpdateSnapshot {
                    phase: UpdatePhase::UpToDate,
                    ..
                }
            ));
            assert_eq!(requests.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn an_automatic_start_leaves_a_cancelled_release_to_the_viewer() {
        // Never driven, so a started download stays pending.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (appdir, packaged_exe) = setup_fake_appdir(dir.path());
        let appimage = dir.path().join("Sparrow.AppImage");
        let (baseline, _) = write_fake_appimage(&appimage, b"v1", 0o700);
        let updater = DesktopUpdater::from_parts(
            ProductVersion::parse("0.11.4").unwrap(),
            resolve_appimage_target(&appdir, &appimage, &packaged_exe, baseline, false),
            Some(UpdateClient::new_loopback("http://127.0.0.1:9/releases").unwrap()),
            Some(rt.handle().clone()),
            mpsc::unbounded_channel().0,
            Vec::new(),
            Arc::default(),
            mpsc::unbounded_channel().0,
        );
        let find = |version: &str| {
            let mut guard = updater.inner.lock().unwrap();
            guard.available = Some(AvailableRelease {
                version: ProductVersion::parse(version).unwrap(),
                kind: ReleaseAssetKind::LinuxAppImage,
                sha256: [0; 32],
            });
            guard.phase = UpdatePhase::Available {
                version: version.into(),
            };
        };
        let downloads = |automatic| {
            updater.start_update(automatic);
            matches!(updater.snapshot().phase, UpdatePhase::Downloading { .. })
        };

        find("0.11.5");
        assert!(downloads(true));
        updater.cancel_update();
        assert!(!downloads(true));
        assert!(downloads(false));
        updater.cancel_update();
        find("0.11.6");
        assert!(downloads(true), "a newer release starts again");
        updater.cancel_update();
        find("0.11.7");
        updater.inner.lock().unwrap().phase = UpdatePhase::Failed {
            version: Some("0.11.7".into()),
            message: text("Download failed", "Hämtningen misslyckades"),
        };
        assert!(!downloads(true), "the viewer retries a failed download");
    }

    #[test]
    fn relaunch_argv_and_envp_preserve_extract_mode_user_args_and_agent_control() {
        let argv = build_relaunch_argv(
            Path::new("/home/user/Sparrow.AppImage"),
            true,
            &[OsString::from("--data-dir"), OsString::from("/tmp/data")],
        );
        let argv_strs: Vec<&str> = argv.iter().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(
            argv_strs,
            vec![
                "/home/user/Sparrow.AppImage",
                "--appimage-extract-and-run",
                "--data-dir",
                "/tmp/data"
            ]
        );

        let envp = build_relaunch_envp([
            (OsString::from("APPDIR"), OsString::from("/tmp/.mount_old")),
            (OsString::from("APPIMAGE"), OsString::from("/old")),
            (
                OsString::from("LD_LIBRARY_PATH"),
                OsString::from("/old/lib"),
            ),
            (
                OsString::from("APPIMAGE_EXTRACT_AND_RUN"),
                OsString::from("1"),
            ),
            (
                OsString::from("SPARROW_AGENT_SOCKET"),
                OsString::from("/run/user/1000/sparrow.sock"),
            ),
            (
                OsString::from("SPARROW_DATA_DIR"),
                OsString::from("/tmp/data"),
            ),
        ]);
        let env_strs: Vec<&str> = envp.iter().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(
            env_strs,
            vec![
                "SPARROW_AGENT_SOCKET=/run/user/1000/sparrow.sock",
                "SPARROW_DATA_DIR=/tmp/data"
            ]
        );
    }
}
