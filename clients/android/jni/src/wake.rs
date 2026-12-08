use anyhow::Result;
use jni::{
    Env, JavaVM, jni_sig, jni_str,
    objects::{JMethodID, JObject},
    refs::Global,
    signature::{Primitive, ReturnType},
};

pub(crate) struct JavaWake {
    vm: JavaVM,
    target: Global<JObject<'static>>,
    run: JMethodID,
}

impl JavaWake {
    pub(crate) fn new(env: &mut Env<'_>, runnable: &JObject<'_>) -> Result<Self> {
        let class = env.get_object_class(runnable)?;
        Ok(Self {
            run: env.get_method_id(&class, jni_str!("run"), jni_sig!("()V"))?,
            vm: env.get_java_vm()?,
            target: env.new_global_ref(runnable)?,
        })
    }

    pub(crate) fn signal(&self) {
        // A permanent attachment: the JNI crate detaches native threads on exit, and an
        // attached thread (the Android main thread for Choreographer events) is reused.
        let _ = self
            .vm
            .attach_current_thread(|env| -> jni::errors::Result<()> {
                // SAFETY: run was resolved with ()V on the class of this global reference.
                let result = unsafe {
                    env.call_method_unchecked(
                        self.target.as_obj(),
                        self.run,
                        ReturnType::Primitive(Primitive::Void),
                        &[],
                    )
                };
                if matches!(result, Err(jni::errors::Error::JavaException)) {
                    env.exception_describe();
                    env.exception_clear();
                }
                Ok(())
            });
    }
}
