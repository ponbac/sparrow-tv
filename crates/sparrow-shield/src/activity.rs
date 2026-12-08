//! Plain-Activity calls and events correlated to the owning Shield window.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, OnceLock},
};

use gpui::{App, Window};
use sparrow_core::ChannelDirection;
use sparrow_guide_ui::{
    ClipboardTarget, DraftField, DraftForm, FormFactor, GuideHost, HostEvent, HostKey, Insets,
    TextEditorHost, UpdateSnapshot,
};
use sparrow_installed_catalog::SavedSourceLocations;
use sparrow_tv_guide::{now_focus::Direction, setup::SetupField};

use jni::{
    Env, JavaVM, jni_sig, jni_str,
    objects::{Global, JClass, JObject, JString, JValue},
};

static JVM: OnceLock<JavaVM> = OnceLock::new();
static APP_CONTEXT: OnceLock<Global<JObject<'static>>> = OnceLock::new();
static APP_UPDATER_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();
type ActivityRef = Arc<Global<JObject<'static>>>;
static ACTIVITIES: LazyLock<Mutex<HashMap<u64, RegisteredActivity>>> =
    LazyLock::new(Mutex::default);

struct SchedulerHook {
    vm: JavaVM,
    scheduler_class: Global<JClass<'static>>,
    app_context: Global<JObject<'static>>,
}

static SCHEDULER_HOOK: OnceLock<SchedulerHook> = OnceLock::new();

struct RegisteredActivity {
    activity: ActivityRef,
    host: ShieldActivity,
    insets: Insets,
}

#[derive(Clone, Copy)]
pub(super) struct ShieldActivity {
    id: u64,
    form: FormFactor,
    picture_in_picture: bool,
}

impl GuideHost for ShieldActivity {
    fn id(&self) -> u64 {
        self.id
    }

    fn form_factor(&self) -> FormFactor {
        self.form
    }

    fn initial_insets(&self) -> Insets {
        ACTIVITIES
            .lock()
            .unwrap()
            .get(&self.id)
            .map_or(Insets::default(), |entry| entry.insets)
    }

    fn set_immersive(&self, immersive: bool) {
        call(self.id, |env, activity| {
            env.call_method(
                activity,
                jni_str!("setImmersive"),
                jni_sig!("(JZ)V"),
                &[JValue::Long(self.id as i64), JValue::Bool(immersive)],
            )?;
            Ok(())
        });
    }

    fn supports_picture_in_picture(&self) -> bool {
        self.picture_in_picture
    }

    fn enter_picture_in_picture(&self) -> bool {
        let mut queued = false;
        self.picture_in_picture
            && call(self.id, |env, activity| {
                queued = env
                    .call_method(
                        activity,
                        jni_str!("enterPictureInPicture"),
                        jni_sig!("(J)Z"),
                        &[JValue::Long(self.id as i64)],
                    )?
                    .z()?;
                Ok(())
            })
            && queued
    }

    fn guide_painted(&self) {
        guide_presented(self.id);
    }

    fn finish(&self, _: &mut Window) {
        finish(self.id);
    }

    fn copy_diagnostics(&self, target: ClipboardTarget, text: &str, _: &mut App) -> bool {
        match target {
            ClipboardTarget::Source { sheet, attempt } => {
                copy_source_diagnostics(self.id, sheet, attempt, text)
            }
            ClipboardTarget::Playback { attempt } => {
                copy_playback_diagnostics(self.id, attempt, text)
            }
        }
    }

    fn initial_update(&self) -> UpdateSnapshot {
        crate::updater::snapshot()
    }

    fn check_for_update(&self, manual: bool) {
        crate::updater::check_for_update(manual);
    }

    fn start_update(&self) {
        crate::updater::start_update();
    }

    fn finish_update(&self) {
        crate::updater::finish_update(self.id);
    }

    fn cancel_update(&self) {
        crate::updater::cancel_update();
    }

