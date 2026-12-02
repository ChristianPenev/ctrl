// Generates CTRL's macOS app icons from a single source PNG.
//
// Usage: swift script/ctrl/make-icons.swift <source.png> <output-dir>
//
// The source's opaque body (its rounded square) is scaled to 824px inside a
// 1024px canvas, matching Apple's icon grid, so it sits at the same visual
// size as other Dock icons. The dev variant tints the light glyph amber so
// CTRL Dev is distinguishable from CTRL in the Dock.

import AppKit
import CoreGraphics
import Foundation

let canvasSize = 1024
let bodySize = 824.0
let opaqueAlphaThreshold: UInt8 = 250

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(1)
}

func makeContext(width: Int, height: Int) -> CGContext {
    guard let context = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: width * 4,
        space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    ) else {
        fail("could not create a \(width)x\(height) bitmap context")
    }
    context.interpolationQuality = .high
    return context
}

/// Bounding box of pixels at or above `opaqueAlphaThreshold`, in top-left-origin pixel coordinates.
func opaqueBounds(of image: CGImage) -> (minX: Int, minY: Int, maxX: Int, maxY: Int) {
    let context = makeContext(width: image.width, height: image.height)
    context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    guard let data = context.data?.assumingMemoryBound(to: UInt8.self) else {
        fail("could not read source pixels")
    }
    var minX = Int.max, minY = Int.max, maxX = -1, maxY = -1
    for row in 0..<image.height {
        for column in 0..<image.width {
            let alpha = data[(row * image.width + column) * 4 + 3]
            if alpha >= opaqueAlphaThreshold {
                minX = min(minX, column); maxX = max(maxX, column)
                minY = min(minY, row); maxY = max(maxY, row)
            }
        }
    }
    if maxX < 0 { fail("source has no opaque pixels") }
    return (minX, minY, maxX, maxY)
}

func render(_ image: CGImage, size: Int, tintAmber: Bool) -> CGImage {
    let bounds = opaqueBounds(of: image)
    let bodyWidth = Double(bounds.maxX - bounds.minX + 1)
    let bodyHeight = Double(bounds.maxY - bounds.minY + 1)
    let pixelScale = Double(size) / Double(canvasSize)
    let scale = bodySize / max(bodyWidth, bodyHeight) * pixelScale
    let bodyCenterX = Double(bounds.minX) + bodyWidth / 2
    // CoreGraphics draws with a bottom-left origin, so measure the center from the bottom.
    let bodyCenterYFromBottom = Double(image.height) - (Double(bounds.minY) + bodyHeight / 2)
    let center = Double(size) / 2

    let context = makeContext(width: size, height: size)
    context.draw(image, in: CGRect(
        x: center - bodyCenterX * scale,
        y: center - bodyCenterYFromBottom * scale,
        width: Double(image.width) * scale,
        height: Double(image.height) * scale
    ))

    if tintAmber, let data = context.data?.assumingMemoryBound(to: UInt8.self) {
        for index in stride(from: 0, to: size * size * 4, by: 4) {
            let brightness = Double(max(data[index], data[index + 1], data[index + 2]))
            data[index] = UInt8(brightness)
            data[index + 1] = UInt8(brightness * 0.66)
            data[index + 2] = 0
        }
    }

    guard let output = context.makeImage() else { fail("could not render \(size)px icon") }
    return output
}

func writePNG(_ image: CGImage, to url: URL) {
    let representation = NSBitmapImageRep(cgImage: image)
    guard let data = representation.representation(using: .png, properties: [:]) else {
        fail("could not encode \(url.path)")
    }
    do {
        try data.write(to: url)
    } catch {
        fail("could not write \(url.path): \(error)")
    }
    print("wrote \(url.path) (\(image.width)x\(image.height))")
}

let arguments = CommandLine.arguments
if arguments.count != 3 { fail("usage: make-icons.swift <source.png> <output-dir>") }
let sourceURL = URL(fileURLWithPath: arguments[1])
let outputDirectory = URL(fileURLWithPath: arguments[2])

guard
    let source = CGImageSourceCreateWithURL(sourceURL as CFURL, nil),
    let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
else {
    fail("could not load \(sourceURL.path)")
}

let variants: [(suffix: String, tintAmber: Bool)] = [
    ("", false),
    ("-preview", false),
    ("-nightly", false),
    ("-dev", true),
]
for variant in variants {
    for (size, scaleSuffix) in [(1024, "@2x"), (512, "")] {
        let icon = render(image, size: size, tintAmber: variant.tintAmber)
        writePNG(icon, to: outputDirectory.appendingPathComponent("app-icon\(variant.suffix)\(scaleSuffix).png"))
    }
}
