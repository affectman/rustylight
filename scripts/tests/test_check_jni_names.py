import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "check_jni_names", Path(__file__).resolve().parents[1] / "check-jni-names.py"
)
checker = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(checker)

RUST = r'''
let class = env.call_method(&loader, jni_str!("loadClass"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"), &[])?;
let name = env.new_string("dev.rustylight.client.LauncherBridge")?;
throw(env, jni_str!("dev/rustylight/client/StreamInterrupted"), message)?;
let method = if trigger { jni_str!("rumbleTriggers") } else { jni_str!("rumble") };
env.call_method(&output, method, jni_sig!("(III)V"), &[])?;
self.bridge.string(jni::jni_str!("readPrefs"))?;
env.throw_new(jni_str!("java/lang/IllegalStateException"), "x")?;
'''

DEXDUMP = '''
Class #0            -
  Class descriptor  : 'Ldev/rustylight/client/MediaPipeline;'
  Virtual methods   -
    #0              : (in Ldev/rustylight/client/MediaPipeline;)
      name          : 'rumble'
      type          : '(III)V'
Class #1            -
  Class descriptor  : 'Landroidx/compose/Thing;'
  Virtual methods   -
    #0              : (in Landroidx/compose/Thing;)
      name          : 'readPrefs'
      type          : '()V'
'''


class JniNameTests(unittest.TestCase):
    def test_reads_classes_methods_and_signatures_from_the_rust_code(self):
        thrown, loaded, methods = checker.required_names([RUST])
        self.assertEqual(thrown, {"Ldev/rustylight/client/StreamInterrupted;"})
        self.assertEqual(loaded, {"Ldev/rustylight/client/LauncherBridge;"})
        # A name chosen at run time keeps the signature of the call that follows it; the
        # platform's own methods and classes are not the app's to keep.
        self.assertEqual(methods, {("rumbleTriggers", None), ("rumble", "(III)V"), ("readPrefs", None)})

    def test_only_the_apps_classes_count(self):
        classes = checker.app_methods(DEXDUMP)
        self.assertEqual(classes, {"Ldev/rustylight/client/MediaPipeline;": {("rumble", "(III)V")}})


if __name__ == "__main__":
    unittest.main()