    fn set_update_prompt_eligible(&self, eligible: bool) {
        crate::updater::set_prompt_eligible(self.id, eligible);
    }
}

impl TextEditorHost for ShieldActivity {
    fn open_query(&self, generation: u64, rect: [i32; 4], initial: &str) -> bool {
        open_text_query(self.id, generation, rect, initial)
    }

    fn close_editor(&self, generation: u64) {
        close_text_editor(self.id, generation);
    }

    fn reposition_editor(&self, generation: u64, rect: [i32; 4]) {
        reposition_text_editor(self.id, generation, rect);
    }

    fn cancel_editor(&self) {
        call(self.id, |env, activity| {
            env.call_method(
                activity,
                jni_str!("cancelTextEditor"),
                jni_sig!("(J)V"),
                &[JValue::Long(self.id as i64)],
            )?;
            Ok(())
        });
    }

    fn begin_draft(&self, session: u64, seed: Option<SavedSourceLocations>) -> bool {
        begin_source_draft(self.id, session, seed)
    }

    fn begin_hub_draft(&self, session: u64) -> bool {
        begin_hub_draft(self.id, session)
    }

    fn close_draft(&self, session: u64, form: DraftForm) {
        close_source_draft(self.id, session, form_index(form));
    }

    fn edit_field(&self, session: u64, generation: u64, field: DraftField, rect: [i32; 4]) -> bool {
        edit_source(self.id, session, generation, field, rect)
    }

    fn clear_field(&self, session: u64, generation: u64, field: SetupField) -> bool {
        clear_source_field(self.id, session, generation, field_index(field.into()))
    }

    fn submit_draft(&self, session: u64, attempt: u64, form: DraftForm) -> bool {
        submit_sources(self.id, session, attempt, form_index(form))
    }

    fn finish_save(&self, session: u64, attempt: u64, form: DraftForm, saved: bool) {
        finish_source_save(self.id, session, attempt, form_index(form), saved);
    }
}

/// `SourceDraft.SOURCES` and `SourceDraft.HUB`.
const fn form_index(form: DraftForm) -> i32 {
    match form {
        DraftForm::Sources => 0,
        DraftForm::Hub => 1,
    }
}

/// A form's fields are `2 * form` and `2 * form + 1`, as `SourceDraft` numbers them.
const fn field_index(field: DraftField) -> i32 {
    match field {
        DraftField::M3u => 0,
        DraftField::Epg => 1,
        DraftField::HubAddress => 2,
        DraftField::HubToken => 3,
    }
}

pub(super) const fn draft_field(index: i32) -> Option<DraftField> {
    match index {
        0 => Some(DraftField::M3u),
        1 => Some(DraftField::Epg),
        2 => Some(DraftField::HubAddress),
        3 => Some(DraftField::HubToken),
        _ => None,
    }
}

/// Android's `KeyEvent.META_MODIFIER_MASK`: Shift, Alt, Ctrl, Meta, Sym and
/// Function with their left and right bits. The lock keys are not in it.
const MODIFIERS: i32 = 0x770ff;

/// Android's `META_ALT_ON`, `META_CTRL_ON` and `META_META_ON`.
const ALT_CTRL_META: i32 = 0x02 | 0x1000 | 0x10000;

const fn host_key(code: i32, modifiers: i32) -> HostKey {
    match code {
        // A Guide shortcut navigates nothing here. It is still another key,
        // so it ends a first press that waits for its confirmation.
        19..=22 if modifiers & ALT_CTRL_META != 0 => HostKey::Other,
        // Only a plain Enter is the remote's OK. A modified one must not arm
        // or confirm anything, as on the desktop.
        66 if modifiers & MODIFIERS != 0 => HostKey::Other,
        19 => HostKey::Arrow(Direction::Up),
        20 => HostKey::Arrow(Direction::Down),
        21 => HostKey::Arrow(Direction::Left),
        22 => HostKey::Arrow(Direction::Right),
        23 | 66 => HostKey::Activate,
        102 | 167 => HostKey::Channel(ChannelDirection::Previous),
        103 | 166 => HostKey::Channel(ChannelDirection::Next),
        85 => HostKey::TogglePause,
        86 => HostKey::Stop,
        126 => HostKey::Resume,
        127 => HostKey::Pause,
        82 => HostKey::Menu,
        _ => HostKey::Other,
    }
}

