// Android's host for the shared app: an activity that shows it.
plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.compose.compiler)
}

android {
    namespace = "ai.fleetlayer.mobile.android"
    // Compose 1.13 needs API 37.1 or later: 37.2.
    compileSdk { version = release(libs.versions.android.compileSdk.get().toInt()) { minorApiLevel = 2 } }
    defaultConfig {
        // The iPhone app's ID, the one Google Play lists it under (it can't change once published). The address the
        // sign-in page comes back to keeps its own scheme (`ai.fleetlayer.mobile:/`, AndroidManifest.xml), shared
        // with the iPhone app.
        applicationId = "ai.fleetlayer.app"
        minSdk = libs.versions.android.minSdk.get().toInt()
        targetSdk = libs.versions.android.compileSdk.get().toInt()
        versionCode = 6
        versionName = "0.3.2"
        // Where crash reports go, given by the builds that reach people (SENTRY_DSN=…, from 1Password) and kept out of
        // the repository, so nobody else's build reports to DocSpring's Sentry. Empty: none.
        manifestPlaceholders["sentryDsn"] = providers.environmentVariable("SENTRY_DSN").orElse("").get()
    }
    // The release is built unsigned (scripts/kmp.sh release) and signed on the Mac with the upload key from 1Password
    // (scripts/android-release): no signing key reaches the build server.
    buildTypes { release { isMinifyEnabled = false } }
    buildFeatures { compose = true }
    // The screenshots' test (src/test, ScreenshotsTest) draws the app with Robolectric, which needs the app's resources.
    testOptions {
        unitTests {
            isIncludeAndroidResources = true
            all { test ->
                // Pictures only when asked for, into $SHOTS (CI's screenshots step): Roborazzi saves only when recording.
                providers.environmentVariable("SHOTS").orNull?.let {
                    test.systemProperty("roborazzi.test.record", "true")
                    test.environment("SHOTS", it)
                    // The pictures aren't the task's outputs: never take it from the cache or call it up to date, or
                    // no test runs and the folder stays empty.
                    test.outputs.upToDateWhen { false }
                    test.outputs.cacheIf { false }
                }
            }
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation(project(":shared"))
    implementation(libs.activity.compose)
    implementation(libs.fragment)
    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    testImplementation(libs.roborazzi)
    testImplementation(libs.compose.ui.test.junit4)
    // Layouts for the tests that draw a control of their own (TapAreaTest).
    testImplementation(libs.compose.foundation)
}
