//
//  render-macos-icon.swift
//  Maltoria
//
//  This file is part of Whisky.
//
//  Whisky is free software: you can redistribute it and/or modify it under the terms
//  of the GNU General Public License as published by the Free Software Foundation,
//  either version 3 of the License, or (at your option) any later version.
//
//  Whisky is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY;
//  without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
//  See the GNU General Public License for more details.
//
//  You should have received a copy of the GNU General Public License along with Whisky.
//  If not, see https://www.gnu.org/licenses/.
//

import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

private let iconSpecs: [(name: String, size: Int)] = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1_024)
]

private enum IconRenderError: Error, CustomStringConvertible {
    case usage
    case loadFailed(String)
    case contextFailed
    case writeFailed(String)

    var description: String {
        switch self {
        case .usage:
            "Usage: swift render-macos-icon.swift <source-png> <output-iconset-dir>"
        case let .loadFailed(path):
            "Failed to load source PNG: \(path)"
        case .contextFailed:
            "Failed to create CoreGraphics bitmap context"
        case let .writeFailed(path):
            "Failed to write output PNG: \(path)"
        }
    }
}

private func loadCGImage(at url: URL) throws -> CGImage {
    guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
          let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
    else {
        throw IconRenderError.loadFailed(url.path)
    }
    return image
}

private func makeContext(width: Int, height: Int) throws -> CGContext {
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue
    guard let ctx = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: width * 4,
        space: colorSpace,
        bitmapInfo: bitmapInfo
    )
    else {
        throw IconRenderError.contextFailed
    }
    ctx.interpolationQuality = .high
    return ctx
}

/// Returns true if all four corners of the source image are opaque (full-bleed square).
private func hasOpaqueCorners(_ image: CGImage) throws -> Bool {
    let width = image.width
    let height = image.height
    guard width >= 16, height >= 16 else { return false }
    let ctx = try makeContext(width: width, height: height)
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    guard let data = ctx.data else { return false }
    let bytes = data.assumingMemoryBound(to: UInt8.self)
    let corners = [(0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1)]
    return corners.allSatisfy { col, row in
        bytes[(row * width + col) * 4 + 3] > 240
    }
}

/// Renders a 1024x1024 macOS Big Sur+ squircle icon with standard 824/1024 inner body
/// (Apple HIG 185.4px corner radius on 824px body) and a subtle downward drop shadow
/// so it looks native on macOS 13-15 as well as macOS 26+.
private func renderSquircleBase(from source: CGImage) throws -> CGImage {
    let canvasSize = 1_024
    let innerSize: CGFloat = 824
    let margin = (CGFloat(canvasSize) - innerSize) / 2
    let cornerRadius: CGFloat = 185.4
    let innerRect = CGRect(x: 0, y: 0, width: innerSize, height: innerSize)

    // 1. Clip the source image into the 824x824 rounded square.
    let innerCtx = try makeContext(width: Int(innerSize), height: Int(innerSize))
    let clipPath = CGPath(
        roundedRect: innerRect,
        cornerWidth: cornerRadius,
        cornerHeight: cornerRadius,
        transform: nil
    )
    innerCtx.addPath(clipPath)
    innerCtx.clip()
    innerCtx.draw(source, in: innerRect)

    guard let maskedInner = innerCtx.makeImage() else {
        throw IconRenderError.contextFailed
    }

    // 2. Composite onto the 1024x1024 canvas with a subtle native macOS drop shadow.
    let canvasCtx = try makeContext(width: canvasSize, height: canvasSize)
    let shadowColor = CGColor(red: 0, green: 0, blue: 0, alpha: 0.28)
    canvasCtx.setShadow(offset: CGSize(width: 0, height: -10), blur: 16, color: shadowColor)
    canvasCtx.draw(
        maskedInner,
        in: CGRect(x: margin, y: margin, width: innerSize, height: innerSize)
    )

    guard let baseImage = canvasCtx.makeImage() else {
        throw IconRenderError.contextFailed
    }
    return baseImage
}

private func writePNG(_ image: CGImage, to url: URL) throws {
    guard let dest = CGImageDestinationCreateWithURL(
        url as CFURL,
        UTType.png.identifier as CFString,
        1,
        nil
    )
    else {
        throw IconRenderError.writeFailed(url.path)
    }
    CGImageDestinationAddImage(dest, image, nil)
    if !CGImageDestinationFinalize(dest) {
        throw IconRenderError.writeFailed(url.path)
    }
}

private func main() throws {
    guard CommandLine.arguments.count == 3 else {
        throw IconRenderError.usage
    }
    let sourceURL = URL(fileURLWithPath: CommandLine.arguments[1])
    let outputDir = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
    try FileManager.default.createDirectory(at: outputDir, withIntermediateDirectories: true)

    let source = try loadCGImage(at: sourceURL)
    let baseImage = try hasOpaqueCorners(source) ? renderSquircleBase(from: source) : source

    var cache: [Int: CGImage] = [:]
    for spec in iconSpecs {
        let rendered: CGImage
        if let existing = cache[spec.size] {
            rendered = existing
        } else if baseImage.width == spec.size, baseImage.height == spec.size {
            rendered = baseImage
            cache[spec.size] = rendered
        } else {
            let ctx = try makeContext(width: spec.size, height: spec.size)
            ctx.draw(baseImage, in: CGRect(x: 0, y: 0, width: spec.size, height: spec.size))
            guard let scaled = ctx.makeImage() else {
                throw IconRenderError.contextFailed
            }
            rendered = scaled
            cache[spec.size] = rendered
        }
        try writePNG(rendered, to: outputDir.appendingPathComponent(spec.name))
    }
}

do {
    try main()
} catch {
    FileHandle.standardError.write(Data("render-macos-icon: \(error)\n".utf8))
    exit(1)
}
