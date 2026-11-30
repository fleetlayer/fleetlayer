// swift-tools-version: 6.0
import PackageDescription

// The phone app's core (../core) behind a narrow facade for Kotlin: a few entry points that take and give JSON, and
// the JNI functions an Android app (or a JVM test) loads them through. The core itself isn't changed by this.
let package = Package(
    name: "FleetlayerCoreAndroid",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "FleetlayerCoreAndroid", type: .dynamic, targets: ["FleetlayerCoreAndroid"])],
    dependencies: [.package(path: "../core")],
    targets: [
        // jni.h and the few JNI calls the glue makes, as C (variadic calls and the JDK's and NDK's differing types).
        .target(name: "CJNI"),
        // The facade in plain Swift, with no JNI: tested with `swift test` like the core.
        .target(name: "FleetlayerCoreFacade", dependencies: [.product(name: "FleetlayerCore", package: "core")]),
        .target(
            name: "FleetlayerCoreAndroid", dependencies: ["CJNI", "FleetlayerCoreFacade"],
            swiftSettings: [.swiftLanguageMode(.v5)]),
        .testTarget(name: "FleetlayerCoreFacadeTests", dependencies: ["FleetlayerCoreFacade"]),
    ]
)
