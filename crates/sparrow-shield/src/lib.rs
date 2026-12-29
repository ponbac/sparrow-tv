//! Android entry points for the Zippa Shield development host.
#![cfg(target_os = "android")]
#![allow(
    unsafe_code,
    reason = "Export JNI entry points and register Rune with ART"
)]

mod activity;
mod android_player;
mod cast;
mod pipeline_cache_mirror;
mod playback;
mod updater;

use std::sync::PoisonError;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

use jni::{
    EnvUnowned,
    errors::{Error, LogErrorAndDefault},
    objects::{JObject, JString},
    sys::{jboolean, jlongArray, jstring},
};
use sparrow_core::{BackgroundRefreshCancel, BackgroundRefreshResult, Clock};
use sparrow_guide_rune::{Guide, HostEvent, UpdateCommand};
use sparrow_guide_session::{FormFactor, UpdateSnapshot, catalog::Catalog};
use std::sync::atomic::{AtomicU64, Ordering};
// Rune calls open_guide synchronously from the RuneView constructor on the UI thread.
thread_local! {
    static NEXT_HOST: std::cell::Cell<Option<(u64, FormFactor, bool)>> = const { std::cell::Cell::new(None) };
}
type Events = Box<dyn Fn(HostEvent) + Send>;
static EVENTS: Mutex<Option<(u64, Events)>> = Mutex::new(None);
static OPENED: AtomicU64 = AtomicU64::new(0);

