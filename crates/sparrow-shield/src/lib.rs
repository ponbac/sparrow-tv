//! Android entry points for the Zippa Shield development host.
#![cfg(target_os = "android")]
#![allow(
    unsafe_code,
    reason = "Export JNI entry points and acquire Android native windows"
)]

mod activity;
mod android_player;
mod playback;
mod updater;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock, Mutex, Once, OnceLock},
    time::Instant,
};

use gpui::{AnyWindowHandle, App, AppContext, Global, QuitMode, WindowOptions};
use gpui_mobile::android::{host, jni as mobile_jni};
use jni::{
    EnvUnowned,
    errors::{Error, LogErrorAndDefault},
    objects::{JFloatArray, JIntArray, JObject, JString},
    sys::{jboolean, jlongArray, jstring},
};
use ndk::native_window::NativeWindow;
use sparrow_core::{BackgroundRefreshCancel, BackgroundRefreshResult, Clock};
use sparrow_guide_ui::{
    Catalog, DraftStatus, Edit, FieldEdit, GuideSurface, HostEvent, Insets, SourceEvent,
    UpdateSnapshot,
};
use tokio::sync::mpsc;

static CATALOG: LazyLock<Arc<Catalog>> =
    LazyLock::new(|| Arc::new(Catalog::new(Some(Arc::new(playback::ShieldPlayback)))));

static BACKGROUND_RUNS: LazyLock<Mutex<HashMap<u64, BackgroundRefreshCancel>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static INITIALIZE_LOGS: Once = Once::new();
static START_RENDERER: OnceLock<mpsc::UnboundedSender<host::HostId>> = OnceLock::new();

enum ActivityUpdate {
    AnimatorScale(f32),
    Window(host::HostId, HostEvent),
    Update(UpdateSnapshot),
}

pub(crate) fn broadcast_update(snapshot: UpdateSnapshot) {
    if let Some(sender) = ACTIVITY_EVENTS.get() {
        sender.send(ActivityUpdate::Update(snapshot)).ok();
    }
}

pub(crate) fn send_window_event(id: u64, event: HostEvent) {
    if let Some(sender) = ACTIVITY_EVENTS.get() {
        sender.send(ActivityUpdate::Window(id, event)).ok();
    }
}

static ACTIVITY_EVENTS: OnceLock<mpsc::UnboundedSender<ActivityUpdate>> = OnceLock::new();
static DIAGNOSTICS: Mutex<RendererSnapshot> = Mutex::new(RendererSnapshot {
    renderer: None,
    graphics_failed: false,
    gpui_windows: 0,
    windows_opened: 0,
    software: None,
    initial_window_ms: None,
    started: None,
});

#[derive(Clone, Copy)]
struct RendererSnapshot {
    renderer: Option<host::GpuOutcome>,
    graphics_failed: bool,
    gpui_windows: usize,
    windows_opened: u64,
    software: Option<bool>,
    initial_window_ms: Option<u128>,
    started: Option<Instant>,
}

#[derive(Default)]
struct ActivityWindows(HashMap<host::HostId, AnyWindowHandle>);

impl Global for ActivityWindows {}

