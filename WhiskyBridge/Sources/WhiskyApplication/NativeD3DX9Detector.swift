//
//  NativeD3DX9Detector.swift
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

/// Detects 32-bit Windows executables importing a Microsoft-native `d3dx9_XX.dll`
/// on Apple Silicon macOS, where Rosetta 2 emulates legacy x87 floating-point
/// instructions in software and causes severe frame-time stalls during image
/// decoding and texture uploads.
enum NativeD3DX9Detector {
    private static let wineBuiltinSignature = Array("Wine builtin DLL".utf8)
    private static let maxSections = 96
    private static let maxImportDescriptors = 256

    static var isAppleSiliconHost: Bool {
        #if os(macOS) && arch(arm64)
        true
        #else
        false
        #endif
    }

    /// Returns sorted lowercase DLL stems (e.g. `["d3dx9_43"]`) that are imported
    /// by `executable` (32-bit PE32), backed by a native PE in the bottle's
    /// `syswow64`, and not already overridden to Wine builtin.
    static func detect(
        executable: URL,
        containerURL: URL,
        programRaw: [String: Any],
        containerMetadata: [String: Any],
        isAppleSilicon: Bool = isAppleSiliconHost
    ) -> [String] {
        guard isAppleSilicon else { return [] }
        let imported = importedD3DX9Stems(from: executable)
        guard !imported.isEmpty else { return [] }

        let syswow64 = containerURL
            .appendingPathComponent("drive_c")
            .appendingPathComponent("windows")
            .appendingPathComponent("syswow64")

        return imported.filter { stem in
            let dllURL = syswow64.appendingPathComponent("\(stem).dll")
            guard isNativePE(at: dllURL) else { return false }
            return !isOverriddenToBuiltin(
                stem: stem,
                programRaw: programRaw,
                containerMetadata: containerMetadata
            )
        }
    }

    /// Parses a 32-bit PE32 file's Import Directory and returns sorted unique
    /// `d3dx9_XX` stems (without `.dll`). Returns `[]` for 64-bit PE32+ or invalid files.
    static func importedD3DX9Stems(from url: URL) -> [String] {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return [] }
        defer { try? handle.close() }

        guard let dosHeader = readBytes(handle, offset: 0, count: 64),
              dosHeader.count == 64,
              dosHeader[0] == 0x4D, dosHeader[1] == 0x5A
        else { return [] }

        let peOffset = UInt64(readUInt32LE(dosHeader, at: 0x3C))
        guard let ntHeader = readBytes(handle, offset: peOffset, count: 24 + 112),
              ntHeader.count == 24 + 112,
              ntHeader[0] == 0x50, ntHeader[1] == 0x45, ntHeader[2] == 0x00, ntHeader[3] == 0x00
        else { return [] }

        // Only 32-bit PE32 (0x010B) runs through 32-bit Microsoft d3dx9_XX.dll (x87 FPU).
        let magic = readUInt16LE(ntHeader, at: 24)
        guard magic == 0x010B else { return [] }

        let numSections = Int(readUInt16LE(ntHeader, at: 6))
        let optSize = UInt64(readUInt16LE(ntHeader, at: 20))
        let numRvaAndSizes = readUInt32LE(ntHeader, at: 24 + 92)
        guard numSections > 0, numSections <= maxSections, numRvaAndSizes >= 2 else { return [] }

        let importRVA = readUInt32LE(ntHeader, at: 24 + 104)
        guard importRVA != 0 else { return [] }

        let sectionTableOffset = peOffset + 24 + optSize
        guard let sectionBytes = readBytes(handle, offset: sectionTableOffset, count: numSections * 40),
              sectionBytes.count == numSections * 40
        else { return [] }

        var sections: [PESection] = []
        sections.reserveCapacity(numSections)
        for index in 0 ..< numSections {
            let base = index * 40
            let virtualSize = readUInt32LE(sectionBytes, at: base + 8)
            let virtualAddress = readUInt32LE(sectionBytes, at: base + 12)
            let rawSize = readUInt32LE(sectionBytes, at: base + 16)
            let rawPtr = readUInt32LE(sectionBytes, at: base + 20)
            sections.append(PESection(virtualAddress: virtualAddress, size: max(virtualSize, rawSize), rawPtr: rawPtr))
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

        var stems = Set<String>()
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

            if let stem = matchD3DX9Stem(name) {
                stems.insert(stem)
            }
        }

        return stems.sorted()
    }

    private static func matchD3DX9Stem(_ lowercasedDLL: String) -> String? {
        guard lowercasedDLL.hasPrefix("d3dx9_"), lowercasedDLL.hasSuffix(".dll") else {
            return nil
        }
        let stem = String(lowercasedDLL.dropLast(4))
        let suffix = stem.dropFirst("d3dx9_".count)
        guard suffix.count == 2, suffix.allSatisfy(\.isASCII), suffix.allSatisfy(\.isNumber) else {
            return nil
        }
        return stem
    }

    /// True when `url` exists, begins with an MZ header, and does NOT carry Wine's
    /// `"Wine builtin DLL"` marker at offset 0x40.
    static func isNativePE(at url: URL) -> Bool {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? handle.close() }
        guard let header = readBytes(handle, offset: 0, count: 0x50),
              header.count >= 0x50,
              header[0] == 0x4D, header[1] == 0x5A
        else { return false }
        return Array(header[0x40 ..< 0x50]) != wineBuiltinSignature
    }

    private static func isOverriddenToBuiltin(
        stem: String,
        programRaw: [String: Any],
        containerMetadata: [String: Any]
    ) -> Bool {
        let builtinModes: Set<String> = ["b", "b,n", ""]

        if let env = programRaw["environment"] as? [String: String],
           let rawOverrides = env["WINEDLLOVERRIDES"],
           let mode = parseEnvOverrideMode(rawOverrides, stem: stem) {
            return builtinModes.contains(mode)
        }

        if let overrides = programRaw["overrides"] as? [String: Any],
           let entries = overrides["dllOverrides"] as? [[String: Any]],
           let mode = overrideMode(in: entries, stem: stem) {
            return builtinModes.contains(mode)
        }

        if let entries = containerMetadata["customDLLOverrides"] as? [[String: Any]],
           let mode = overrideMode(in: entries, stem: stem) {
            return builtinModes.contains(mode)
        }

        return false
    }

    private static func overrideMode(in entries: [[String: Any]], stem: String) -> String? {
        var matched: String?
        for entry in entries {
            guard let name = (entry["dllName"] as? String)?.lowercased(),
                  let mode = entry["mode"] as? String
            else { continue }
            let normalized = name.hasSuffix(".dll") ? String(name.dropLast(4)) : name
            if normalized == stem {
                matched = mode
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

private struct PESection {
    let virtualAddress: UInt32
    let size: UInt32
    let rawPtr: UInt32
}
