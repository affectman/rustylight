import javax.inject.Inject
import org.gradle.process.ExecOperations

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// Every ABI gets its own APK. The Slint launcher renders with Skia; rust-skia ships prebuilt
// libraries only for arm64-v8a and x86_64, armeabi-v7a uses our archive (clients/android/skia).
// Pick a subset with -Prustylight.abis=arm64-v8a,x86_64.
val supportedAbis = (findProperty("rustylight.abis") as String? ?: "arm64-v8a,armeabi-v7a,x86_64").split(',').map { it.trim() }
// The version code of each split ends in this digit, so an update never swaps a 64-bit install for
// the 32-bit build on a device that runs both.
val abiVersionDigit = mapOf("armeabi-v7a" to 1, "x86_64" to 2, "arm64-v8a" to 3)
// The native media path (AMediaCodec, AAudio, Rust) is the default since 1.2: fewer hops per frame
// and no polling. It falls back to the Java path by itself when it cannot open; build with
// -Prustylight.ndkMedia=false to ship only the Java path.
val ndkMedia = providers.gradleProperty("rustylight.ndkMedia").map(String::toBooleanStrict).orElse(true).get()

val stableSigning = listOf(
    "RUSTYLIGHT_ANDROID_KEYSTORE",
    "RUSTYLIGHT_ANDROID_STORE_PASSWORD",
    "RUSTYLIGHT_ANDROID_KEY_ALIAS",
    "RUSTYLIGHT_ANDROID_KEY_PASSWORD",
).map { providers.environmentVariable(it).orNull?.takeIf(String::isNotBlank) }
val signingRequired = providers.environmentVariable("RUSTYLIGHT_ANDROID_SIGNING_REQUIRED").orNull == "1"
val useStableSigning = signingRequired || stableSigning.any { it != null }
val unsignedPreview = providers.gradleProperty("rustylight.unsignedPreview")
    .map(String::toBooleanStrict).orElse(false).get()
require(!unsignedPreview || !useStableSigning) {
    "Unsigned Android preview cannot use stable signing credentials."
}
require(!useStableSigning || stableSigning.all { it != null }) {
    "Android stable signing requires the keystore, the store password, the key alias and the key password."
}