fn init_logging() {
    INITIALIZE_LOGS.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Warn)
                // Dependency diagnostics can include private Source metadata.
                .with_filter(
                    android_logger::FilterBuilder::new()
                        .filter_level(log::LevelFilter::Off)
                        .filter_module("sparrow_shield", log::LevelFilter::Warn)
                        .filter_module("sparrow_guide_ui", log::LevelFilter::Warn)
                        .build(),
                )
                .with_tag("SparrowShield"),
        );
        // An unwind would kill the detached GPUI thread and leave its Activity alive.
        // Panic payloads can include transport context. Only log the Rust location.
        std::panic::set_hook(Box::new(|panic| {
            if sparrow_channel_icons::is_contained_icon_decode_panic() {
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
    });
}

// The GL backend can select an opaque RGB565 EGL window. Both Media3's
// z-order and the Guide's layout must agree on which surface is in front.
fn picture_above_guide() -> bool {
    matches!(
        DIAGNOSTICS.lock().unwrap().renderer,
        Some(host::GpuOutcome::Gl | host::GpuOutcome::GlAfterVulkanFailed)
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldPlayback_nativePictureAboveGuide(
    _: EnvUnowned,
    _: JObject,
) -> jboolean {
    picture_above_guide()
}

fn open_guide(id: u64, cx: &mut App) -> Option<AnyWindowHandle> {
    let activity = activity::registered(id)?;
    // gpui-mobile queues this Activity's window immediately before on_open_window.
    // Configure that exact surface, then leave it queued for cx.open_window.
    if !picture_above_guide()
        && let Some(platform) = mobile_jni::platform()
        && let Some(window) = platform.take_pending_window()
    {
        window.set_transparent(true);
        platform.set_pending_window(window);
    }
    match cx.open_window(WindowOptions::default(), |window, cx| {
        DIAGNOSTICS.lock().unwrap().software =
            window.gpu_specs().map(|specs| specs.is_software_emulated);
        cx.new(|cx| GuideSurface::new(Rc::new(activity), Arc::clone(&CATALOG), window, cx))
    }) {
        Ok(window) => Some(window.into()),
        Err(_) => {
            DIAGNOSTICS.lock().unwrap().graphics_failed = true;
            log::error!("Zippa Shield could not open its window");
            None
        }
    }
}

fn start_renderer() {
    START_RENDERER.get_or_init(|| {
        let (closed, mut destroyed) = mpsc::unbounded_channel();
        let (activity_events, mut activity_updates) = mpsc::unbounded_channel();
        ACTIVITY_EVENTS.set(activity_events).ok();
        DIAGNOSTICS.lock().unwrap().started = Some(Instant::now());
        host::on_gpu_outcome(|outcome| {
            let mut diagnostics = DIAGNOSTICS.lock().unwrap();
            match outcome {
                host::GpuOutcome::Failed => diagnostics.graphics_failed = true,
                backend => diagnostics.renderer = Some(backend),
            }
        });
        host::on_open_window(|id, cx| {
            if let Some(window) = open_guide(id, cx) {
                cx.global_mut::<ActivityWindows>().0.insert(id, window);
                activity::enable_key_routing(id);
                let mut diagnostics = DIAGNOSTICS.lock().unwrap();
                diagnostics.graphics_failed = false;
                diagnostics.gpui_windows = cx.windows().len();
                diagnostics.windows_opened += 1;
                if let Some(started) = diagnostics.started.take() {
                    diagnostics.initial_window_ms = Some(started.elapsed().as_millis());
                }
            }
        });
        host::start(move |cx| {
            // Android can destroy the last Activity and relaunch in this process.
            cx.set_quit_mode(QuitMode::Explicit);
            // Subpixel glyphs assume an opaque background and leave alpha untouched.
            cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
            sparrow_guide_ui::register_fonts(cx);
            cx.set_global(ActivityWindows::default());
            cx.spawn(async move |cx| {
                while let Some(id) = destroyed.recv().await {
                    cx.update(|cx| {
                        // The Android backend removes its window on HostDestroyed.
                        // Separately close GPUI's window so it releases the root view.
                        if let Some(window) = cx.global_mut::<ActivityWindows>().0.remove(&id) {
                            drop(window.update(cx, |_, window, _| window.remove_window()));
                            DIAGNOSTICS.lock().unwrap().gpui_windows = cx.windows().len();
                        }
                    });
                }
            })
            .detach();
            cx.spawn(async move |cx| {
                while let Some(update) = activity_updates.recv().await {
                    match update {
                        ActivityUpdate::AnimatorScale(scale) => cx.update(|cx| {
                            cx.set_reduce_motion(scale == 0.);
                        }),
                        ActivityUpdate::Window(id, event) => cx.update(|cx| {
                            let window = cx
                                .global::<ActivityWindows>()
                                .0
                                .get(&id)
                                .and_then(AnyWindowHandle::downcast::<GuideSurface>);
                            if let Some(window) = window {
                                drop(window.update(cx, |view, window, cx| {
                                    view.host_event(event, window, cx);
                                }));
                            }
                        }),
                        ActivityUpdate::Update(snapshot) => cx.update(|cx| {
                            let windows: Vec<_> = cx
                                .global::<ActivityWindows>()
                                .0
                                .values()
                                .filter_map(AnyWindowHandle::downcast::<GuideSurface>)
                                .collect();
                            for window in windows {
                                drop(window.update(cx, |view, window, cx| {
                                    view.host_event(
                                        HostEvent::Update(snapshot.clone()),
                                        window,
                                        cx,
                                    );
                                }));
                            }
                        }),
                    }
                }
            })
            .detach();
        });
        closed
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeStart<'local>(
    mut env: EnvUnowned<'local>,
    activity: JObject<'local>,
    application_context: JObject<'local>,
    data_dir: JString<'local>,
    cache_dir: JString<'local>,
    version_name: JString<'local>,
    release_build: jboolean,
) {
    init_logging();
    let start_info = env
        .with_env_no_catch(|env| -> Result<_, Error> {
            let result = (|| {
                mobile_jni::set_host_activity(env, &activity).ok()?;
                activity::register_scheduler_context(env, &application_context).ok()?;
                activity::register_app_context(env, &application_context);
                rustls_platform_verifier::android::init_with_env(env, application_context).ok()?;
                let data_root = PathBuf::from(data_dir.try_to_string(env).ok()?);
                let cache_root = cache_dir
                    .try_to_string(env)
                    .ok()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute());
                let version = version_name.try_to_string(env).unwrap_or_default();
                updater::init_once(cache_root, &version, release_build);
                data_root.is_absolute().then_some(data_root)
            })();
            if env.exception_check() {
                env.exception_clear();
            }
            Ok(result)
        })
        .resolve::<LogErrorAndDefault>();
    CATALOG.set_schedule_changed_listener(Arc::new(activity::reconcile_background_schedule));
    if let Some(data_root) = start_info {
        CATALOG.start(data_root);
    } else {
        CATALOG.set_start_failed();
    }
    start_renderer();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeUpdateActivityResumed(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    can_install: jboolean,
) {
    updater::on_activity_resumed(id as u64, can_install);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeUpdateActivityPaused(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    updater::on_activity_paused(id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeRegisterInstallSession(
    _: EnvUnowned,
    _: JObject,
    session_id: i32,
) -> jboolean {
    updater::register_install_session(session_id)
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
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeRegisterHost<'local>(
    mut env: EnvUnowned<'local>,
    owner: JObject<'local>,
    id: i64,
    television: jboolean,
    picture_in_picture: jboolean,
) {
    env.with_env_no_catch(|env| {
        activity::register(env, id as u64, &owner, television, picture_in_picture)
    })
    .resolve::<LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeInsets(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    top: i32,
    right: i32,
    bottom: i32,
    left: i32,
    ime: i32,
    density: f32,
) {
    let logical = |px: i32| px as f32 / density;
    let insets = Insets {
        top: logical(top),
        right: logical(right),
        bottom: logical(bottom),
        left: logical(left),
        ime: logical(ime),
    };
    if activity::update_insets(id as u64, insets) {
        enqueue_activity(id, HostEvent::Insets(insets));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeTouch<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    action: i32,
    index: i32,
    ids: JIntArray<'local>,
    positions: JFloatArray<'local>,
) -> jboolean {
    env.with_env_no_catch(|env| -> Result<_, Error> {
        let count = ids.len(env)?;
        let mut pointer_ids = vec![0; count];
        let mut coordinates = vec![0.; count * 2];
        ids.get_region(env, 0, &mut pointer_ids)?;
        positions.get_region(env, 0, &mut coordinates)?;
        let pointers: Vec<_> = pointer_ids
            .into_iter()
            .zip(coordinates.as_chunks::<2>().0)
            .map(|(id, &[x, y])| host::Pointer { id, x, y })
            .collect();
        Ok(host::motion_event(action as u32, index as usize, &pointers))
    })
    .resolve::<LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativePictureInPicture(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    active: jboolean,
) {
    enqueue_activity(id, HostEvent::PictureInPicture(active));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSurface<'local>(
    env: EnvUnowned<'local>,
    _: JObject<'local>,
    id: i64,
    surface: JObject<'local>,
    density: f32,
) {
    // SAFETY: JNI supplies this thread's environment and a live Surface for
    // this call. NativeWindow acquires its own reference before we return.
    let window = unsafe { NativeWindow::from_surface(env.as_raw() as _, surface.as_raw() as _) };
    if let Some(window) = window {
        host::surface_created(id as u64, window, density);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeReleaseSurface(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    host::surface_destroyed(id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeResume(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    host::resumed(id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativePause(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    host::paused(id as u64);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeDestroy(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    finishing: jboolean,
) {
    let id = id as host::HostId;
    CATALOG.host_destroyed(id, finishing);
    activity::unregister(id);
    host::host_destroyed(id);
    if let Some(closed) = START_RENDERER.get() {
        closed.send(id).ok();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldPlayback_nativePicturePlaced(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    enqueue_activity(id, HostEvent::PicturePlaced);
}

fn enqueue_activity(id: i64, event: HostEvent) {
    if let Some(events) = ACTIVITY_EVENTS.get() {
        events.send(ActivityUpdate::Window(id as u64, event)).ok();
    }
}

static PICTURE_REVEAL_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(240);

fn picture_reveal_duration() -> std::time::Duration {
    let millis = PICTURE_REVEAL_MS.load(std::sync::atomic::Ordering::Relaxed);
    std::time::Duration::from_millis(u64::from(millis))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeAnimatorScale(
    _: EnvUnowned,
    _: JObject,
    scale: f32,
    millis: i32,
) {
    PICTURE_REVEAL_MS.store(millis as u32, std::sync::atomic::Ordering::Relaxed);
    if let Some(events) = ACTIVITY_EVENTS.get() {
        events.send(ActivityUpdate::AnimatorScale(scale)).ok();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativePresented(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    enqueue_activity(id, HostEvent::Presented);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeBack(
    _: EnvUnowned,
    _: JObject,
    id: i64,
) {
    enqueue_activity(id, HostEvent::Back);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeHostKey(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    code: i32,
    action: i32,
    modifiers: i32,
    repeat: i32,
) {
    const ALT_CTRL_META: i32 = 0x02 | 0x1000 | 0x10000;
    let guide_shortcut = matches!(code, 19..=22) && modifiers & ALT_CTRL_META != 0;
    if action == 0 && !guide_shortcut {
        enqueue_activity(
            id,
            HostEvent::Key {
                key: activity::host_key(code),
                held: repeat > 0,
            },
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeEditorEvent<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    id: i64,
    generation: i64,
    event: i32,
    text: JString<'local>,
) {
    env.with_env_no_catch(|env| -> Result<(), Error> {
        let edit = match event {
            0 => Edit::Changed(text.try_to_string(env)?),
            1 => Edit::Committed(text.try_to_string(env)?),
            2 => Edit::Cancelled,
            3 => Edit::Rejected,
            _ => return Ok(()),
        };
        enqueue_activity(
            id,
            HostEvent::Edited {
                generation: generation as u64,
                edit,
            },
        );
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSourceDraftStatus(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    session: i64,
    attempt: i64,
    status: i32,
) {
    let status = match (attempt, status) {
        (0, 0) => DraftStatus::Opened,
        (0, 1) => DraftStatus::OpenRejected,
        (_, 2) => DraftStatus::SaveRejected {
            attempt: attempt as u64,
        },
        _ => return,
    };
    enqueue_activity(
        id,
        HostEvent::Source {
            session: session as u64,
            update: SourceEvent::Draft(status),
        },
    );
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSourceClipboardResult(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    session: i64,
    attempt: i64,
    copied: jboolean,
) {
    enqueue_activity(
        id,
        HostEvent::Source {
            session: session as u64,
            update: SourceEvent::Copied {
                attempt: attempt as u64,
                copied,
            },
        },
    );
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativePlaybackClipboardResult(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    attempt: i64,
    copied: jboolean,
) {
    enqueue_activity(
        id,
        HostEvent::PlaybackDiagnosticsCopied {
            attempt: attempt as u64,
            copied,
        },
    );
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSourceFieldEvent(
    _: EnvUnowned,
    _: JObject,
    id: i64,
    session: i64,
    generation: i64,
    field: i32,
    event: i32,
    has_text: jboolean,
) {
    let Some(field) = activity::setup_field(field) else {
        return;
    };
    let edit = match event {
        1 => FieldEdit::Committed,
        2 => FieldEdit::Cancelled,
        3 => FieldEdit::Rejected,
        4 => FieldEdit::Cleared,
        _ => return,
    };
    enqueue_activity(
        id,
        HostEvent::Source {
            session: session as u64,
            update: SourceEvent::Field {
                generation: generation as u64,
                field,
                edit,
                has_text,
            },
        },
    );
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSaveSourceDraft<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    id: i64,
    session: i64,
    attempt: i64,
    m3u: JString<'local>,
    epg: JString<'local>,
) {
    env.with_env_no_catch(|env| -> Result<(), Error> {
        let m3u = m3u.try_to_string(env)?;
        let epg = if epg.is_null() {
            None
        } else {
            Some(epg.try_to_string(env)?)
        };
        enqueue_activity(
            id,
            HostEvent::Source {
                session: session as u64,
                update: SourceEvent::Submit {
                    attempt: attempt as u64,
                    m3u,
                    epg,
                },
            },
        );
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeKey(
    _: EnvUnowned,
    _: JObject,
    code: i32,
    action: i32,
    modifiers: i32,
) {
    host::key(code, action, modifiers);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_ShieldActivity_nativeSnapshot(
    mut env: EnvUnowned,
    _: JObject,
) -> jstring {
    let renderer = *DIAGNOSTICS.lock().unwrap();
    let (catalog, subscriptions) = CATALOG.diagnostics();
    let bootstrap = CATALOG.bootstrap_diagnostics();
    let (guide, workflows) = CATALOG.guide_diagnostics();
    let (playback, playback_channel, fullscreen, decoded_frames) = playback::diagnostics();
    #[allow(unused_mut)]
    let mut snapshot = format!(
        "sparrow-shield-v3 phase={:?} generation_changes={} active={} refreshing={} https={:?} seed={:?} bootstrap_cache_hit={:?} raw_m3u_parses={} raw_epg_parses={} renderer={:?} graphics_failed={} software={:?} initial_window_ms={:?} gpui_windows={} windows_opened={} catalog_subscriptions={} mode={:?} focus={} channel={:?} group_index={:?} chip_index={:?} programme_index={:?} pan_minutes={:?} first_row={} scroll_offset_units={} loaded_families={} page_status={:?} search={:?} channel_results={} programme_results={} hidden_groups={} groups_open={} sources_open={} editor_open={} setup={} setup_focus={} playback={} playback_channel={:?} fullscreen={} decoded_frames={}",
        catalog.phase,
        catalog.generation_changes,
        catalog.active,
        catalog.refreshing,
        catalog.https,
        catalog.seed,
        bootstrap.cache_hit,
        bootstrap.raw_m3u_parses,
        bootstrap.raw_epg_parses,
        renderer.renderer,
        renderer.graphics_failed,
        renderer.software,
        renderer.initial_window_ms,
        renderer.gpui_windows,
        renderer.windows_opened,
        subscriptions,
        guide.mode,
        guide.focus,
        guide.channel,
        guide.group_index,
        guide.chip_index,
        guide.programme_index,
        guide.pan_minutes,
        guide.first_row,
        guide.scroll_offset_units,
        guide.loaded_families,
        guide.page_status,
        workflows.search,
        workflows.channel_results,
        workflows.programme_results,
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
        BACKGROUND_RUNS.lock().unwrap().remove(&self.0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_xyz_ponbac_sparrow_shield_CatalogRefreshJobService_nativeRegisterBackgroundRun(
    _: EnvUnowned,
    _: JObject,
    run_id: i64,
) {
    init_logging();
    BACKGROUND_RUNS
        .lock()
        .unwrap()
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
        .unwrap()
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
    BACKGROUND_RUNS.lock().unwrap().remove(&(run_id as u64));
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
    init_logging();
    let run_key = run_id as u64;
    let _guard = BackgroundRunGuard(run_key);
    let cancel = BACKGROUND_RUNS.lock().unwrap().get(&run_key).cloned();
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

// The upstream android-activity crate references this symbol. Zippa launches
// through its plain Activity and provides a separate JNI entry point above.
#[unsafe(no_mangle)]
fn android_main(_: android_activity::AndroidApp) {
    std::process::abort();
}
