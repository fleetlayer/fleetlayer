// swift-tools-version: 6.0
import PackageDescription

// The approver keys of an Apple device (two Secure Enclave keys) and the signed calls made with them. Shared by the
// iPhone app's Approvals tab and Fleetlayer Approve for the Mac, so the two can't drift apart. Apple platforms only:
// the bytes that are signed come from FleetlayerCore, which is tested everywhere.
let package = Package(
    name: "ApproverKeys",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [
        .library(name: "ApproverKeys", targets: ["ApproverKeys"]),
        // What a request looks like, the same on the phone and the Mac.
        .library(name: "ApproverUI", targets: ["ApproverUI"]),
    ],
    dependencies: [.package(path: "../../mobile/core")],
    targets: [
        .target(name: "ApproverKeys", dependencies: [.product(name: "FleetlayerCore", package: "core")]),
        .target(name: "ApproverUI", dependencies: [.product(name: "FleetlayerCore", package: "core")]),
        .testTarget(name: "ApproverKeysTests", dependencies: ["ApproverKeys"]),
    ]
)
