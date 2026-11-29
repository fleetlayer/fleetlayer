// swift-tools-version: 6.0
import PackageDescription

// The phone app's core: what the control plane sends, and the rules for showing it (lists, timelines, the outbox).
// Foundation only, no Apple UI, so it builds and tests on Linux and can be shared with an Android app later.
let package = Package(
    name: "FleetlayerCore",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "FleetlayerCore", targets: ["FleetlayerCore"])],
    targets: [
        .target(name: "FleetlayerCore"),
        .testTarget(name: "FleetlayerCoreTests", dependencies: ["FleetlayerCore"]),
    ]
)
