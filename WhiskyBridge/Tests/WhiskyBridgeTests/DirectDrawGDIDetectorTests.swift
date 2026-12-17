//
//  DirectDrawGDIDetectorTests.swift
//  WhiskyBridgeTests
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
import Testing
@testable import WhiskyApplication
import WhiskyBridgeProtocol

@Suite("DirectDrawGDIDetector")
struct DirectDrawGDIDetectorTests {
    @Test("Detects 32-bit PE32 statically importing ddraw.dll on macOS")
    func detectsStaticDDrawImport() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("game.exe")
        try makeMinimalPE(is64Bit: false, imports: ["DDRAW.DLL", "gdi32.dll"]).write(to: exe)

        #expect(DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("Detects 32-bit PE32 dynamically loading ddraw.dll (KiriKiri2 pattern)")
    func detectsDynamicDDrawLoading() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("Fate.exe")
        try makeMinimalPE(
            is64Bit: false,
            imports: ["gdi32.dll", "kernel32.dll"],
            extraPayload: "tTVPDirectDrawDoubleBuffer\0ddraw.dll\0DirectDrawCreate\0"
        ).write(to: exe)

        #expect(DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("Ignores executables that also use Direct3D or OpenGL")
    func ignoresThreeDExecutables() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let d3d9Exe = dir.appendingPathComponent("d3d9.exe")
        try makeMinimalPE(is64Bit: false, imports: ["ddraw.dll", "d3d9.dll"]).write(to: d3d9Exe)
        #expect(!DirectDrawGDIDetector.detect(
            executable: d3d9Exe,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))

        let d3dimExe = dir.appendingPathComponent("d3d7.exe")
        try makeMinimalPE(
            is64Bit: false,
            imports: ["ddraw.dll"],
            extraPayload: "Direct3DCreate\0d3dim700.dll\0"
        ).write(to: d3dimExe)
        #expect(!DirectDrawGDIDetector.detect(
            executable: d3dimExe,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("Ignores 64-bit PE32+ and non-macOS hosts")
    func ignores64BitAndNonMacOS() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe32 = dir.appendingPathComponent("game32.exe")
        let exe64 = dir.appendingPathComponent("game64.exe")
        try makeMinimalPE(is64Bit: false, imports: ["ddraw.dll"]).write(to: exe32)
        try makeMinimalPE(is64Bit: true, imports: ["ddraw.dll"]).write(to: exe64)

        #expect(!DirectDrawGDIDetector.detect(
            executable: exe32,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: false
        ))
        #expect(!DirectDrawGDIDetector.detect(
            executable: exe64,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("Respects explicit WINE_D3D_CONFIG renderer at program or bottle level")
    func respectsExplicitRenderer() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("game.exe")
        try makeMinimalPE(is64Bit: false, imports: ["ddraw.dll"]).write(to: exe)

        #expect(!DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: ["environment": ["WINE_D3D_CONFIG": "csmt=0x1,renderer=gdi"]],
            containerMetadata: [:],
            isMacOS: true
        ))
        #expect(!DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: [:],
            containerMetadata: ["environment": ["WINE_D3D_CONFIG": "renderer=vulkan"]],
            isMacOS: true
        ))
        // Non-renderer WineD3D options still allow the suggestion.
        #expect(DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: ["environment": ["WINE_D3D_CONFIG": "csmt=0x1"]],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("Ignores when local ddraw.dll proxy or ddraw override is present")
    func ignoresLocalProxyOrOverride() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("game.exe")
        try makeMinimalPE(is64Bit: false, imports: ["ddraw.dll"]).write(to: exe)

        #expect(!DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: ["environment": ["WINEDLLOVERRIDES": "ddraw=n,b"]],
            containerMetadata: [:],
            isMacOS: true
        ))
        #expect(!DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: [:],
            containerMetadata: ["environment": ["WINEDLLOVERRIDES": "ddraw=n,b"]],
            isMacOS: true
        ))

        let localDDraw = dir.appendingPathComponent("ddraw.dll")
        try Data("stub".utf8).write(to: localDDraw)
        #expect(!DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("Does not reject DirectDraw binaries for generic Direct3D text strings")
    func ignoresGenericDirect3DTextStrings() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("Fate.exe")
        try makeMinimalPE(
            is64Bit: false,
            imports: ["gdi32.dll", "kernel32.dll"],
            extraPayload: "tTVPDirectDrawDoubleBuffer\0ddraw.dll\0DirectDrawCreate\0Direct3D not supported\0"
        ).write(to: exe)

        #expect(DirectDrawGDIDetector.detect(
            executable: exe,
            programRaw: [:],
            containerMetadata: [:],
            isMacOS: true
        ))
    }

    @Test("ProgramSettingsCodec patches directDrawGdiDismissed")
    func codecPatchesDismissedFlag() throws {
        var raw: [String: Any] = [:]
        try ProgramSettingsCodec.patch(["directDrawGdiDismissed": .bool(true)], into: &raw)
        #expect(raw["directDrawGdiDismissed"] as? Bool == true)
        try ProgramSettingsCodec.patch(["directDrawGdiDismissed": .null], into: &raw)
        #expect(raw["directDrawGdiDismissed"] == nil)
    }

    private func makeTempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("DirectDrawGDIDetectorTests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func makeMinimalPE(
        is64Bit: Bool,
        imports: [String],
        extraPayload: String = ""
    ) -> Data {
        let peOffset = 0x80
        let optSize = is64Bit ? 240 : 224
        let sectionTableOffset = peOffset + 24 + optSize
        let sectionRawOffset = 0x400
        let sectionRVA: UInt32 = 0x1000
        let importTableRVA = sectionRVA

        var sectionData = Data()
        let descriptorsSize = (imports.count + 1) * 20
        var nameOffsets: [UInt32] = []
        var nameBlob = Data()
        for name in imports {
            nameOffsets.append(importTableRVA + UInt32(descriptorsSize + nameBlob.count))
            nameBlob.append(contentsOf: name.utf8)
            nameBlob.append(0)
        }
        for nameRVA in nameOffsets {
            var desc = [UInt8](repeating: 0, count: 20)
            writeUInt32LE(&desc, at: 12, nameRVA)
            sectionData.append(contentsOf: desc)
        }
        sectionData.append(contentsOf: [UInt8](repeating: 0, count: 20))
        sectionData.append(nameBlob)
        if !extraPayload.isEmpty {
            sectionData.append(contentsOf: extraPayload.utf8)
        }

        var file = [UInt8](repeating: 0, count: sectionRawOffset + sectionData.count)
        file[0] = 0x4D
        file[1] = 0x5A
        writeUInt32LE(&file, at: 0x3C, UInt32(peOffset))
        file[peOffset] = 0x50
        file[peOffset + 1] = 0x45
        writeUInt16LE(&file, at: peOffset + 6, 1)
        writeUInt16LE(&file, at: peOffset + 20, UInt16(optSize))
        writeUInt16LE(&file, at: peOffset + 24, is64Bit ? 0x020B : 0x010B)
        let dataDirBase = peOffset + 24 + (is64Bit ? 108 : 92)
        writeUInt32LE(&file, at: dataDirBase, 16)
        writeUInt32LE(&file, at: dataDirBase + 12, importTableRVA)
        writeUInt32LE(&file, at: dataDirBase + 16, UInt32(descriptorsSize))

        writeUInt32LE(&file, at: sectionTableOffset + 8, UInt32(sectionData.count))
        writeUInt32LE(&file, at: sectionTableOffset + 12, sectionRVA)
        writeUInt32LE(&file, at: sectionTableOffset + 16, UInt32(sectionData.count))
        writeUInt32LE(&file, at: sectionTableOffset + 20, UInt32(sectionRawOffset))

        file.replaceSubrange(sectionRawOffset ..< (sectionRawOffset + sectionData.count), with: sectionData)
        return Data(file)
    }

    private func writeUInt16LE(_ bytes: inout [UInt8], at index: Int, _ value: UInt16) {
        bytes[index] = UInt8(value & 0xFF)
        bytes[index + 1] = UInt8((value >> 8) & 0xFF)
    }

    private func writeUInt32LE(_ bytes: inout [UInt8], at index: Int, _ value: UInt32) {
        bytes[index] = UInt8(value & 0xFF)
        bytes[index + 1] = UInt8((value >> 8) & 0xFF)
        bytes[index + 2] = UInt8((value >> 16) & 0xFF)
        bytes[index + 3] = UInt8((value >> 24) & 0xFF)
    }
}