/// A routed key as the surface takes it. Android's `action` is 0 for down
/// and 1 for up; a down with a repeat count is a held key's repeat.
pub(super) const fn host_key_event(
    code: i32,
    action: i32,
    modifiers: i32,
    repeat: i32,
    canceled: bool,
) -> Option<HostEvent> {
    let key = host_key(code, modifiers);
    match action {
        0 => Some(HostEvent::Key {
            key,
            held: repeat > 0,
        }),
        // An Up ends the key that went down: Enter let go with Shift held
        // is the plain Enter's release. A modified key acts on nothing, so
        // that release is canceled.
        1 => {
            let plain = host_key(code, 0);
            let modified = matches!(key, HostKey::Other) && !matches!(plain, HostKey::Other);
            Some(HostEvent::KeyUp {
                key: plain,
                canceled: canceled || modified,
            })
        }
        _ => None,
    }
}

// This crate builds only for Android, so its tests never run on the host.
// The checks that the remote's presses, holds and releases reach the
// surface as it reads them fail the build instead. A constant cannot run
// `HostEvent`'s destructor, so each event is forgotten.
macro_rules! routes {
    ($code:literal, $action:literal, $modifiers:literal, $repeat:literal, $canceled:literal => $event:pat) => {{
        let event = host_key_event($code, $action, $modifiers, $repeat, $canceled);
        assert!(matches!(event, $event));
        std::mem::forget(event);
    }};
}
const _: () = {
    use HostEvent::{Key, KeyUp};
    use HostKey::{Activate, Menu};
    routes!(82, 0, 0, 0, false => Some(Key { key: Menu, held: false }));
    routes!(23, 0, 0, 0, false => Some(Key { key: Activate, held: false }));
    routes!(23, 0, 0, 1, false => Some(Key { key: Activate, held: true }));
    routes!(23, 1, 0, 0, false => Some(KeyUp { key: Activate, canceled: false }));
    routes!(23, 1, 0, 0, true => Some(KeyUp { key: Activate, canceled: true }));
    routes!(66, 0, 0, 0, false => Some(Key { key: Activate, held: false }));
    routes!(66, 1, 0, 0, false => Some(KeyUp { key: Activate, canceled: false }));
    // Shift (META_SHIFT_ON) came down during a plain Enter's press.
    routes!(66, 1, 1, 0, false => Some(KeyUp { key: Activate, canceled: true }));
    let unknown = host_key_event(23, 2, 0, 0, false);
    assert!(unknown.is_none());
    std::mem::forget(unknown);
};

pub(super) fn register_scheduler_context(
    env: &mut Env<'_>,
    application_context: &JObject<'_>,
) -> jni::errors::Result<()> {
    if SCHEDULER_HOOK.get().is_some() {
        return Ok(());
    }
    let vm = env.get_java_vm()?;
    let class = env.find_class(jni_str!(
        "xyz/ponbac/sparrow/shield/CatalogRefreshScheduler"
    ))?;
    let scheduler_class = env.new_global_ref(&class)?;
    let app_context = env.new_global_ref(application_context)?;
    let _ = SCHEDULER_HOOK.set(SchedulerHook {
        vm,
        scheduler_class,
        app_context,
    });
    Ok(())
}

pub(super) fn reconcile_background_schedule() {
    let Some(hook) = SCHEDULER_HOOK.get() else {
        return;
    };
    let _ = hook.vm.attach_current_thread(|env| {
        let result = env.call_static_method(
            &hook.scheduler_class,
            jni_str!("reconcileSchedule"),
            jni_sig!("(Landroid/content/Context;)Z"),
            &[JValue::Object(hook.app_context.as_ref())],
        );
        if result.is_err() && env.exception_check() {
            env.exception_clear();
        }
        result.map(|_| ())
    });
}

