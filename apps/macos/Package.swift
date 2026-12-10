// swift-tools-version:5.9
// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PackageDescription

let package = Package(
    name: "Perpendiculars",
    platforms: [.macOS(.v14)],
    targets: [
        // Talking to perpctl, and the data it returns. No UI, so it is unit-tested.
        .target(name: "PerpKit", path: "Sources/PerpKit"),
        .executableTarget(
            name: "Perpendiculars",
            dependencies: ["PerpKit"],
            path: "Sources/Perpendiculars"
        ),
        .testTarget(name: "PerpKitTests", dependencies: ["PerpKit"], path: "Tests/PerpKitTests"),
    ]
)
