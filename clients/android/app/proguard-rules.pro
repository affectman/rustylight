# R8 shrinks and optimizes the release build, but does not rename. Rustylight is open source,
# and the crash traces the app sends with its session reports (ExitReasons.kt) must stay
# readable without a mapping file of that exact build.
-dontobfuscate
-keepattributes SourceFile,LineNumberTable

# The Rust library (clients/android/jni) reaches the classes and members below by name through
# JNI, where R8 cannot see the calls. Without these rules R8 removes or inlines them, and the
# release build fails at run time with NoClassDefFoundError or NoSuchMethodError, while the
# debug build keeps working. scripts/check-jni-names.py checks the built APKs against the names
# the Rust code uses.

# lib.rs `throw` and `throw_new`: thrown by class name with the (String) constructor.
-keep class dev.rustylight.client.StreamInterrupted { <init>(java.lang.String); }
-keep class dev.rustylight.client.NativeMediaFailure { <init>(java.lang.String); }
-keep class dev.rustylight.client.HostRejected { <init>(java.lang.String); }
-keep class dev.rustylight.client.PairingRequired { <init>(java.lang.String); }
-keep class dev.rustylight.client.TrustChanged { <init>(java.lang.String); }

# launcher/bridge.rs loads LauncherBridge through the activity's class loader; bridge.rs,
# front.rs and host.rs call its @JvmStatic methods. Every public static method stays, so a new
# one for the launcher needs no rule here.
-keep class dev.rustylight.client.LauncherBridge {
    public static <methods>;
}

# lib.rs `pump` and media.rs call these on the MediaPipeline that Native.pump and
# Native.attachMediaSinks receive.
-keep class dev.rustylight.client.MediaPipeline {
    public void video(java.nio.ByteBuffer);
    public void audio(byte[]);
    public void hdrMode(boolean, byte[]);
    public void rumble(int, int, int);
    public void rumbleTriggers(int, int, int);
    public void clipboard(java.lang.String);
    public void displays(java.lang.String);
    public void sessionMoved();
    public byte[][] videoConfig(java.nio.ByteBuffer, boolean);
    public void nativeVideoStarted();
    public void nativeAudioStarted();
    public void openAudioEffects(int);
}