pub(super) fn register(
    env: &mut Env<'_>,
    id: u64,
    activity: &JObject<'_>,
    television: bool,
    picture_in_picture: bool,
) -> jni::errors::Result<()> {
    if JVM.get().is_none() {
        let _ = JVM.set(env.get_java_vm()?);
    }
    let activity = env.new_global_ref(activity)?;
    ACTIVITIES.lock().unwrap().insert(
        id,
        RegisteredActivity {
            activity: Arc::new(activity),
            host: ShieldActivity {
                id,
                form: if television {
                    FormFactor::Television
                } else {
                    FormFactor::Handheld
                },
                picture_in_picture,
            },
            insets: Insets::default(),
        },
    );
    Ok(())
}

pub(super) fn registered(id: u64) -> Option<ShieldActivity> {
    ACTIVITIES.lock().unwrap().get(&id).map(|entry| entry.host)
}

pub(super) fn update_insets(id: u64, insets: Insets) -> bool {
    let mut activities = ACTIVITIES.lock().unwrap();
    let Some(entry) = activities.get_mut(&id) else {
        return false;
    };
    if entry.insets == insets {
        return false;
    }
    entry.insets = insets;
    true
}

pub(super) fn unregister(id: u64) {
    ACTIVITIES.lock().unwrap().remove(&id);
}

pub(super) fn call(
    id: u64,
    action: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> jni::errors::Result<()>,
) -> bool {
    let Some(vm) = JVM.get() else {
        return false;
    };
    let Some(activity) = ACTIVITIES
        .lock()
        .unwrap()
        .get(&id)
        .map(|entry| Arc::clone(&entry.activity))
    else {
        return false;
    };
    vm.attach_current_thread(|env| {
        let result = action(env, activity.as_ref().as_ref());
        if result.is_err() && env.exception_check() {
            env.exception_clear();
        }
        result
    })
    .is_ok()
}

pub(super) fn enable_key_routing(id: u64) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("setHostKeyRouting"),
            jni_sig!("(JZ)V"),
            &[JValue::Long(id as i64), JValue::Bool(true)],
        )?;
        Ok(())
    });
}

fn guide_presented(id: u64) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("guidePresented"),
            jni_sig!("(J)V"),
            &[JValue::Long(id as i64)],
        )?;
        Ok(())
    });
}

fn finish(id: u64) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("finishFromNative"),
            jni_sig!("(J)V"),
            &[JValue::Long(id as i64)],
        )?;
        Ok(())
    });
}

fn open_text_query(id: u64, generation: u64, rect: [i32; 4], initial: &str) -> bool {
    let [left, top, width, height] = rect;
    call(id, |env, activity| {
        let text = JString::from_str(env, initial)?;
        env.call_method(
            activity,
            jni_str!("openTextEditor"),
            jni_sig!("(JJIIIIILjava/lang/String;)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(generation as i64),
                JValue::Int(0),
                JValue::Int(left),
                JValue::Int(top),
                JValue::Int(width),
                JValue::Int(height),
                JValue::Object(text.as_ref()),
            ],
        )?;
        Ok(())
    })
}

fn close_text_editor(id: u64, generation: u64) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("closeTextEditor"),
            jni_sig!("(JJ)V"),
            &[JValue::Long(id as i64), JValue::Long(generation as i64)],
        )?;
        Ok(())
    });
}

