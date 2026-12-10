// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import CoreGraphics

/// What to ask Windows for, for a window: its size and scaling.
public struct DisplayRequest: Equatable, Sendable {
    /// Pixels.
    public var width: Int
    public var height: Int
    /// Windows' scaling, percent: 200 on a Retina screen.
    public var scalePercent: Int

    public init(width: Int, height: Int, scalePercent: Int) {
        self.width = width
        self.height = height
        self.scalePercent = scalePercent
    }

    /// For a view of `points` on a screen with `backingScale` pixels per
    /// point. With `retina`, Windows gets every pixel and scales to match
    /// (text the size it is on the Mac, and sharp); without, one Windows
    /// pixel per point at 100%, as on a non-Retina screen.
    public static func forView(points: CGSize, backingScale: CGFloat, retina: Bool) -> DisplayRequest {
        let scale = retina ? max(1, backingScale) : 1
        return DisplayRequest(
            width: Int((points.width * scale).rounded()),
            height: Int((points.height * scale).rounded()),
            scalePercent: Int((scale * 100).rounded())
        )
    }
}

/// Where the guest's screen goes in the view.
public enum ScreenLayout {
    /// How many pixels short of the view the screen may be and still be
    /// drawn pixel for pixel: the engine rounds Windows' width down to a
    /// multiple of 8 and its height to an even number.
    public static let slack: CGFloat = 8

    /// The rect (in points) for a screen of `pixels` in a view of `bounds`
    /// points on a screen with `backingScale` pixels per point, and whether
    /// it is drawn pixel for pixel (centred, as sharp as it gets) rather
    /// than scaled to fit (letterboxed). Pointer positions map through the
    /// same rect.
    public static func rect(pixels: CGSize, bounds: CGSize, backingScale: CGFloat) -> (rect: CGRect, exact: Bool) {
        guard pixels.width > 0, pixels.height > 0, bounds.width > 0, bounds.height > 0 else {
            return (.zero, false)
        }
        let scale = max(1, backingScale)
        let viewPixels = CGSize(width: bounds.width * scale, height: bounds.height * scale)
        let exact = pixels.width <= viewPixels.width + 0.5 && pixels.height <= viewPixels.height + 0.5
            && viewPixels.width - pixels.width < slack && viewPixels.height - pixels.height < slack
        let size: CGSize
        if exact {
            size = CGSize(width: pixels.width / scale, height: pixels.height / scale)
        } else {
            let fit = min(bounds.width / pixels.width, bounds.height / pixels.height)
            size = CGSize(width: pixels.width * fit, height: pixels.height * fit)
        }
        return (CGRect(x: (bounds.width - size.width) / 2, y: (bounds.height - size.height) / 2,
                       width: size.width, height: size.height), exact)
    }
}
