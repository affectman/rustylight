package dev.rustylight.client

import java.lang.reflect.Modifier
import org.junit.Assert.assertTrue
import org.junit.Test

/** The Rust launcher finds these static methods by name and JNI signature at run time. */
class JniBridgeTest {
    // As called in clients/android/jni/src/launcher.rs (call_static_method, string, put_string).
    private val calls = mapOf(
        "finishLauncher" to "(Landroid/app/Activity;)V",
        "readPrefs" to "(Landroid/content/Context;)Ljava/lang/String;",
        "readSettings" to "(Landroid/content/Context;)Ljava/lang/String;",
        "resetPrefs" to "(Landroid/content/Context;)Ljava/lang/String;",
        "resetProfile" to "(Landroid/content/Context;)Ljava/lang/String;",
        "takeProfileNotice" to "(Landroid/content/Context;)Ljava/lang/String;",
        "writePrefs" to "(Landroid/content/Context;Ljava/lang/String;)V",
        "writeSettings" to "(Landroid/content/Context;Ljava/lang/String;)V",
        "readProfile" to "(Landroid/content/Context;)[B",
        "writeProfile" to "(Landroid/content/Context;[B)V",
        "profileGeneration" to "()J",
        "cacheDirectory" to "(Landroid/content/Context;)Ljava/lang/String;",
        "capabilities" to "(Landroid/app/Activity;)Ljava/lang/String;",
        "isTv" to "(Landroid/content/Context;)Z",
        "startSession" to "(Landroid/app/Activity;JLjava/lang/String;ILjava/lang/String;Ljava/lang/String;)V",
        "multicast" to "(Landroid/content/Context;Z)V",
        "addShortcut" to "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;)V",
        "sendSessionReports" to "(Landroid/app/Activity;)V",
        "updateApp" to "(Landroid/app/Activity;)V",
    )

    private fun descriptor(type: Class<*>): String = when (type) {
        Void.TYPE -> "V"
        java.lang.Long.TYPE -> "J"
        Integer.TYPE -> "I"
        java.lang.Boolean.TYPE -> "Z"
        java.lang.Byte.TYPE -> "B"
        else -> if (type.isArray) "[" + descriptor(type.componentType!!) else "L" + type.name.replace('.', '/') + ";"
    }

    @Test fun staticMethodsMatchTheSignaturesRustCalls() {
        val methods = LauncherBridge::class.java.declaredMethods.filter { Modifier.isStatic(it.modifiers) }
        for ((name, signature) in calls) {
            val found = methods.filter { it.name == name }
                .map { method -> "(" + method.parameterTypes.joinToString("") { descriptor(it) } + ")" + descriptor(method.returnType) }
            assertTrue("$name$signature is not among $found", signature in found)
        }
    }
}
