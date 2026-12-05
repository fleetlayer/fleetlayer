import java.net.URI
import java.security.MessageDigest

// The core and every screen, for Android, iOS and the JVM (where the tests run fastest, and a desktop app later).
plugins {
    alias(libs.plugins.kotlin.multiplatform)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.android.kmp.library)
    alias(libs.plugins.compose.multiplatform)
    alias(libs.plugins.compose.compiler)
}

// The lines the node's own image rule is tested with (its Rust tests read the same file), as a constant for the common
// tests: they run on targets that can't read files.
val imageLines = layout.projectDirectory.file("../core/Tests/FleetlayerCoreTests/image-lines.json")
val imageLinesSource = layout.buildDirectory.dir("generated/imageLines/kotlin")
val generateImageLines = tasks.register("generateImageLines") {
    val from = imageLines
    val to = imageLinesSource
    inputs.file(from)
    outputs.dir(to)
    doLast {
        val literal = from.asFile.readText()
            .replace("\\", "\\\\").replace("\"", "\\\"").replace("$", "\\$")
            .replace("\n", "\\n").replace("\r", "\\r").replace("\t", "\\t")
        val file = to.get().file("ai/fleetlayer/mobile/core/ImageLines.kt").asFile
        file.parentFile.mkdirs()
        file.writeText(
            "package ai.fleetlayer.mobile.core\n\n" +
                "// Made by the build from apps/mobile/core/Tests/FleetlayerCoreTests/image-lines.json.\n" +
                "internal const val IMAGE_LINES_JSON = \"$literal\"\n",
        )
    }
}

kotlin {
    android {
        namespace = "ai.fleetlayer.mobile.shared"
        compileSdk { version = release(libs.versions.android.compileSdk.get().toInt()) { minorApiLevel = 2 } }
        minSdk = libs.versions.android.minSdk.get().toInt()
        withHostTest {}
        // Compose resources (the icon font) are packaged as Android resources.
        androidResources { enable = true }
    }
    jvm()
    listOf(iosArm64(), iosSimulatorArm64()).forEach { target ->
        target.binaries.framework {
            baseName = "Shared"
            isStatic = true
        }
    }
    jvmToolchain(17)

    sourceSets {
        commonMain.dependencies {
            implementation(libs.compose.runtime)
            implementation(libs.compose.foundation)
            implementation(libs.compose.material3)
            implementation(libs.compose.ui)
            implementation(libs.compose.components.resources)
            implementation(libs.navigationevent.compose)
            implementation(libs.kotlinx.coroutines.core)
            implementation(libs.kotlinx.serialization.json)
            // The network, in the app layer only: the core takes its requests through the Transport interface.
            implementation(libs.ktor.client.core)
        }
        // What Android and the JVM share (files, the HTTP engine), compiled into each of them.
        androidMain { kotlin.srcDir("src/javaShared/kotlin") }
        jvmMain { kotlin.srcDir("src/javaShared/kotlin") }
        // The system's photo and file pickers, through the activity's result launcher.
        androidMain.dependencies {
            implementation(libs.activity.compose)
            // The fingerprint and face prompts for the lock and the approving key, and the sign-in sheet.
            implementation(libs.biometric)
            implementation(libs.browser)
            implementation(libs.ktor.client.okhttp)
            implementation(libs.bouncycastle)
            // Scanning a browser's pairing code (Scanner.android.kt).
            implementation(libs.camera.camera2)
            implementation(libs.camera.lifecycle)
            implementation(libs.camera.view)
            implementation(libs.zxing.core)
            // Crash reports: sentry-android without session replay (never wanted) or the NDK's native handler, whose
            // reports would skip the filter that takes out anything naming the person (CrashReports.android.kt).
            implementation("io.sentry:sentry-kotlin-multiplatform:${libs.versions.sentry.kmp.get()}") {
                exclude(group = "io.sentry", module = "sentry-android-replay")
                exclude(group = "io.sentry", module = "sentry-android-ndk")
            }
        }
        jvmMain.dependencies {
            implementation(libs.ktor.client.okhttp)
            implementation(libs.bouncycastle)
        }
        iosMain.dependencies {
            implementation(libs.ktor.client.darwin)
            implementation(libs.sentry.kmp)
        }
        commonTest.dependencies {
            implementation(kotlin("test"))
            implementation(libs.kotlinx.coroutines.test)
            implementation(libs.ktor.client.mock)
        }
        commonTest { kotlin.srcDir(generateImageLines) }
    }
}

// The Kotlin side of the crash reports calls sentry-cocoa, which the app links (iosApp/project.yml's Sentry package).
// The test executables are linked here, so they get the same version's framework: downloaded once, checked against
// the checksum sentry-cocoa's Package.swift gives, and loaded from where it's unpacked.
val sentryCocoa = "9.35.0"
val sentryCocoaSum = "a59b69fcdbe19a30f376d83b1f3a387d05d5b9ee6064d7f62d48b4a6320c6625"
val sentryCocoaDir = layout.buildDirectory.dir("sentry-cocoa/$sentryCocoa")
val fetchSentryCocoa = tasks.register("fetchSentryCocoa") {
    val to = sentryCocoaDir
    val version = sentryCocoa
    val sum = sentryCocoaSum
    outputs.dir(to)
    doLast {
        val dir = to.get().asFile
        val zip = File(dir, "Sentry-Dynamic.xcframework.zip")
        dir.mkdirs()
        val url = "https://github.com/getsentry/sentry-cocoa/releases/download/$version/Sentry-Dynamic.xcframework.zip"
        URI(url).toURL().openStream().use { input -> zip.outputStream().use { input.copyTo(it) } }
        val digest = MessageDigest.getInstance("SHA-256").digest(zip.readBytes())
        val got = digest.joinToString("") { "%02x".format(it) }
        if (got != sum) {
            zip.delete()
            throw GradleException("Sentry-Dynamic.xcframework.zip $version has SHA-256 $got, not $sum")
        }
        val unzipped = ProcessBuilder("/usr/bin/unzip", "-qo", zip.path, "-d", dir.path).inheritIO().start().waitFor()
        if (unzipped != 0) throw GradleException("couldn't unpack ${zip.path}")
        zip.delete()
    }
}
kotlin.targets.withType<org.jetbrains.kotlin.gradle.plugin.mpp.KotlinNativeTarget>().configureEach {
    val slice = if (name == "iosSimulatorArm64") "ios-arm64_x86_64-simulator" else "ios-arm64"
    val frameworks = sentryCocoaDir.get().dir("Sentry-Dynamic.xcframework/$slice").asFile.path
    binaries.withType<org.jetbrains.kotlin.gradle.plugin.mpp.TestExecutable>().configureEach {
        linkerOpts("-F$frameworks", "-rpath", frameworks)
        linkTaskProvider.configure { dependsOn(fetchSentryCocoa) }
    }
}

compose.resources {
    packageOfResClass = "ai.fleetlayer.mobile.resources"
    publicResClass = false
}
