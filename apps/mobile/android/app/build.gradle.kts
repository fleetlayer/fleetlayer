plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "dev.fleetlayer.mobile"
    compileSdk = 35
    buildToolsVersion = "35.0.0"

    defaultConfig {
        applicationId = "ai.fleetlayer.mobile"
        // The core's Android build is made for API 28 and up.
        minSdk = 28
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    sourceSets["main"].apply {
        // The Kotlin class over the shared Swift core lives with the core, where its own test compiles it.
        kotlin.srcDirs("src/main/kotlin", "../../android-core/kotlin/main")
        // The core's libraries, as `scripts/on-dev android-core LINKING=static` leaves them.
        jniLibs.srcDirs("../../android-core/out/static/jniLibs")
        // The licences of what the core carries, shown in Settings.
        assets.srcDirs("build/licence-assets")
    }

    packaging {
        // Stored uncompressed and page-aligned, so Android maps them straight from the APK.
        jniLibs.useLegacyPackaging = false
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    implementation(libs.activity.compose)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.kotlinx.coroutines.android)
}

// The licence texts live with the core; the app packs them under assets/licenses.
val licences = tasks.register<Copy>("licenceAssets") {
    from("../../android-core/licenses")
    into(layout.buildDirectory.dir("licence-assets/licenses"))
}
tasks.named("preBuild") { dependsOn(licences) }