/// Opens a Source Configuration draft, prefilled with saved locations when given.
/// The locations pass straight to the Activity's draft and are not retained.
fn begin_source_draft(id: u64, session: u64, seed: Option<SavedSourceLocations>) -> bool {
    call(id, |env, activity| {
        let (m3u, epg) = seed.map_or((None, None), |seed| {
            let (m3u, epg) = seed.into_locations();
            (Some(m3u), epg)
        });
        let m3u = m3u.map(|text| JString::from_str(env, &text)).transpose()?;
        let epg = epg.map(|text| JString::from_str(env, &text)).transpose()?;
        let null = JObject::null();
        env.call_method(
            activity,
            jni_str!("beginSourceDraft"),
            jni_sig!("(JJLjava/lang/String;Ljava/lang/String;)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(session as i64),
                JValue::Object(m3u.as_ref().map_or(&null, |text| text.as_ref())),
                JValue::Object(epg.as_ref().map_or(&null, |text| text.as_ref())),
            ],
        )?;
        Ok(())
    })
}

/// Opens an empty Hub draft.
fn begin_hub_draft(id: u64, session: u64) -> bool {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("beginHubDraft"),
            jni_sig!("(JJ)V"),
            &[JValue::Long(id as i64), JValue::Long(session as i64)],
        )?;
        Ok(())
    })
}

fn close_source_draft(id: u64, session: u64, form: i32) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("closeSourceDraft"),
            jni_sig!("(JJI)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(session as i64),
                JValue::Int(form),
            ],
        )?;
        Ok(())
    });
}

fn clear_source_field(id: u64, session: u64, generation: u64, field: i32) -> bool {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("clearSourceField"),
            jni_sig!("(JJJI)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(session as i64),
                JValue::Long(generation as i64),
                JValue::Int(field),
            ],
        )?;
        Ok(())
    })
}

/// `secret` asks for an editor that hides what is typed.
fn edit_source(id: u64, session: u64, generation: u64, field: DraftField, rect: [i32; 4]) -> bool {
    let [left, top, width, height] = rect;
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("openSourceField"),
            jni_sig!("(JJJIIIIIZ)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(session as i64),
                JValue::Long(generation as i64),
                JValue::Int(field_index(field)),
                JValue::Int(left),
                JValue::Int(top),
                JValue::Int(width),
                JValue::Int(height),
                JValue::Bool(field.secret()),
            ],
        )?;
        Ok(())
    })
}

fn copy_source_diagnostics(id: u64, sheet: u64, attempt: u64, text: &str) -> bool {
    call(id, |env, activity| {
        let text = JString::from_str(env, text)?;
        env.call_method(
            activity,
            jni_str!("copySourceDiagnostics"),
            jni_sig!("(JJJLjava/lang/String;)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(sheet as i64),
                JValue::Long(attempt as i64),
                JValue::Object(text.as_ref()),
            ],
        )?;
        Ok(())
    })
}

fn copy_playback_diagnostics(id: u64, attempt: u64, text: &str) -> bool {
    call(id, |env, activity| {
        let text = JString::from_str(env, text)?;
        env.call_method(
            activity,
            jni_str!("copyPlaybackDiagnostics"),
            jni_sig!("(JJLjava/lang/String;)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(attempt as i64),
                JValue::Object(text.as_ref()),
            ],
        )?;
        Ok(())
    })
}

fn submit_sources(id: u64, session: u64, attempt: u64, form: i32) -> bool {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("saveSourceDraft"),
            jni_sig!("(JJJI)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(session as i64),
                JValue::Long(attempt as i64),
                JValue::Int(form),
            ],
        )?;
        Ok(())
    })
}

fn finish_source_save(id: u64, session: u64, attempt: u64, form: i32, saved: bool) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("finishSourceSave"),
            jni_sig!("(JJJIZ)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(session as i64),
                JValue::Long(attempt as i64),
                JValue::Int(form),
                JValue::Bool(saved),
            ],
        )?;
        Ok(())
    });
}

fn reposition_text_editor(id: u64, generation: u64, [x, y, width, height]: [i32; 4]) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("repositionTextEditor"),
            jni_sig!("(JJIIII)V"),
            &[
                JValue::Long(id as i64),
                JValue::Long(generation as i64),
                JValue::Int(x),
                JValue::Int(y),
                JValue::Int(width),
                JValue::Int(height),
            ],
        )?;
        Ok(())
    });
}

