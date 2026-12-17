//
//  DirectDrawGDIDetector.swift
//  WhiskyBridge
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

import Foundation

/// Detects 32-bit Windows executables that present 2D graphics via DirectDraw
/// (`ddraw.dll`, either statically imported or dynamically loaded as in KiriKiri2)
/// without using Direct3D/OpenGL/Vulkan.
///
/// On macOS, WineD3D's default OpenGL renderer blits DirectDraw primary surfaces
/// to `GL_FRONT` on a double-buffered Metal-backed OpenGL context without swapping,
/// leaving the window black until fullscreen transitions tear down the surface.
/// Setting `WINE_D3D_CONFIG=renderer=gdi` routes DirectDraw through GDI instead.
enum DirectDrawGDIDetector {
    private static let maxSections = 96
    private static let maxImportDescriptors = 256
    private static let maxScanBytes = 32 * 1_024 * 1_024
    private static let scanChunkBytes = 256 * 1_024

    private static let threeDImports: Set<String> = [
        "d3d8.dll",
        "d3d9.dll",
        "d3d10.dll",
        "d3d10_1.dll",
        "d3d11.dll",
        "d3d12.dll",
        "d3dim.dll",
        "d3dim700.dll",
        "dxgi.dll",
        "opengl32.dll",
        "vulkan-1.dll"
    ]

    private static let ddrawDllNeedle = Array("ddraw.dll".utf8)
    private static let ddrawCreateNeedle = Array("directdrawcreate".utf8)
    private static let threeDNeedles: [[UInt8]] = [
        Array("direct3dcreate".utf8),
        Array("d3dim.dll".utf8),
        Array("d3dim700.dll".utf8),
        Array("d3d8.dll".utf8),
        Array("d3d9.dll".utf8),
        Array("d3d10.dll".utf8),
        Array("d3d11.dll".utf8),
        Array("d3d12.dll".utf8),
        Array("dxgi.dll".utf8),
        Array("opengl32.dll".utf8)
    ]

    static var isMacOSHost: Bool {
        #if os(macOS)
        true
        #else
        false
        #endif
    }

    /// Returns `true` when `executable` is a 32-bit DirectDraw-only binary on
    /// macOS whose effective Wine configuration does not already select a
    /// `WINE_D3D_CONFIG` renderer or override `ddraw`.
    static func detect(
        executable: URL,
        programRaw: [String: Any],
        containerMetadata: [String: Any],
        isMacOS: Bool = isMacOSHost
    ) -> Bool {
        guard isMacOS else { return false }
        guard !hasExplicitWineD3DRenderer(programRaw: programRaw, containerMetadata: containerMetadata) else {
            return false
        }
        guard !isDDrawOverridden(
            executable: executable,
            programRaw: programRaw,
            containerMetadata: containerMetadata
        )
        else {
            return false
        }
        return isDirectDrawOnlyPE32(at: executable)
    }

    /// Returns `true` when `url` is a 32-bit PE32 that uses DirectDraw without
    /// Direct3D, OpenGL, or Vulkan APIs.
    static func isDirectDrawOnlyPE32(at url: URL) -> Bool {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? handle.close() }

        guard let imports = importedDLLsForPE32(handle: handle) else { return false }

        if imports.contains(where: isThreeDImport(_:)) {
            return false
        }

