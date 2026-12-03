// The phone app for iOS and Android: one Kotlin Multiplatform project (sc-9048). `shared` holds the core and every
// screen (Compose Multiplatform); `androidApp` and `iosApp` (an Xcode project, iosApp/project.yml) are thin hosts.
// The older apps beside it (ios/, android/, core/, android-core/) are separate builds until this one replaces them.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}
rootProject.name = "fleetlayer-mobile"
include(":shared", ":androidApp")
