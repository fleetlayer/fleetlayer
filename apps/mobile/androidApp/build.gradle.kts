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
        // The same ID as the Android app it replaces (apps/mobile/android).
        applicationId = "ai.fleetlayer.mobile"
        minSdk = libs.versions.android.minSdk.get().toInt()
        targetSdk = libs.versions.android.compileSdk.get().toInt()
        versionCode = 2
        versionName = "0.2.0"
        // Where crash reports go, given by the builds that reach people (SENTRY_DSN=…, from 1Password) and kept out of
        // the repository, so nobody else's build reports to DocSpring's Sentry. Empty: none.
        manifestPlaceholders["sentryDsn"] = providers.environmentVariable("SENTRY_DSN").orElse("").get()
    }
    buildFeatures { compose = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation(project(":shared"))
    implementation(libs.activity.compose)
    implementation(libs.fragment)
}