        let staticallyImportsDDraw = imports.contains("ddraw.dll")
        let markers = scanBinaryMarkers(handle: handle)
        if markers.hasThreeDMarker {
            return false
        }
        return staticallyImportsDDraw || (markers.hasDDrawDLL && markers.hasDirectDrawCreate)
    }

    private static func isThreeDImport(_ lowercasedDLL: String) -> Bool {
        threeDImports.contains(lowercasedDLL) || lowercasedDLL.hasPrefix("d3dx9_")
    }

    private static func hasExplicitWineD3DRenderer(
        programRaw: [String: Any],
        containerMetadata: [String: Any]
    ) -> Bool {
        if let env = programRaw["environment"] as? [String: String],
           let config = env["WINE_D3D_CONFIG"],
           wineD3DConfigSpecifiesRenderer(config) {
            return true
        }
        if let env = containerMetadata["environment"] as? [String: String],
           let config = env["WINE_D3D_CONFIG"],
           wineD3DConfigSpecifiesRenderer(config) {
            return true
        }
        return false
    }

    private static func wineD3DConfigSpecifiesRenderer(_ value: String) -> Bool {
        for entry in value.split(separator: ",") {
            let parts = entry.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            if parts.count == 2,
               parts[0].trimmingCharacters(in: .whitespaces).lowercased() == "renderer",
               !parts[1].trimmingCharacters(in: .whitespaces).isEmpty {
                return true
            }
        }
        return false
    }

    private static func isDDrawOverridden(
        executable: URL,
        programRaw: [String: Any],
        containerMetadata: [String: Any]
    ) -> Bool {
        // Local proxy/wrapper DLL (e.g. cnc-ddraw, DDrawCompat, dgVoodoo2) beside the executable.
        if hasLocalDDrawDLL(beside: executable) {
            return true
        }

        let nonBuiltinModes: Set<String> = ["", "d", "n", "n,b"]
        if let env = programRaw["environment"] as? [String: String],
           let rawOverrides = env["WINEDLLOVERRIDES"],
           let mode = parseEnvOverrideMode(rawOverrides, stem: "ddraw") {
            return nonBuiltinModes.contains(mode)
        }
        if let overrides = programRaw["overrides"] as? [String: Any],
           let entries = overrides["dllOverrides"] as? [[String: Any]],
           let mode = overrideMode(in: entries, stem: "ddraw") {
            return nonBuiltinModes.contains(mode)
        }
        if let env = containerMetadata["environment"] as? [String: String],
           let rawOverrides = env["WINEDLLOVERRIDES"],
           let mode = parseEnvOverrideMode(rawOverrides, stem: "ddraw") {
            return nonBuiltinModes.contains(mode)
        }
        if let entries = containerMetadata["customDLLOverrides"] as? [[String: Any]],
           let mode = overrideMode(in: entries, stem: "ddraw") {
            return nonBuiltinModes.contains(mode)
        }
        return false
    }

    private static func hasLocalDDrawDLL(beside executable: URL) -> Bool {
        let dir = executable.deletingLastPathComponent()
        guard let names = try? FileManager.default.contentsOfDirectory(atPath: dir.path) else {
            return false
        }
        return names.contains { $0.caseInsensitiveCompare("ddraw.dll") == .orderedSame }
    }

    private static func overrideMode(in entries: [[String: Any]], stem: String) -> String? {
        var matched: String?
        for entry in entries {
            guard let name = (entry["dllName"] as? String)?.lowercased(),
                  let mode = entry["mode"] as? String
            else { continue }
            let normalized = name.hasSuffix(".dll") ? String(name.dropLast(4)) : name
            if normalized == stem {
                matched = mode.lowercased()
            }
        }
        return matched
    }

    private static func parseEnvOverrideMode(_ value: String, stem: String) -> String? {
        var matched: String?
        for group in value.split(separator: ";") {
            let parts = group.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            guard parts.count == 2 else { continue }
            let mode = parts[1].trimmingCharacters(in: .whitespaces).lowercased()
            for rawName in parts[0].split(separator: ",") {
                let name = rawName.trimmingCharacters(in: .whitespaces).lowercased()
                let normalized = name.hasSuffix(".dll") ? String(name.dropLast(4)) : name
                if normalized == stem {
                    matched = mode
                }
            }
        }
        return matched
    }

    /// Parses a 32-bit PE32 Import Directory and returns lowercased imported DLL names.
    /// Returns `nil` if the file is not a valid 32-bit PE32 executable.
    private static func importedDLLsForPE32(handle: FileHandle) -> Set<String>? {
        guard let dosHeader = readBytes(handle, offset: 0, count: 64),
              dosHeader.count == 64,
              dosHeader[0] == 0x4D, dosHeader[1] == 0x5A
        else { return nil }

        let peOffset = UInt64(readUInt32LE(dosHeader, at: 0x3C))
        guard let ntHeader = readBytes(handle, offset: peOffset, count: 24 + 112),
              ntHeader.count == 24 + 112,
              ntHeader[0] == 0x50, ntHeader[1] == 0x45, ntHeader[2] == 0x00, ntHeader[3] == 0x00
        else { return nil }

        // Only 32-bit PE32 (0x010B).
        let magic = readUInt16LE(ntHeader, at: 24)
        guard magic == 0x010B else { return nil }

        let numSections = Int(readUInt16LE(ntHeader, at: 6))
        let optSize = UInt64(readUInt16LE(ntHeader, at: 20))
        let numRvaAndSizes = readUInt32LE(ntHeader, at: 24 + 92)
        guard numSections > 0, numSections <= maxSections else { return nil }

        guard numRvaAndSizes >= 2 else { return [] }
        let importRVA = readUInt32LE(ntHeader, at: 24 + 104)
        guard importRVA != 0 else { return [] }

        let sectionTableOffset = peOffset + 24 + optSize
        guard let sectionBytes = readBytes(handle, offset: sectionTableOffset, count: numSections * 40),
              sectionBytes.count == numSections * 40
        else { return [] }

        var sections: [DirectDrawPESection] = []
        sections.reserveCapacity(numSections)
        for index in 0 ..< numSections {
            let base = index * 40
            let virtualSize = readUInt32LE(sectionBytes, at: base + 8)
            let virtualAddress = readUInt32LE(sectionBytes, at: base + 12)
            let rawSize = readUInt32LE(sectionBytes, at: base + 16)
            let rawPtr = readUInt32LE(sectionBytes, at: base + 20)
            sections.append(DirectDrawPESection(
                virtualAddress: virtualAddress,
                size: max(virtualSize, rawSize),
                rawPtr: rawPtr
            ))
        }

        func rvaToOffset(_ rva: UInt32) -> UInt64? {
            for section in sections {
                let end = UInt64(section.virtualAddress) + UInt64(section.size)
                if UInt64(rva) >= UInt64(section.virtualAddress), UInt64(rva) < end {
                    return UInt64(section.rawPtr) + UInt64(rva - section.virtualAddress)
                }
            }
            return nil
        }

        guard let importOffset = rvaToOffset(importRVA) else { return [] }

        var dlls = Set<String>()
        for index in 0 ..< maxImportDescriptors {
            guard let desc = readBytes(handle, offset: importOffset + UInt64(index * 20), count: 20),
                  desc.count == 20
            else { break }

            let nameRVA = readUInt32LE(desc, at: 12)
            if nameRVA == 0 { break }
            guard let nameOffset = rvaToOffset(nameRVA),
                  let nameBytes = readBytes(handle, offset: nameOffset, count: 64)
            else { continue }

            let end = nameBytes.firstIndex(of: 0) ?? nameBytes.count
            guard end > 0,
                  let name = String(bytes: nameBytes[..<end], encoding: .ascii)?.lowercased()
            else { continue }
            dlls.insert(name)
        }

        return dlls
    }

    private struct BinaryMarkers {
        var hasDDrawDLL = false
        var hasDirectDrawCreate = false
        var hasThreeDMarker = false
    }

    /// Scans up to `maxScanBytes` of the executable in overlapping chunks for
    /// ASCII case-insensitive DirectDraw and 3D API markers.
    private static func scanBinaryMarkers(handle: FileHandle) -> BinaryMarkers {
        var markers = BinaryMarkers()
        guard (try? handle.seek(toOffset: 0)) != nil else { return markers }

        let overlap = 24
        var tail: [UInt8] = []
        var totalRead = 0

        while totalRead < maxScanBytes {
            let toRead = min(scanChunkBytes, maxScanBytes - totalRead)
            guard let chunk = try? handle.read(upToCount: toRead), !chunk.isEmpty else {
                break
            }
            totalRead += chunk.count

            var buffer = [UInt8]()
            buffer.reserveCapacity(tail.count + chunk.count)
            buffer.append(contentsOf: tail)
            for byte in chunk {
                // Lowercase ASCII A-Z in place for fast case-insensitive matching.
                buffer.append((byte >= 0x41 && byte <= 0x5A) ? (byte + 32) : byte)
            }

            if !markers.hasDDrawDLL, containsBytes(buffer, needle: ddrawDllNeedle) {
                markers.hasDDrawDLL = true
            }
            if !markers.hasDirectDrawCreate, containsBytes(buffer, needle: ddrawCreateNeedle) {
                markers.hasDirectDrawCreate = true
            }
            for needle in threeDNeedles where containsBytes(buffer, needle: needle) {
                markers.hasThreeDMarker = true
                return markers
            }

            if buffer.count > overlap {
                tail = Array(buffer.suffix(overlap))
            } else {
                tail = buffer
            }
        }

        return markers
    }

    private static func containsBytes(_ haystack: [UInt8], needle: [UInt8]) -> Bool {
        let needleCount = needle.count
        guard needleCount > 0, haystack.count >= needleCount else { return false }
        let first = needle[0]
        let limit = haystack.count - needleCount
        var index = 0
        while index <= limit {
            if haystack[index] == first {
                var match = true
                for offset in 1 ..< needleCount where haystack[index + offset] != needle[offset] {
                    match = false
                    break
                }
                if match { return true }
            }
            index += 1
        }
        return false
    }

    private static func readBytes(_ handle: FileHandle, offset: UInt64, count: Int) -> [UInt8]? {
        do {
            try handle.seek(toOffset: offset)
            guard let data = try handle.read(upToCount: count) else { return nil }
            return [UInt8](data)
        } catch {
            return nil
        }
    }

    private static func readUInt16LE(_ bytes: [UInt8], at index: Int) -> UInt16 {
        UInt16(bytes[index]) | (UInt16(bytes[index + 1]) << 8)
    }

    private static func readUInt32LE(_ bytes: [UInt8], at index: Int) -> UInt32 {
        UInt32(bytes[index])
            | (UInt32(bytes[index + 1]) << 8)
            | (UInt32(bytes[index + 2]) << 16)
            | (UInt32(bytes[index + 3]) << 24)
    }
}

private struct DirectDrawPESection {
    let virtualAddress: UInt32
    let size: UInt32
    let rawPtr: UInt32
}
