#![forbid(unsafe_code)]

//! Plain-Activity calls and events correlated to the owning Shield window.

use std::sync::PoisonError;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, OnceLock},
};

use jni::{
    Env, JavaVM, jni_sig, jni_str,
    objects::{Global, JClass, JObject, JString, JValue},
    strings::JNIStr,
};

use sparrow_language::Language;
use tokio::sync::watch;

use crate::cast::CastStatus;

static JVM: OnceLock<JavaVM> = OnceLock::new();
static APP_CONTEXT: OnceLock<Global<JObject<'static>>> = OnceLock::new();
static APP_UPDATER_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();
static CAST_SERVICE_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();
type ActivityRef = Arc<Global<JObject<'static>>>;
static ACTIVITIES: LazyLock<Mutex<HashMap<u64, ActivityRef>>> = LazyLock::new(Mutex::default);

struct SchedulerHook {
    vm: JavaVM,
    scheduler_class: Global<JClass<'static>>,
    app_context: Global<JObject<'static>>,
}

static SCHEDULER_HOOK: OnceLock<SchedulerHook> = OnceLock::new();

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
    SCHEDULER_HOOK
        .set(SchedulerHook {
            vm,
            scheduler_class,
            app_context,
        })
        .ok();
    Ok(())
}

pub(super) fn reconcile_background_schedule() {
    let Some(hook) = SCHEDULER_HOOK.get() else {
        return;
    };
    hook.vm
        .attach_current_thread(|env| {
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
        })
        .ok();
}

pub(super) fn register(
    env: &mut Env<'_>,
    id: u64,
    activity: &JObject<'_>,
) -> jni::errors::Result<()> {
    if JVM.get().is_none() {
        JVM.set(env.get_java_vm()?).ok();
    }
    let activity = env.new_global_ref(activity)?;
    ACTIVITIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, Arc::new(activity));
    Ok(())
}

pub(super) fn unregister(id: u64) {
    ACTIVITIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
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
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
        .cloned()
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

pub(super) fn register_app_context(env: &mut Env<'_>, app_context: &JObject<'_>) {
    if let Ok(vm) = env.get_java_vm() {
        JVM.set(vm).ok();
    }
    if APP_CONTEXT.get().is_none()
        && let Ok(global) = env.new_global_ref(app_context)
    {
        APP_CONTEXT.set(global).ok();
    }
    if APP_UPDATER_CLASS.get().is_none()
        && let Ok(cls) = env.find_class(jni_str!("xyz/ponbac/sparrow/shield/AppUpdater"))
        && let Ok(global) = env.new_global_ref(cls)
    {
        APP_UPDATER_CLASS.set(global).ok();
    }
    if CAST_SERVICE_CLASS.get().is_none()
        && let Ok(cls) = env.find_class(jni_str!("xyz/ponbac/sparrow/shield/CastService"))
        && let Ok(global) = env.new_global_ref(cls)
    {
        CAST_SERVICE_CLASS.set(global).ok();
    }
}

/// Calls a static method with the application context, whether or not an Activity exists.
fn call_static<T>(
    class: &OnceLock<Global<JClass<'static>>>,
    action: impl FnOnce(&mut Env<'_>, &JClass<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> Option<T> {
    let (vm, context, class) = (JVM.get()?, APP_CONTEXT.get()?, class.get()?);
    vm.attach_current_thread(|env| {
        let result = action(env, class.as_ref(), context.as_obj());
        if result.is_err() && env.exception_check() {
            env.exception_clear();
        }
        result
    })
    .ok()
}

/// Shows what the TV plays outside the app. Without a device, casting is over.
pub(super) fn show_cast(status: &CastStatus) {
    call_static(&CAST_SERVICE_CLASS, |env, class, context| {
        let device = JString::from_str(env, status.device.as_deref().unwrap_or_default())?;
        let channel = JString::from_str(env, &status.channel)?;
        env.call_static_method(
            class,
            jni_str!("update"),
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;ZZDZ)V"),
            &[
                JValue::Object(context),
                JValue::Object(device.as_ref()),
                JValue::Object(channel.as_ref()),
                JValue::Bool(status.connecting),
                JValue::Bool(status.paused),
                JValue::Double(status.volume),
                JValue::Bool(status.fixed_volume),
            ],
        )?;
        Ok(())
    });
}

/// Notifications and picture-in-picture controls follow the app's language.
pub(super) async fn follow_language(mut language: watch::Receiver<Language>) {
    loop {
        speak(*language.borrow_and_update());
        if language.changed().await.is_err() {
            return;
        }
    }
}

fn speak(language: Language) {
    call_static(&CAST_SERVICE_CLASS, |env, class, _| {
        env.call_static_method(
            class,
            jni_str!("speak"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(language == Language::Swedish)],
        )?;
        Ok(())
    });
}

pub(super) fn listen_for_tvs(active: bool) {
    call_static(&CAST_SERVICE_CLASS, |env, class, context| {
        env.call_static_method(
            class,
            jni_str!("search"),
            jni_sig!("(Landroid/content/Context;Z)V"),
            &[JValue::Object(context), JValue::Bool(active)],
        )?;
        Ok(())
    });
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

/// Whether Android 12 or later may install an update without asking.
pub(super) fn can_install_unattended() -> bool {
    ask_updater(jni_str!("canInstallUnattended"))
}

pub(super) fn is_network_unmetered() -> bool {
    ask_updater(jni_str!("isNetworkUnmetered"))
}

/// A question that can't be asked counts as "no".
fn ask_updater(question: &JNIStr) -> bool {
    call_static(&APP_UPDATER_CLASS, |env, class, context| {
        env.call_static_method(
            class,
            question,
            jni_sig!("(Landroid/content/Context;)Z"),
            &[JValue::Object(context)],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// Returns the session, 0 when `register_install_session` refused it, or -1 on failure.
pub(super) fn stage_and_commit_update(
    apk_path: &str,
    target_version_code: i64,
    unattended: bool,
) -> i32 {
    call_static(&APP_UPDATER_CLASS, |env, class, context| {
        let path = JString::from_str(env, apk_path)?;
        env.call_static_method(
            class,
            jni_str!("stageAndCommitApk"),
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;JZ)I"),
            &[
                JValue::Object(context),
                JValue::Object(path.as_ref()),
                JValue::Long(target_version_code),
                JValue::Bool(unattended),
            ],
        )?
        .i()
    })
    .unwrap_or(-1)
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
    call_static(&APP_UPDATER_CLASS, |env, class, _| {
        env.call_static_method(
            class,
            jni_str!("awaitStartupReconciliation"),
            jni_sig!("()V"),
            &[],
        )?;
        Ok(())
    });
}

pub(super) fn abandon_update_session(session_id: i32) {
    call_static(&APP_UPDATER_CLASS, |env, class, context| {
        env.call_static_method(
            class,
            jni_str!("abandonSession"),
            jni_sig!("(Landroid/content/Context;I)V"),
            &[JValue::Object(context), JValue::Int(session_id)],
        )?;
        Ok(())
    });
}

pub(super) fn set_immersive(id: u64, active: bool) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("setImmersive"),
            jni_sig!("(JZ)V"),
            &[JValue::Long(id as i64), JValue::Bool(active)],
        )?;
        Ok(())
    });
}

pub(super) fn enter_picture_in_picture(id: u64) {
    call(id, |env, activity| {
        env.call_method(
            activity,
            jni_str!("showPictureInPicture"),
            jni_sig!("(J)V"),
            &[JValue::Long(id as i64)],
        )?;
        Ok(())
    });
}