fn picture_event(id: u64, apply: impl FnOnce(&mut Guide) + Send + 'static) {
    if let Some((host, send)) = &*EVENTS.lock().unwrap_or_else(PoisonError::into_inner)
        && *host == id
    {
        send(HostEvent::Intent(Box::new(apply)));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldPlayback_nativePicturePlaced(
    _: EnvUnowned,
    _: JObject,
    host: i64,
    fullscreen: jboolean,
) {
    picture_event(host as u64, move |guide| guide.picture_placed(fullscreen));
}

fn broadcast_update(snapshot: UpdateSnapshot) {
    if let Some((_, send)) = &*EVENTS.lock().unwrap_or_else(PoisonError::into_inner) {
        send(HostEvent::Update(snapshot));
    }
}

fn open_guide() {
    let Some((id, form, supports_pip)) = NEXT_HOST.take() else {
        return;
    };
    // Rune reports the real size only after the first frames. A TV is always 960dp wide.
    let size = match form {
        FormFactor::Television => (960., 540.),
        _ => (1280., 720.),
    };
    let mut guide = Guide::for_host(Arc::clone(&CATALOG), None, size, id, form);
    if form == FormFactor::Handheld {
        guide.on_immersive(move |active| activity::set_immersive(id, active));
        if supports_pip {
            guide.on_picture_in_picture(move || activity::enter_picture_in_picture(id));
        }
    }
    guide.enable_media_controls();
    guide.on_install_prompt(move |eligible| updater::set_prompt_eligible(id, eligible));
    // Publish the route atomically with the initial snapshot so a completed download
    // cannot land between reading the updater and subscribing the new Activity.
    let mut events = EVENTS.lock().unwrap_or_else(PoisonError::into_inner);
    let send = guide.attach_host(updater::snapshot(), move |command| match command {
        UpdateCommand::Check { manual } => updater::check_for_update(manual),
        UpdateCommand::Start { automatic } => updater::start_update(automatic),
        UpdateCommand::Cancel => updater::cancel_update(),
        UpdateCommand::Finish => updater::finish_update(id),
    });
    *events = Some((id, Box::new(send)));
    drop(events);
    OPENED.fetch_add(1, Ordering::Relaxed);
    guide.app().transparent(true).run();
}

#[unsafe(no_mangle)]
unsafe extern "system" fn JNI_OnLoad(vm: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> i32 {
    // SAFETY: ART supplies its JavaVM for this library load.
    let version = unsafe { rune::__android::jni_on_load(vm, open_guide) };
    // Rune installs process-wide logcat forwarding. Restore private output before
    // starting the catalog or accepting any user input.
    use std::os::fd::AsRawFd;
    let Ok(sink) = std::fs::File::options().write(true).open("/dev/null") else {
        return -1;
    };
    for fd in [1, 2] {
        // SAFETY: sink remains open through both duplications.
        if unsafe { libc::dup2(sink.as_raw_fd(), fd) } < 0 {
            return -1;
        }
    }
    init_logging();
    version
}

static CATALOG: LazyLock<Arc<Catalog>> =
    LazyLock::new(|| Arc::new(Catalog::new(Some(Arc::new(playback::ShieldPlayback)))));

static BACKGROUND_RUNS: LazyLock<Mutex<HashMap<u64, BackgroundRefreshCancel>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn form_factor(television: jboolean) -> FormFactor {
    if television {
        FormFactor::Television
    } else {
        FormFactor::Handheld
    }
}

fn init_logging() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Warn)
            // Dependency diagnostics can include private Source metadata.
            .with_filter(
                android_logger::FilterBuilder::new()
                    .filter_level(log::LevelFilter::Off)
                    .filter_module("sparrow_shield", log::LevelFilter::Warn)
                    .filter_module("sparrow_guide_rune", log::LevelFilter::Warn)
                    .build(),
            )
            .with_tag("SparrowShield"),
    );
    // Panic payloads can include transport context. Only log the Rust location.
    std::panic::set_hook(Box::new(|panic| {
        if sparrow_channel_icons::is_contained_icon_decode_panic()
            || sparrow_cast::is_contained_panic()
        {
            return;
        }
        if let Some(location) = panic.location() {
            let file = Path::new(location.file())
                .file_name()
                .and_then(|file| file.to_str())
                .unwrap_or("Rust source");
            log::error!("fatal Rust error at {file}:{}", location.line());
        } else {
            log::error!("fatal Rust error");
        }
        std::process::abort();
    }));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativePrewarm<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    cache_dir: JString<'local>,
) {
    let cache_root = env
        .with_env_no_catch(|env| -> Result<_, Error> {
            let path = cache_dir
                .try_to_string(env)
                .ok()
                .map(PathBuf::from)
                .filter(|path| path.is_absolute());
            if env.exception_check() {
                env.exception_clear();
            }
            Ok(path)
        })
        .resolve::<LogErrorAndDefault>();
    if let Some(cache) = cache_root {
        pipeline_cache_mirror::restore(&cache);
        pipeline_cache_mirror::register_cache_root(cache.clone());
        rune::android::set_cache_dir(cache);
    }
    rune::embed::prewarm();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeStart<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    application_context: JObject<'local>,
    data_dir: JString<'local>,
    cache_dir: JString<'local>,
    version_name: JString<'local>,
    release_build: jboolean,
    television: jboolean,
) {
    let start_info = env
        .with_env_no_catch(|env| -> Result<_, Error> {
            let result = (|| {
                let data_root = PathBuf::from(data_dir.try_to_string(env).ok()?);
                let cache_root = cache_dir
                    .try_to_string(env)
                    .ok()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute());
                if let Some(cache) = cache_root.clone() {
                    pipeline_cache_mirror::restore(&cache);
                    pipeline_cache_mirror::register_cache_root(cache.clone());
                    rune::android::set_cache_dir(cache);
                }
                rune::embed::prewarm();
                activity::register_scheduler_context(env, &application_context).ok()?;
                activity::register_app_context(env, &application_context);
                rustls_platform_verifier::android::init_with_env(env, application_context).ok()?;
                let version = version_name.try_to_string(env).unwrap_or_default();
                data_root
                    .is_absolute()
                    .then_some((data_root, cache_root, version))
            })();
            if env.exception_check() {
                env.exception_clear();
            }
            Ok(result)
        })
        .resolve::<LogErrorAndDefault>();
    CATALOG.set_schedule_changed_listener(Arc::new(activity::reconcile_background_schedule));
    if let Some((data_root, cache_root, version)) = start_info {
        CATALOG.start(data_root, form_factor(television));
        if let Some(rt) = CATALOG.runtime() {
            let mirror_root = cache_root.clone();
            rt.spawn_blocking(move || {
                updater::init_once(cache_root, &version, release_build);
            });
            if let Some(cache) = mirror_root {
                rt.spawn(async move {
                    // Rune flushes newly compiled Vulkan pipeline caches asynchronously
                    // shortly after Frame 1 settles; mirror them so multi-UUID devices
                    // (Tegra X1) never lose a cached UUID even if force-stopped.
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    tokio::task::spawn_blocking(move || {
                        pipeline_cache_mirror::snapshot(&cache);
                    })
                    .await
                    .ok();
                });
            }
        } else {
            updater::init_once(cache_root, &version, release_build);
        }
    } else {
        CATALOG.set_start_failed();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeUpdateActivityResumed(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    can_install: jboolean,
) {
    updater::on_activity_resumed(id as u64, can_install);
    if let Some((owner, send)) = &*EVENTS.lock().unwrap_or_else(PoisonError::into_inner)
        && *owner == id as u64
    {
        send(HostEvent::RefreshInstallPrompt);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeUpdateActivityPaused(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    updater::on_activity_paused(id as u64);
    if let (Some(cache), Some(rt)) = (pipeline_cache_mirror::cache_root(), CATALOG.runtime()) {
        rt.spawn_blocking(move || {
            pipeline_cache_mirror::snapshot(&cache);
        });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeRegisterInstallSession(
    _: EnvUnowned,
    _: JObject,
    session_id: i32,
    unattended: jboolean,
) -> jboolean {
    updater::register_install_session(session_id, unattended)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeInstallStatus(
    _: EnvUnowned,
    _: JObject,
    session_id: i32,
    outcome: i32,
    has_confirm_intent: jboolean,
) {
    updater::on_install_status(session_id, outcome, has_confirm_intent);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeClaimPendingConfirmation(
    _: EnvUnowned,
    _: JObject,
    host_id: i64,
    session_id: i32,
) -> jboolean {
    updater::claim_pending_confirmation(host_id as u64, session_id)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeConfirmLaunched(
    _: EnvUnowned,
    _: JObject,
    session_id: i32,
) {
    updater::on_confirm_launched(session_id);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeConfirmLaunchFailed(
    _: EnvUnowned,
    _: JObject,
    session_id: i32,
) {
    updater::on_confirm_launch_failed(session_id);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSettingsLaunchFailed(
    _: EnvUnowned,
    _: JObject,
) {
    updater::on_settings_launch_failed();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeCatalogActive(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    active: jboolean,
) {
    CATALOG.set_active(id as u64, active);
    if active {
        updater::on_activity_started();
    } else {
        updater::on_activity_stopped();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeRegisterHost<'local>(
    mut env: EnvUnowned<'local>,
    owner: JObject<'local>,
    id: i64,
    television: jboolean,
    supports_pip: jboolean,
) {
    env.with_env_no_catch(|env| {
        activity::register(env, id as u64, &owner)?;
        NEXT_HOST.set(Some((id as u64, form_factor(television), supports_pip)));
        Ok::<_, Error>(())
    })
    .resolve::<LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeDestroy(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    finishing: jboolean,
) {
    let id = id as u64;
    CATALOG.host_destroyed(id, finishing);
    activity::unregister(id);
    EVENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take_if(|(host, _)| *host == id);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSnapshot(
    mut env: EnvUnowned,
    _: JObject,
) -> jstring {
    let live = EVENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some();
    let (catalog, subscriptions) = CATALOG.diagnostics();
    let bootstrap = CATALOG.bootstrap_diagnostics();
    let (guide, workflows) = CATALOG.guide_diagnostics();
    let (playback, playback_channel, fullscreen, decoded_frames) = playback::diagnostics();
    #[allow(unused_mut)]
    let mut snapshot = format!(
        "sparrow-shield-v3 phase={:?} generation_changes={} active={} refreshing={} https={:?} seed={:?} bootstrap_cache_hit={:?} raw_m3u_parses={} raw_epg_parses={} renderer=Rune guide_windows={} windows_opened={} catalog_subscriptions={} mode={:?} focus={} channel={:?} group_index={:?} programme_index={:?} pan_minutes={:?} first_row={} scroll_offset_units={} loaded_families={} page_status={:?} home_open={} search_open={} own_results={} hidden_results={} hidden_groups={} groups_open={} sources_open={} editor_open={} setup={} setup_focus={} playback={} playback_channel={:?} fullscreen={} decoded_frames={}",
        catalog.phase,
        catalog.generation_changes,
        catalog.active,
        catalog.refreshing,
        catalog.https,
        catalog.seed,
        bootstrap.cache_hit,
        bootstrap.raw_m3u_parses,
        bootstrap.raw_epg_parses,
        usize::from(live),
        OPENED.load(Ordering::Relaxed),
        subscriptions,
        guide.mode,
        guide.focus,
        guide.channel,
        guide.group_index,
        guide.programme_index,
        guide.pan_minutes,
        guide.first_row,
        guide.scroll_offset_units,
        guide.loaded_families,
        guide.page_status,
        workflows.home_open,
        workflows.search_open,
        workflows.own_results,
        workflows.hidden_results,
        workflows.hidden_groups,
        workflows.groups_open,
        workflows.sources_open,
        workflows.editor_open,
        workflows.setup,
        workflows.setup_focus,
        playback,
        playback_channel,
        fullscreen,
        decoded_frames,
    );
    #[cfg(feature = "fixture")]
    {
        use std::fmt::Write as _;
        if let Some((channel_name, programme_title)) = CATALOG.fixture_proof_summary() {
            write!(
                &mut snapshot,
                " fixture_channel={channel_name:?} fixture_programme={programme_title:?}"
            )
            .ok();
        }
    }
    env.with_env_no_catch(|env| Ok::<_, Error>(JString::from_str(env, snapshot)?.into_raw()))
        .resolve::<LogErrorAndDefault>()
}
struct BackgroundRunGuard(u64);

impl Drop for BackgroundRunGuard {
    fn drop(&mut self) {
        BACKGROUND_RUNS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CatalogRefreshJobService_nativeRegisterBackgroundRun(
    _: EnvUnowned,
    _: JObject,
    run_id: i64,
) {
    BACKGROUND_RUNS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(run_id as u64, BackgroundRefreshCancel::new());
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CatalogRefreshJobService_nativeCancelBackgroundRun(
    _: EnvUnowned,
    _: JObject,
    run_id: i64,
) {
    if let Some(cancel) = BACKGROUND_RUNS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&(run_id as u64))
        .cloned()
    {
        cancel.cancel();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CatalogRefreshJobService_nativeUnregisterBackgroundRun(
    _: EnvUnowned,
    _: JObject,
    run_id: i64,
) {
    BACKGROUND_RUNS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&(run_id as u64));
}

/// Runs one headless background catalog refresh and returns a 2-element
/// `long[]` `[configEpoch, playbackRecheckFloorMillis]`.
/// When any configured Source was skipped due to active playback, the returned
/// epoch and non-negative floor carry the 15-minute recheck deadline for that
/// exact configuration epoch; otherwise returns `[0, -1]`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CatalogRefreshJobService_nativeRunBackgroundRefresh<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    run_id: i64,
    application_context: JObject<'local>,
    data_dir: JString<'local>,
) -> jlongArray {
    let run_key = run_id as u64;
    let _guard = BackgroundRunGuard(run_key);
    let cancel = BACKGROUND_RUNS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&run_key)
        .cloned();
    let floor = match cancel {
        Some(cancel) if !cancel.is_cancelled() => {
            let data_root = env
                .with_env_no_catch(|env| -> Result<_, Error> {
                    let result = (|| {
                        rustls_platform_verifier::android::init_with_env(env, application_context)
                            .ok()?;
                        let data_root = PathBuf::from(data_dir.try_to_string(env).ok()?);
                        data_root.is_absolute().then_some(data_root)
                    })();
                    if result.is_none() && env.exception_check() {
                        env.exception_clear();
                    }
                    Ok(result)
                })
                .resolve::<LogErrorAndDefault>();
            if let Some(data_root) = data_root {
                let result = CATALOG.run_background_refresh(data_root, cancel);
                let floor_millis = |at| {
                    sparrow_core::SystemClock
                        .now()
                        .signed_duration_since(at)
                        .num_milliseconds()
                        .saturating_neg()
                        .max(0)
                };
                match result {
                    BackgroundRefreshResult::SkippedPlayback {
                        config_epoch,
                        next_attempt_at,
                    } => [config_epoch as i64, floor_millis(next_attempt_at)],
                    BackgroundRefreshResult::Completed {
                        config_epoch,
                        playback_recheck_at: Some(recheck_at),
                        ..
                    } => [config_epoch as i64, floor_millis(recheck_at)],
                    BackgroundRefreshResult::Completed { .. }
                    | BackgroundRefreshResult::SkippedFresh { .. }
                    | BackgroundRefreshResult::NotConfigured
                    | BackgroundRefreshResult::Cancelled => [0_i64, -1_i64],
                }
            } else {
                [0_i64, -1_i64]
            }
        }
        _ => [0_i64, -1_i64],
    };
    env.with_env_no_catch(|env| -> Result<_, Error> {
        let array = env.new_long_array(2)?;
        array.set_region(env, 0, &floor)?;
        Ok(array.into_raw())
    })
    .resolve::<LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CatalogRefreshScheduler_nativeCurrentScheduleIntent<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
) -> jlongArray {
    let (epoch, delay_millis) = CATALOG.schedule_intent_delay_millis();
    let values = [epoch as i64, delay_millis];
    env.with_env_no_catch(|env| -> Result<_, Error> {
        let array = env.new_long_array(2)?;
        array.set_region(env, 0, &values)?;
        Ok(array.into_raw())
    })
    .resolve::<LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_FixtureReceiver_nativeCommand(
    _: EnvUnowned,
    _: JObject,
    command: i32,
) -> jboolean {
    #[cfg(feature = "fixture")]
    return match command {
        1 => CATALOG
            .seed_fixture(
                "http://127.0.0.1:18108/catalog.m3u".into(),
                "http://127.0.0.1:18108/guide.xml".into(),
            )
            .is_some(),
        2 => CATALOG.probe_https("https://example.com/".into()),
        _ => false,
    };
    #[cfg(not(feature = "fixture"))]
    {
        let _ = command;
        false
    }
}

// PiP actions arrive while RuneView is paused and its surface may be detached.
#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativePictureTransport(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    play: jboolean,
) {
    use sparrow_installed_playback::tv::TvPlaybackCommand;
    if EVENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|(host, _)| *host == id as u64)
        && let Some(runner) = CATALOG.runner()
    {
        let command = if play {
            TvPlaybackCommand::Resume
        } else {
            TvPlaybackCommand::Pause
        };
        runner.commands().try_send(command).ok();
    }
}