pub(super) fn register_app_context(env: &mut Env<'_>, app_context: &JObject<'_>) {
    if let Ok(vm) = env.get_java_vm() {
        let _ = JVM.set(vm);
    }
    if APP_CONTEXT.get().is_none()
        && let Ok(global) = env.new_global_ref(app_context)
    {
        let _ = APP_CONTEXT.set(global);
    }
    if APP_UPDATER_CLASS.get().is_none()
        && let Ok(cls) = env.find_class(jni_str!("xyz/ponbac/sparrow/shield/AppUpdater"))
        && let Ok(global) = env.new_global_ref(cls)
    {
        let _ = APP_UPDATER_CLASS.set(global);
    }
}

pub(super) fn can_request_package_installs(id: u64) -> bool {
    let mut allowed = false;
    call(id, |env, activity| {
        allowed = env
            .call_method(
                activity,
                jni_str!("canRequestPackageInstalls"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()?;
        Ok(())
    }) && allowed
}

pub(super) fn can_open_unknown_sources_settings(id: u64) -> bool {
    let mut available = false;
    call(id, |env, activity| {
        available = env
            .call_method(
                activity,
                jni_str!("canOpenUnknownSourcesSettings"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()?;
        Ok(())
    }) && available
}

pub(super) fn open_unknown_sources_settings(id: u64) -> bool {
    let mut opened = false;
    call(id, |env, activity| {
        opened = env
            .call_method(
                activity,
                jni_str!("openUnknownSourcesSettings"),
                jni_sig!("(J)Z"),
                &[JValue::Long(id as i64)],
            )?
            .z()?;
        Ok(())
    }) && opened
}

pub(super) fn stage_and_commit_update(id: u64, apk_path: &str, target_version_code: i64) -> i32 {
    let mut session_id = -1;
    let ok = call(id, |env, activity| {
        let path = JString::from_str(env, apk_path)?;
        session_id = env
            .call_method(
                activity,
                jni_str!("stageAndCommitUpdate"),
                jni_sig!("(JLjava/lang/String;J)I"),
                &[
                    JValue::Long(id as i64),
                    JValue::Object(path.as_ref()),
                    JValue::Long(target_version_code),
                ],
            )?
            .i()?;
        Ok(())
    });
    if ok { session_id } else { -1 }
}

pub(super) fn launch_pending_update_confirmation(id: u64, session_id: i32) -> bool {
    let mut launched = false;
    call(id, |env, activity| {
        launched = env
            .call_method(
                activity,
                jni_str!("launchPendingUpdateConfirmation"),
                jni_sig!("(JI)Z"),
                &[JValue::Long(id as i64), JValue::Int(session_id)],
            )?
            .z()?;
        Ok(())
    }) && launched
}

pub(super) fn await_startup_reconciliation() {
    let (Some(vm), Some(updater_class)) = (JVM.get(), APP_UPDATER_CLASS.get()) else {
        return;
    };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let res = env.call_static_method(
            updater_class,
            jni_str!("awaitStartupReconciliation"),
            jni_sig!("()V"),
            &[],
        );
        if res.is_err() && env.exception_check() {
            env.exception_clear();
        }
        Ok(())
    });
}

pub(super) fn abandon_update_session(session_id: i32) {
    let (Some(vm), Some(app_context), Some(updater_class)) =
        (JVM.get(), APP_CONTEXT.get(), APP_UPDATER_CLASS.get())
    else {
        return;
    };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let res = env.call_static_method(
            updater_class,
            jni_str!("abandonSession"),
            jni_sig!("(Landroid/content/Context;I)V"),
            &[
                JValue::Object(app_context.as_obj()),
                JValue::Int(session_id),
            ],
        );
        if res.is_err() && env.exception_check() {
            env.exception_clear();
        }
        Ok(())
    });
}
