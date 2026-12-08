//! Android launcher: the shared Slint UI from `clients/launcher` as `android_main`.
//! Storage, settings and the stream activity are reached through `LauncherBridge` in Kotlin.
mod bridge;
mod front;
mod host;
mod settings;

use crate::session_result::{SessionResult, finish_session};
use bridge::Bridge;
use front::AndroidFront;
use host::AndroidHost;
use jni::{
    EnvUnowned, Outcome,
    objects::{JObject, JString},
};
use rustylight_launcher::{Command, Config};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

/// The launcher worker waits here while `PlayerActivity` runs a session.
static SESSION: SessionResult = Mutex::new(None);

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_sessionFinished(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    id: jni::sys::jlong,
    error: JString<'_>,
) -> jni::sys::jboolean {
    let message = (!error.is_null()).then(|| {
        match env.with_env(|env| error.try_to_string(env)).into_outcome() {
            Outcome::Ok(text) => text,
            Outcome::Err(error) => {
                log::error!("Could not read the player result: {error}");
                "Не удалось прочитать результат сеанса".into()
            }
            Outcome::Panic(_) => "Не удалось прочитать результат сеанса".into(),
        }
    });
    finish_session(&SESSION, id, message)
}

static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

/// Android's back gesture never reaches the native input queue with predictive back, so
/// `LauncherActivity` forwards it here.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_launcherBack(
    _: EnvUnowned<'_>,
    _: JObject<'_>,
) {
    let _ = rustylight_launcher::slint::invoke_from_event_loop(|| {
        if !rustylight_launcher::back()
            && let Some(bridge) = BRIDGE.lock().ok().and_then(|slot| slot.clone())
            && let Err(error) = bridge.finish()
        {
            log::warn!("Could not close the launcher: {error:#}");
        }
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_launcherKey(
    _: EnvUnowned<'_>,
    _: JObject<'_>,
    key: jni::sys::jint,
) {
    let command = match key {
        0 => Command::Menu,
        1 => Command::PreviousPage,
        2 => Command::NextPage,
        _ => return,
    };
    if let Err(error) = rustylight_launcher::slint::invoke_from_event_loop(move || {
        log::info!("Launcher remote command: {command:?}");
        rustylight_launcher::controller(command);
    }) {
        log::warn!("Could not forward remote command: {error}");
    }
}

/// A failure here ends `android_main` with a log entry instead of a crash dialog; Android then
/// finishes the activity and the next start tries again.
pub fn main(app: rustylight_launcher::slint::android::AndroidApp) {
    let bridge = match Bridge::new(&app) {
        Ok(bridge) => bridge,
        Err(error) => {
            log::error!("Launcher bridge unavailable: {error:#}");
            return;
        }
    };
    if let Err(error) = rustylight_launcher::slint::android::init(app) {
        log::error!("Slint Android backend unavailable: {error}");
        return;
    }
    let lifetime = bridge.vm.clone();
    BRIDGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace(bridge.clone());
    let front = AndroidFront::new(bridge.clone());
    let discovery = bridge.clone();
    let result = rustylight_launcher::run(Config {
        host: Box::new(AndroidHost { bridge, seen: None }),
        front: Box::new(front),
        controller: None,
        discover: Arc::new(move || {
            let _ = discovery.multicast(true);
            let found = rustylight_app::discover_hosts(Duration::from_secs(4));
            let _ = discovery.multicast(false);
            found
        }),
    });
    if let Ok(mut current) = BRIDGE.lock()
        && current
            .as_ref()
            .is_some_and(|bridge| Arc::ptr_eq(&bridge.vm, &lifetime))
    {
        current.take();
    }
    if let Err(error) = result {
        log::error!("Launcher stopped: {error:#}");
    }
}
