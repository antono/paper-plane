//! Notifications on Android, and running in the background there.
//!
//! GLib has no backend for the notifications of Android, and Android freezes
//! applications that are not on screen. The classes of `build-aux/android/java`
//! show the notifications and run a foreground service; this module calls
//! them and receives what they report: taps, and whether the application is
//! on screen.

use std::sync::OnceLock;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use jni::objects::GlobalRef;
use jni::objects::JClass;
use jni::objects::JObject;
use jni::objects::JString;
use jni::objects::JValue;
use jni::sys::jboolean;
use jni::sys::jlong;
use jni::JNIEnv;
use jni::JavaVM;

use crate::config;
use crate::types::ChatId;
use crate::ui;
use crate::Application;

/// The Java VM and the class `Bridge`. Threads of native code cannot look up
/// the classes of the application, so it is kept from `init`.
static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

/// A notification of a chat.
pub(crate) struct ChatNotification<'a> {
    /// The id to replace or withdraw it with.
    pub(crate) tag: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) silent: bool,
    /// The avatar, as the content of a PNG file.
    pub(crate) icon: Option<&'a [u8]>,
    /// The directory name of the session: unlike the id of its client, it
    /// stays the same when the application is started again.
    pub(crate) account: &'a str,
    pub(crate) chat_id: ChatId,
    pub(crate) message_id: Option<i64>,
}

/// Calls `f` with the class `Bridge`; errors and exceptions are logged.
fn with_bridge(f: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<()>) {
    let Some((vm, class)) = BRIDGE.get() else {
        log::error!("The Java part of the notifications is missing");
        return;
    };
    let mut env = match vm.get_env() {
        Ok(env) => env,
        Err(e) => {
            log::error!("No Java environment on this thread: {e}");
            return;
        }
    };
    // The thread of GTK never returns to Java, which would free the local
    // references.
    let result = env.with_local_frame(16, |env| f(env, class.as_obj().into()));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    if let Err(e) = result {
        log::error!("Calling Java failed: {e}");
    }
}

pub(crate) fn show(notification: &ChatNotification) {
    with_bridge(|env, bridge| {
        let tag = env.new_string(notification.tag)?;
        let title = env.new_string(notification.title)?;
        let body = env.new_string(notification.body)?;
        let account = env.new_string(notification.account)?;
        let icon = match notification.icon {
            Some(icon) => env.byte_array_from_slice(icon)?.into(),
            None => JObject::null(),
        };
        env.call_static_method(
            bridge,
            "show",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z[BLjava/lang/String;JJ)V",
            &[
                JValue::Object(&tag),
                JValue::Object(&title),
                JValue::Object(&body),
                JValue::Bool(notification.silent.into()),
                JValue::Object(&icon),
                JValue::Object(&account),
                JValue::Long(notification.chat_id),
                JValue::Long(notification.message_id.unwrap_or(0)),
            ],
        )
        .map(|_| ())
    });
}

pub(crate) fn withdraw(tag: &str) {
    with_bridge(|env, bridge| {
        let tag = env.new_string(tag)?;
        env.call_static_method(
            bridge,
            "withdraw",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&tag)],
        )
        .map(|_| ())
    });
}

/// Stops the service, before the application quits: Android would start it
/// again otherwise.
pub(crate) fn stop_service() {
    with_bridge(|env, bridge| {
        env.call_static_method(bridge, "stopService", "()V", &[])
            .map(|_| ())
    });
}

/// Runs the service while somebody is logged in, if 'Run in Background' is
/// on, and asks for the permission to notify after the login.
pub(crate) fn set_up(window: &ui::Window) {
    let manager = window.client_manager_view().client_manager();
    let settings = gio::Settings::new(config::APP_ID);

    let update = {
        let settings = settings.clone();
        let manager = manager.downgrade();
        move || {
            let Some(manager) = manager.upgrade() else {
                return;
            };
            let enabled = settings.boolean("run-in-background") && !manager.sessions().is_empty();
            with_bridge(|env, bridge| {
                env.call_static_method(
                    bridge,
                    "setBackground",
                    "(Z)V",
                    &[JValue::Bool(enabled.into())],
                )
                .map(|_| ())
            });
        }
    };

    manager.connect_client_logged_in({
        let update = update.clone();
        move |_, _| {
            update();
            with_bridge(|env, bridge| {
                env.call_static_method(bridge, "requestPermission", "()V", &[])
                    .map(|_| ())
            });
        }
    });
    manager.connect_client_removed({
        let update = update.clone();
        move |_, _| update()
    });
    // The handler keeps the settings, and with them itself, alive.
    settings.connect_changed(Some("run-in-background"), move |_, _| update());
}

/// Calls `f` with the application on the thread of GTK. The main loop runs it
/// even if it has not started yet; `MainContext::invoke` would run it at once
/// on the calling thread then.
fn on_gtk_thread(f: impl FnOnce(Application) + Send + 'static) {
    glib::source::idle_add_full(glib::Priority::DEFAULT, {
        let mut f = Some(f);
        move || {
            if let Some(f) = f.take() {
                match gio::Application::default().and_downcast::<Application>() {
                    Some(app) => f(app),
                    None => log::warn!("No application to report to"),
                }
            }
            glib::ControlFlow::Break
        }
    });
}

fn string(env: &mut JNIEnv, value: &JString) -> Option<String> {
    if value.is_null() {
        return None;
    }
    env.get_string(value).ok().map(Into::into)
}

#[no_mangle]
pub extern "system" fn Java_app_drey_paperplane_Bridge_init(env: JNIEnv, class: JClass) {
    let bridge = env
        .get_java_vm()
        .and_then(|vm| Ok((vm, env.new_global_ref(class)?)));
    match bridge {
        Ok(bridge) => {
            let _ = BRIDGE.set(bridge);
        }
        // The log is not set up yet.
        Err(e) => eprintln!("No access to the Java part of the notifications: {e}"),
    }
}

#[no_mangle]
pub extern "system" fn Java_app_drey_paperplane_Bridge_onForeground(
    _env: JNIEnv,
    _class: JClass,
    foreground: jboolean,
) {
    on_gtk_thread(move |app| app.set_on_screen(foreground != 0));
}

/// The process may have been started for the service only, without a window.
#[no_mangle]
pub extern "system" fn Java_app_drey_paperplane_Bridge_onServiceStarted(
    _env: JNIEnv,
    _class: JClass,
) {
    on_gtk_thread(|app| app.ensure_main_window());
}

#[no_mangle]
pub extern "system" fn Java_app_drey_paperplane_Bridge_onOpenChat(
    mut env: JNIEnv,
    _class: JClass,
    account: JString,
    chat_id: jlong,
) {
    if let Some(account) = string(&mut env, &account) {
        on_gtk_thread(move |app| app.open_notified_chat(account, chat_id));
    }
}

#[no_mangle]
pub extern "system" fn Java_app_drey_paperplane_Bridge_onMarkRead(
    mut env: JNIEnv,
    _class: JClass,
    account: JString,
    chat_id: jlong,
    message_id: jlong,
) {
    if let Some(account) = string(&mut env, &account) {
        on_gtk_thread(move |app| app.mark_notified_chat_read(account, chat_id, message_id));
    }
}
