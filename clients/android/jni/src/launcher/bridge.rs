//! Calls into the Kotlin side: the activity, its stores and what the device can do.
use anyhow::{Context, Result, bail};
use jni::{
    Env, JValue, JavaVM, jni_sig, jni_str,
    objects::{JByteArray, JClass, JObject, JString},
    refs::Global,
    strings::JNIStr,
};
use rustylight_launcher::AppTarget;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Bridge {
    pub(super) vm: Arc<JavaVM>,
    pub(super) activity: Arc<Global<JObject<'static>>>,
    pub(super) class: Arc<Global<JClass<'static>>>,
}

impl Bridge {
    pub(super) fn new(app: &rustylight_launcher::slint::android::AndroidApp) -> Result<Self> {
        // SAFETY: android-activity hands out the process JavaVM and a global reference to the
        // activity, both valid for the lifetime of the app.
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
        let (activity, class) = vm.attach_current_thread(|env| -> Result<_> {
            // SAFETY: as above; the reference stays valid while this frame lives.
            let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
            let activity = env.new_global_ref(&activity)?;
            // A native thread sees only the system class loader; app classes come from the
            // activity's.
            let loader = env
                .call_method(
                    activity.as_obj(),
                    jni_str!("getClassLoader"),
                    jni_sig!("()Ljava/lang/ClassLoader;"),
                    &[],
                )?
                .l()?;
            let name = env.new_string("dev.rustylight.client.LauncherBridge")?;
            let class = env
                .call_method(
                    &loader,
                    jni_str!("loadClass"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            let class = env.cast_local::<JClass>(class)?;
            Ok((activity, env.new_global_ref(&class)?))
        })?;
        Ok(Self {
            vm: Arc::new(vm),
            activity: Arc::new(activity),
            class: Arc::new(class),
        })
    }

    /// Runs `call` on this thread's permanent attachment, in its own local frame. A Java
    /// exception becomes an error with the exception's message: Kotlin's messages are meant
    /// for the user. It is read here, because the attachment would clear it and keep only
    /// the fact that one was thrown.
    pub(super) fn with<T>(
        &self,
        call: impl FnOnce(&mut Env<'_>, &JClass<'_>, &JObject<'_>) -> jni::errors::Result<T>,
    ) -> Result<T> {
        self.vm.attach_current_thread(|env| -> Result<T> {
            let class: &JClass = &self.class;
            let activity = self.activity.as_obj();
            let result = env.with_local_frame(16, |env| call(env, class, activity));
            if env.exception_check() {
                let throwable = env
                    .exception_occurred()
                    .context("A Java exception is pending but cannot be read")?;
                env.exception_clear();
                let message = env
                    .call_method(
                        &throwable,
                        jni_str!("getMessage"),
                        jni_sig!("()Ljava/lang/String;"),
                        &[],
                    )?
                    .l()?;
                let text = if message.is_null() {
                    "Ошибка платформы Android".to_owned()
                } else {
                    env.cast_local::<JString>(message)?.try_to_string(env)?
                };
                bail!(text);
            }
            Ok(result?)
        })
    }

    pub(super) fn finish(&self) -> Result<()> {
        self.with(|env, class, activity| {
            env.call_static_method(
                class,
                jni_str!("finishLauncher"),
                jni_sig!("(Landroid/app/Activity;)V"),
                &[JValue::Object(activity)],
            )?;
            Ok(())
        })
    }

    pub(super) fn string(&self, method: &JNIStr) -> Result<String> {
        self.with(|env, class, activity| {
            let value = env
                .call_static_method(
                    class,
                    method,
                    jni_sig!("(Landroid/content/Context;)Ljava/lang/String;"),
                    &[JValue::Object(activity)],
                )?
                .l()?;
            env.cast_local::<JString>(value)?.try_to_string(env)
        })
    }

    pub(super) fn put_string(&self, method: &JNIStr, value: &str) -> Result<()> {
        self.with(|env, class, activity| {
            let value = env.new_string(value)?;
            env.call_static_method(
                class,
                method,
                jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V"),
                &[JValue::Object(activity), JValue::Object(&value)],
            )?;
            Ok(())
        })
    }

    pub(super) fn read_profile(&self) -> Result<Option<Vec<u8>>> {
        self.with(|env, class, activity| {
            let value = env
                .call_static_method(
                    class,
                    jni_str!("readProfile"),
                    jni_sig!("(Landroid/content/Context;)[B"),
                    &[JValue::Object(activity)],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            Ok(Some(env.convert_byte_array(
                env.cast_local::<JByteArray>(value)?,
            )?))
        })
    }

    /// The app's cache folder (`Context.getCacheDir`).
    pub(super) fn cache_dir(&self) -> Result<String> {
        self.with(|env, class, activity| {
            let value = env
                .call_static_method(
                    class,
                    jni_str!("cacheDirectory"),
                    jni_sig!("(Landroid/content/Context;)Ljava/lang/String;"),
                    &[JValue::Object(activity)],
                )?
                .l()?;
            env.cast_local::<JString>(value)?.try_to_string(env)
        })
    }

    /// How many times the profile was written in this process, by the launcher or the player.
    pub(super) fn profile_generation(&self) -> Result<i64> {
        self.with(|env, class, _| {
            env.call_static_method(class, jni_str!("profileGeneration"), jni_sig!("()J"), &[])?
                .j()
        })
    }

    pub(super) fn write_profile(&self, snapshot: &[u8]) -> Result<()> {
        self.with(|env, class, activity| {
            let bytes = env.byte_array_from_slice(snapshot)?;
            env.call_static_method(
                class,
                jni_str!("writeProfile"),
                jni_sig!("(Landroid/content/Context;[B)V"),
                &[JValue::Object(activity), JValue::Object(&bytes)],
            )?;
            Ok(())
        })
    }

    pub(super) fn capabilities(&self) -> Result<Capabilities> {
        let json = self.with(|env, class, activity| {
            let value = env
                .call_static_method(
                    class,
                    jni_str!("capabilities"),
                    jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                    &[JValue::Object(activity)],
                )?
                .l()?;
            env.cast_local::<JString>(value)?.try_to_string(env)
        })?;
        Ok(serde_json::from_str(&json)?)
    }

    pub(super) fn is_tv(&self) -> Result<bool> {
        self.with(|env, class, activity| {
            env.call_static_method(
                class,
                jni_str!("isTv"),
                jni_sig!("(Landroid/content/Context;)Z"),
                &[JValue::Object(activity)],
            )?
            .z()
        })
    }

    pub(super) fn start_session(
        &self,
        id: i64,
        address: &str,
        app: i32,
        mode: &str,
        overrides: &str,
    ) -> Result<()> {
        self.with(|env, class, activity| {
            let address = env.new_string(address)?;
            let mode = env.new_string(mode)?;
            let overrides = env.new_string(overrides)?;
            env.call_static_method(
                class,
                jni_str!("startSession"),
                jni_sig!("(Landroid/app/Activity;JLjava/lang/String;ILjava/lang/String;Ljava/lang/String;)V"),
                &[
                    JValue::Object(activity),
                    JValue::Long(id),
                    JValue::Object(&address),
                    JValue::Int(app),
                    JValue::Object(&mode),
                    JValue::Object(&overrides),
                ],
            )?;
            Ok(())
        })
    }

    /// The launcher is behind a stream it started (also in picture-in-picture) or behind
    /// another app.
    pub(super) fn in_background(&self) -> Result<bool> {
        self.with(|env, class, _| {
            env.call_static_method(class, jni_str!("inBackground"), jni_sig!("()Z"), &[])?
                .z()
        })
    }

    pub(super) fn multicast(&self, enabled: bool) -> Result<()> {
        self.with(|env, class, activity| {
            env.call_static_method(
                class,
                jni_str!("multicast"),
                jni_sig!("(Landroid/content/Context;Z)V"),
                &[JValue::Object(activity), JValue::Bool(enabled)],
            )?;
            Ok(())
        })
    }

    pub(super) fn add_shortcut(&self, target: &AppTarget) -> Result<()> {
        self.with(|env, class, activity| {
            let address = env.new_string(&target.address)?;
            let host = env.new_string(&target.host_id)?;
            let title = env.new_string(&target.title)?;
            env.call_static_method(
                class,
                jni_str!("addShortcut"),
                jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;)V"),
                &[
                    JValue::Object(activity),
                    JValue::Object(&address),
                    JValue::Object(&host),
                    JValue::Int(target.app),
                    JValue::Object(&title),
                ],
            )?;
            Ok(())
        })
    }
}

#[derive(Clone, Default, Deserialize)]
pub(super) struct Capabilities {
    pub(super) hevc: bool,
    #[serde(default)]
    pub(super) hevc120: bool,
    pub(super) av1: bool,
    pub(super) hdr: bool,
    pub(super) audio: Vec<i32>,
    pub(super) tv: bool,
    pub(super) shortcuts: bool,
    /// Wi-Fi Direct whose listening the player can stop for a stream (Android 13 and later).
    #[serde(default, rename = "wifiDirect")]
    pub(super) wifi_direct: bool,
}
