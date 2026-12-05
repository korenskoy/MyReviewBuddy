// Rebuild the macOS icon from Resources/AppIcon.png. Run: swift Scripts/make-icon.swift
import Foundation
import ImageIO

struct IconError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

func buildIcon() throws {
    let resources = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .deletingLastPathComponent().appendingPathComponent("Resources")
    let artwork = resources.appendingPathComponent("AppIcon.png")
    guard let source = CGImageSourceCreateWithURL(artwork as CFURL, nil),
          let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
          let width = properties[kCGImagePropertyPixelWidth] as? Int,
          let height = properties[kCGImagePropertyPixelHeight] as? Int,
          width == height, width >= 1024 else {
        throw IconError(message: "AppIcon.png must be a square PNG of at least 1024 pixels.")
    }

    let manager = FileManager.default
    let scratch = manager.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let iconset = scratch.appendingPathComponent("AppIcon.iconset")
    try manager.createDirectory(at: iconset, withIntermediateDirectories: true)
    defer { try? manager.removeItem(at: scratch) }

    for points in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let suffix = scale == 1 ? "" : "@2x"
            let url = iconset.appendingPathComponent("icon_\(points)x\(points)\(suffix).png")
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceThumbnailMaxPixelSize: points * scale,
            ]
            guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
                  let destination = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
                throw IconError(message: "Could not render \(url.lastPathComponent).")
            }
            CGImageDestinationAddImage(destination, image, nil)
            guard CGImageDestinationFinalize(destination) else {
                throw IconError(message: "Could not write \(url.lastPathComponent).")
            }
        }
    }

    let compiled = scratch.appendingPathComponent("AppIcon.icns")
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
    process.arguments = ["-c", "icns", iconset.path, "-o", compiled.path]
    try process.run()
    process.waitUntilExit()
    guard process.terminationStatus == 0 else {
        throw IconError(message: "iconutil exited with status \(process.terminationStatus).")
    }
    try Data(contentsOf: compiled).write(to: resources.appendingPathComponent("AppIcon.icns"), options: .atomic)
}

do {
    try buildIcon()
} catch {
    FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
    exit(1)
}
