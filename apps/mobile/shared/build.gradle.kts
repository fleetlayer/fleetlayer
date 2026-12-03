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
        }
        // The system's photo and file pickers, through the activity's result launcher.
        androidMain.dependencies {
            implementation(libs.activity.compose)
        }
        commonTest.dependencies {
            implementation(kotlin("test"))
            implementation(libs.kotlinx.coroutines.test)
        }
        commonTest { kotlin.srcDir(generateImageLines) }
    }
}

compose.resources {
    packageOfResClass = "ai.fleetlayer.mobile.resources"
    publicResClass = false
}
