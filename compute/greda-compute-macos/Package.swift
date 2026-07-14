// swift-tools-version:5.9
//
// greda-compute-macos — the Core ML / ANE compute shim (ADR-0007).
//
// Builds a C-ABI dynamic library that wraps a Core ML model with
// `MLComputeUnits.all`, so the Rust engine can reach the Apple Neural Engine
// without linking Swift/ObjC into `greda-core`. The engine links this dylib
// only on macOS, behind the `compute-coreml` Cargo feature.
//
// Build the dylib:
//   swift build -c release
//   # products land in .build/release/libGredaComputeMacOS.dylib
//
// See `compute/greda-compute-macos/README.md` for the build.rs link glue the
// coordinator adds to `greda-core` when `compute-coreml` is enabled.

import PackageDescription

let package = Package(
    name: "GredaComputeMacOS",
    platforms: [.macOS(.v14)],
    products: [
        .library(
            name: "GredaComputeMacOS",
            type: .dynamic,
            targets: ["GredaComputeMacOS"]
        )
    ],
    targets: [
        .target(
            name: "GredaComputeMacOS",
            path: "Sources/GredaComputeMacOS"
        )
    ]
)
