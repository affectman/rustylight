use anyhow::Result;
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JMethodID, JObject},
    signature::{Primitive, ReturnType},
};

pub(crate) struct JavaWake {
    vm: JavaVM,
    target: GlobalRef,
    run: JMethodID,
}

impl JavaWake {
    pub(crate) fn new(env: &mut JNIEnv<'_>, runnable: &JObject<'_>) -> Result<Self> {
        let class = env.get_object_class(runnable)?;
        Ok(Self {
            run: env.get_method_id(class, "run", "()V")?,
            vm: env.get_java_vm()?,
            target: env.new_global_ref(runnable)?,
        })
    }

    pub(crate) fn signal(&self) {
        // The JNI crate detaches native threads on exit. Its fast path reuses a thread's
        // existing JNIEnv, including the Android main thread for Choreographer events.
        if let Ok(mut env) = self.vm.attach_current_thread_permanently() {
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
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
        }
    }
}
