//
//  NativeD3DX9DetectorTests.swift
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

@Suite("NativeD3DX9Detector")
struct NativeD3DX9DetectorTests {
    @Test("Detects 32-bit PE32 importing native d3dx9_43.dll on Apple Silicon")
    func detectsNativeD3DX9OnAppleSilicon() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("game.exe")
        try makeMinimalPE(is64Bit: false, imports: ["d3d9.dll", "D3DX9_43.DLL", "kernel32.dll"])
            .write(to: exe)
        try writeSyswow64DLL(in: dir, name: "d3dx9_43.dll", builtin: false)

        let detected = NativeD3DX9Detector.detect(
            executable: exe,
            containerURL: dir,
            programRaw: [:],
            containerMetadata: [:],
            isAppleSilicon: true
        )
        #expect(detected == ["d3dx9_43"])
    }

    @Test("Ignores Wine builtin d3dx9_43.dll in syswow64")
    func ignoresWineBuiltinDLL() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("game.exe")
        try makeMinimalPE(is64Bit: false, imports: ["d3dx9_43.dll"]).write(to: exe)
        try writeSyswow64DLL(in: dir, name: "d3dx9_43.dll", builtin: true)

        let detected = NativeD3DX9Detector.detect(
            executable: exe,
            containerURL: dir,
            programRaw: [:],
            containerMetadata: [:],
            isAppleSilicon: true
        )
        #expect(detected.isEmpty)
    }

    @Test("Ignores when already overridden to builtin at program or bottle level")
    func ignoresBuiltinOverride() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe = dir.appendingPathComponent("game.exe")
        try makeMinimalPE(is64Bit: false, imports: ["d3dx9_43.dll"]).write(to: exe)
        try writeSyswow64DLL(in: dir, name: "d3dx9_43.dll", builtin: false)

        let programRaw: [String: Any] = [
            "overrides": [
                "dllOverrides": [["dllName": "d3dx9_43", "mode": "b"]]
            ]
        ]
        #expect(NativeD3DX9Detector.detect(
            executable: exe,
            containerURL: dir,
            programRaw: programRaw,
            containerMetadata: [:],
            isAppleSilicon: true
        ).isEmpty)

        let bottleMetadata: [String: Any] = [
            "customDLLOverrides": [["dllName": "d3dx9_43", "mode": "b,n"]]
        ]
        #expect(NativeD3DX9Detector.detect(
            executable: exe,
            containerURL: dir,
            programRaw: [:],
            containerMetadata: bottleMetadata,
            isAppleSilicon: true
        ).isEmpty)
    }

    @Test("Ignores 64-bit PE32+ and non-Apple-Silicon hosts")
    func ignores64BitAndNonAppleSilicon() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let exe32 = dir.appendingPathComponent("game32.exe")
        let exe64 = dir.appendingPathComponent("game64.exe")
        try makeMinimalPE(is64Bit: false, imports: ["d3dx9_43.dll"]).write(to: exe32)
        try makeMinimalPE(is64Bit: true, imports: ["d3dx9_43.dll"]).write(to: exe64)
        try writeSyswow64DLL(in: dir, name: "d3dx9_43.dll", builtin: false)

        #expect(NativeD3DX9Detector.detect(
            executable: exe32,
            containerURL: dir,
            programRaw: [:],
            containerMetadata: [:],
            isAppleSilicon: false
        ).isEmpty)
        #expect(NativeD3DX9Detector.detect(
            executable: exe64,
            containerURL: dir,
            programRaw: [:],
            containerMetadata: [:],
            isAppleSilicon: true
        ).isEmpty)
    }

    @Test("ProgramSettingsCodec patches nativeD3dx9Dismissed")
    func codecPatchesDismissedFlag() throws {
        var raw: [String: Any] = [:]
        try ProgramSettingsCodec.patch(["nativeD3dx9Dismissed": .bool(true)], into: &raw)
        #expect(raw["nativeD3dx9Dismissed"] as? Bool == true)
        try ProgramSettingsCodec.patch(["nativeD3dx9Dismissed": .null], into: &raw)
        #expect(raw["nativeD3dx9Dismissed"] == nil)
    }

    private func makeTempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("NativeD3DX9DetectorTests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func writeSyswow64DLL(in container: URL, name: String, builtin: Bool) throws {
        let syswow64 = container
            .appendingPathComponent("drive_c")
            .appendingPathComponent("windows")
            .appendingPathComponent("syswow64")
        try FileManager.default.createDirectory(at: syswow64, withIntermediateDirectories: true)
        var bytes = [UInt8](repeating: 0, count: 0x80)
        bytes[0] = 0x4D
        bytes[1] = 0x5A
        if builtin {
            let sig = Array("Wine builtin DLL".utf8)
            bytes.replaceSubrange(0x40 ..< (0x40 + sig.count), with: sig)
        }
        try Data(bytes).write(to: syswow64.appendingPathComponent(name))
    }

    private func makeMinimalPE(is64Bit: Bool, imports: [String]) -> Data {
        let peOffset = 0x80
        let optSize = is64Bit ? 0xF0 : 0xE0
        let sectionTableOffset = peOffset + 24 + optSize
        let rawDataOffset = 0x200
        let sectionVA: UInt32 = 0x1000

        var rdata = Data()
        let descTableSize = (imports.count + 1) * 20
        var nameOffsets: [UInt32] = []
        var namesBlob = Data()
        for name in imports {
            nameOffsets.append(sectionVA + UInt32(descTableSize + namesBlob.count))
            namesBlob.append(contentsOf: name.utf8)
            namesBlob.append(0)
        }
        for nameRVA in nameOffsets {
            var desc = [UInt8](repeating: 0, count: 20)
            writeUInt32LE(&desc, at: 12, value: nameRVA)
            rdata.append(contentsOf: desc)
        }
        rdata.append(contentsOf: [UInt8](repeating: 0, count: 20)) // null terminator descriptor
        rdata.append(namesBlob)

        var file = [UInt8](repeating: 0, count: rawDataOffset + rdata.count)
        file[0] = 0x4D
        file[1] = 0x5A
        writeUInt32LE(&file, at: 0x3C, value: UInt32(peOffset))
        // PE\0\0
        file[peOffset] = 0x50
        file[peOffset + 1] = 0x45
        // NumberOfSections = 1
        writeUInt16LE(&file, at: peOffset + 6, value: 1)
        // SizeOfOptionalHeader
        writeUInt16LE(&file, at: peOffset + 20, value: UInt16(optSize))
        // Optional header magic
        writeUInt16LE(&file, at: peOffset + 24, value: is64Bit ? 0x020B : 0x010B)
        // NumberOfRvaAndSizes = 16
        writeUInt32LE(&file, at: peOffset + 24 + (is64Bit ? 108 : 92), value: 16)
        // Import directory RVA & size
        writeUInt32LE(&file, at: peOffset + 24 + (is64Bit ? 120 : 104), value: sectionVA)
        writeUInt32LE(&file, at: peOffset + 24 + (is64Bit ? 124 : 108), value: UInt32(descTableSize))

        // Section header (.rdata)
        let nameBytes = Array(".rdata".utf8)
        file.replaceSubrange(sectionTableOffset ..< (sectionTableOffset + nameBytes.count), with: nameBytes)
        writeUInt32LE(&file, at: sectionTableOffset + 8, value: UInt32(rdata.count))
        writeUInt32LE(&file, at: sectionTableOffset + 12, value: sectionVA)
        writeUInt32LE(&file, at: sectionTableOffset + 16, value: UInt32(rdata.count))
        writeUInt32LE(&file, at: sectionTableOffset + 20, value: UInt32(rawDataOffset))

        file.replaceSubrange(rawDataOffset ..< (rawDataOffset + rdata.count), with: rdata)
        return Data(file)
    }

    private func writeUInt16LE(_ buf: inout [UInt8], at idx: Int, value: UInt16) {
        buf[idx] = UInt8(value & 0xFF)
        buf[idx + 1] = UInt8((value >> 8) & 0xFF)
    }

    private func writeUInt32LE(_ buf: inout [UInt8], at idx: Int, value: UInt32) {
        buf[idx] = UInt8(value & 0xFF)
        buf[idx + 1] = UInt8((value >> 8) & 0xFF)
        buf[idx + 2] = UInt8((value >> 16) & 0xFF)
        buf[idx + 3] = UInt8((value >> 24) & 0xFF)
    }
}