// Every release must install over the previous one, so the version code follows the
// version name rather than the git history: 1.5.0 gives 10500, and each ABI split then
// becomes 10500 * 10 + its digit (105001..105003). The last builds numbered by history
// were 1.4.0 (1331..1333), so this stays above them. -PversionCode=N still overrides it.
// The version is the workspace's, `[workspace.package]` in the repository's Cargo.toml, as for
// every other client; scripts/release/bump-version.ps1 changes it there.
val appVersionName: String = providers.fileContents(rootProject.layout.projectDirectory.file("../../Cargo.toml")).asText.get().let { manifest ->
    Regex("""(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"""").find(manifest)?.groupValues?.get(1)
        ?: error("Cargo.toml has no [workspace.package] version")
}
val appVersionCode: Int = providers.gradleProperty("versionCode").orNull?.toIntOrNull()
    ?: appVersionName.split('.').map(String::toInt).let { (major, minor, patch) ->
        require(minor < 100 && patch < 100) { "versionCode leaves two digits for minor and patch" }
        major * 10000 + minor * 100 + patch
    }

android {
    namespace = "dev.rustylight.client"
    // Compose 1.13 needs the 37.1 APIs or newer; the platform package is android-37.2.
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    // The same NDK that builds the Rust library (build_native.py, android.yml).
    ndkVersion = "29.0.14206865"
    defaultConfig {
        applicationId = "dev.rustylight.client"
        minSdk = 29
        targetSdk = 37
        versionCode = appVersionCode
        versionName = appVersionName
        buildConfigField("boolean", "NDK_MEDIA", ndkMedia.toString())
    }
    splits.abi {
        isEnable = true
        reset()
        include(*supportedAbis.toTypedArray())
        isUniversalApk = false
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    if (useStableSigning) {
        signingConfigs.create("stablePreview") {
            storeFile = file(requireNotNull(stableSigning[0]))
            storePassword = stableSigning[1]
            keyAlias = stableSigning[2]
            keyPassword = stableSigning[3]
        }
    }
    // R8 for the release build and the previews made from it: without it every APK carried
    // 25 MB of Compose and AndroidX bytecode nobody calls, and Compose runs slower unoptimized.
    // proguard-rules.pro keeps what the Rust library reaches by name through JNI.
    buildTypes.getByName("release") {
        isMinifyEnabled = true
        isShrinkResources = true
        proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
    }
    buildTypes.create("preview") {
        initWith(buildTypes.getByName("release"))
        signingConfig = when {
            unsignedPreview -> null
            useStableSigning -> signingConfigs.getByName("stablePreview")
            else -> signingConfigs.getByName("debug")
        }
        matchingFallbacks += "release"
    }
    sourceSets.getByName("main").jniLibs.directories.add(layout.buildDirectory.dir("rustJni").get().asFile.absolutePath)
    // Known false positives (back handling through OnBackInvokedCallback, receiver flags passed
    // on API 33+, ComponentActivity.dispatchKeyEvent) are recorded here; new issues still fail.
    lint {
        baseline = file("lint-baseline.xml")
    }
}

/** The gettext catalogs of clients/launcher/locales, as assets/locales for the Kotlin player. */
abstract class CopyLocales : DefaultTask() {
    @get:InputDirectory abstract val source: DirectoryProperty
    @get:OutputDirectory abstract val output: DirectoryProperty

    @TaskAction fun copy() {
        val root = source.get().asFile
        val target = output.get().asFile.resolve("locales")
        target.deleteRecursively()
        root.walkTopDown().filter { it.isFile && it.extension == "po" }.forEach {
            it.copyTo(target.resolve(it.relativeTo(root)), overwrite = true)
        }
    }
}
val copyLocales = tasks.register<CopyLocales>("copyLocales") {
    source.set(rootDir.parentFile.resolve("launcher/locales"))
    output.set(layout.buildDirectory.dir("generated/localeAssets"))
}

/** LICENSE and the third-party notices (scripts/package-notices.py) as assets/licenses. */
abstract class ThirdPartyNotices @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputFile abstract val script: RegularFileProperty
    @get:InputFile abstract val license: RegularFileProperty
    @get:InputFile abstract val lockfile: RegularFileProperty
    @get:Input abstract val python: Property<String>
    @get:OutputDirectory abstract val output: DirectoryProperty

    @TaskAction fun generate() {
        val target = output.get().asFile.resolve("licenses")
        target.deleteRecursively()
        target.mkdirs()
        license.get().asFile.copyTo(target.resolve("LICENSE.txt"), overwrite = true)
        exec.exec {
            workingDir(lockfile.get().asFile.parentFile)
            commandLine(python.get(), "-I", script.get().asFile, "aarch64-linux-android", target.resolve("THIRD-PARTY-NOTICES.txt"))
        }
    }
}
val thirdPartyNotices = tasks.register<ThirdPartyNotices>("thirdPartyNotices") {
    val repository = rootDir.parentFile.parentFile
    script.set(repository.resolve("scripts/package-notices.py"))
    license.set(repository.resolve("LICENSE"))
    lockfile.set(repository.resolve("Cargo.lock"))
    python.set(if (System.getProperty("os.name").startsWith("Windows")) "python" else "python3")
    output.set(layout.buildDirectory.dir("generated/noticeAssets"))
}

androidComponents.onVariants { variant ->
    variant.sources.assets?.addGeneratedSourceDirectory(copyLocales, CopyLocales::output)
    variant.sources.assets?.addGeneratedSourceDirectory(thirdPartyNotices, ThirdPartyNotices::output)
    variant.outputs.forEach { output ->
        val abi = output.filters.single { it.filterType == com.android.build.api.variant.FilterConfiguration.FilterType.ABI }.identifier
        output.versionCode.set((output.versionCode.orNull ?: 1) * 10 + abiVersionDigit.getValue(abi))
    }
}

// Gradle root is clients/android; the Cargo workspace is two levels up.
val workspace = rootDir.parentFile.parentFile
val sdkLocation = androidComponents.sdkComponents.sdkDirectory
val buildRust = tasks.register<Exec>("buildRust") {
    workingDir(workspace)
    inputs.files(rootProject.file("build_native.py"), workspace.resolve("Cargo.toml"), workspace.resolve("Cargo.lock"))
    inputs.files(fileTree(workspace.resolve("core")) { include("**/*.rs", "**/Cargo.toml") })
    inputs.files(fileTree(rootProject.file("jni")) { include("**/*.rs", "Cargo.toml", "native/**/*.cpp", "native/**/*.h") })
    inputs.files(fileTree(workspace.resolve("clients/launcher")) { include("**/*.rs", "**/*.slint", "**/*.ttf", "Cargo.toml") })
    val output = layout.buildDirectory.dir("rustJni")
    outputs.files(supportedAbis.map { abi -> output.map { it.file("$abi/librustylight_android.so") } })
    environment("JAVA_HOME", System.getProperty("java.home"))
    doFirst {
        val python = if (System.getProperty("os.name").startsWith("Windows")) "python" else "python3"
        commandLine(python, "clients/android/build_native.py", sdkLocation.get().asFile, output.get().asFile, *supportedAbis.toTypedArray())
    }
}
tasks.matching { it.name.startsWith("merge") && it.name.endsWith("JniLibFolders") }.configureEach {
    dependsOn(buildRust)
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2026.12.00"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.lifecycle:lifecycle-viewmodel:2.11.0")
    testImplementation("junit:junit:4.13.2")
}
