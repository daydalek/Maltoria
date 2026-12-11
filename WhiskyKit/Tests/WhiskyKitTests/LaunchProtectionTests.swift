//
//  LaunchProtectionTests.swift
//  WhiskyKitTests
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
@testable import WhiskyKit

@Suite("Launch Protections")
struct LaunchProtectionTests {
    // MARK: - PE Helpers

    private func makeSyntheticPE(pe32Plus: Bool, hasCLRHeader: Bool) -> Data {
        let peOffset = 0x80
        let optHeaderSize = pe32Plus ? 240 : 224
        var data = Data(count: peOffset + 24 + optHeaderSize)

        // DOS magic "MZ"
        data[0] = 0x4D
        data[1] = 0x5A
        // e_lfanew at 0x3C
        writeLE(UInt32(peOffset), into: &data, at: 0x3C)

        // PE signature "PE\0\0"
        data[peOffset] = 0x50
        data[peOffset + 1] = 0x45
        // SizeOfOptionalHeader at peOffset + 20
        writeLE(UInt16(optHeaderSize), into: &data, at: peOffset + 20)

        let optOffset = peOffset + 24
        writeLE(UInt16(pe32Plus ? 0x020B : 0x010B), into: &data, at: optOffset)

        let rvaCountOffset = optOffset + (pe32Plus ? 108 : 92)
        let dataDirBase = optOffset + (pe32Plus ? 112 : 96)
        writeLE(UInt32(16), into: &data, at: rvaCountOffset)

        if hasCLRHeader {
            let clrOffset = dataDirBase + 14 * 8
            writeLE(UInt32(0x2008), into: &data, at: clrOffset)
            writeLE(UInt32(0x48), into: &data, at: clrOffset + 4)
        }
        return data
    }

    private func writeLE(_ value: some FixedWidthInteger, into data: inout Data, at offset: Int) {
        var littleEndianValue = value.littleEndian
        withUnsafeBytes(of: &littleEndianValue) { bytes in
            data.replaceSubrange(offset ..< (offset + bytes.count), with: bytes)
        }
    }

    private func makeTempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appending(path: "whisky-launch-protection-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    // MARK: - DotNetRuntimeCheck

    @Test("Detects PE32 and PE32+ .NET assemblies and ignores native PE or non-PE files")
    func detectsDotNetAssemblies() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let dotNet32 = dir.appending(path: "launcher32.exe")
        let dotNet64 = dir.appending(path: "launcher64.exe")
        let native32 = dir.appending(path: "game32.exe")
        let notPE = dir.appending(path: "readme.txt")

        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: true).write(to: dotNet32)
        try makeSyntheticPE(pe32Plus: true, hasCLRHeader: true).write(to: dotNet64)
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false).write(to: native32)
        try Data("hello".utf8).write(to: notPE)

        #expect(DotNetRuntimeCheck.isDotNetAssembly(at: dotNet32))
        #expect(DotNetRuntimeCheck.isDotNetAssembly(at: dotNet64))
        #expect(!DotNetRuntimeCheck.isDotNetAssembly(at: native32))
        #expect(!DotNetRuntimeCheck.isDotNetAssembly(at: notPE))
    }

    @Test("Preflight blocks .NET exe when bottle has no Mono or .NET Framework, allows once installed")
    func preflightChecksBottleManagedRuntime() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let bottle = dir.appending(path: "bottle")
        let emptyDotNetStub = bottle.appending(path: "drive_c/windows/Microsoft.NET/Framework/v4.0.30319")
        try FileManager.default.createDirectory(at: emptyDotNetStub, withIntermediateDirectories: true)

        let dotNetExe = dir.appending(path: "launcher.exe")
        let nativeExe = dir.appending(path: "game.exe")
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: true).write(to: dotNetExe)
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false).write(to: nativeExe)

        // Empty stub directory does not count as an installed runtime.
        #expect(!DotNetRuntimeCheck.hasManagedRuntime(in: bottle))
        #expect(DotNetRuntimeCheck.preflightError(for: dotNetExe, in: bottle) != nil)
        #expect(DotNetRuntimeCheck.preflightError(for: nativeExe, in: bottle) == nil)

        // Adding Wine Mono bin directory satisfies the check.
        let monoBin = bottle.appending(path: "drive_c/windows/mono/mono-2.0/bin")
        try FileManager.default.createDirectory(at: monoBin, withIntermediateDirectories: true)
        #expect(DotNetRuntimeCheck.hasManagedRuntime(in: bottle))
        #expect(DotNetRuntimeCheck.preflightError(for: dotNetExe, in: bottle) == nil)

        // Removing Wine Mono and adding native clr.dll also satisfies the check.
        try FileManager.default.removeItem(at: bottle.appending(path: "drive_c/windows/mono"))
        #expect(!DotNetRuntimeCheck.hasManagedRuntime(in: bottle))
        try Data().write(to: emptyDotNetStub.appending(path: "clr.dll"))
        #expect(DotNetRuntimeCheck.hasManagedRuntime(in: bottle))
        #expect(DotNetRuntimeCheck.preflightError(for: dotNetExe, in: bottle) == nil)
    }

    // MARK: - StartupLogFailureDetector

    @Test("Detects Wine Mono missing, missing DLL import, and binary load failures")
    func detectsStartupLogFatalErrors() {
        let monoLog = """
        Arguments: start /unix /Users/test/game/launcher.exe
        00fc:err:mscoree:CLRRuntimeInfo_GetRuntimeHost Wine Mono is not installed
        """
        let monoError = StartupLogFailureDetector.detectFatalError(inLogText: monoLog)
        #expect(monoError?.contains("Wine Mono") == true)

        let importLog = """
        00fc:err:module:import_dll Library MSVCR120.dll (which is needed by L"Z:\\\\game\\\\foo.exe") not found
        """
        let importError = StartupLogFailureDetector.detectFatalError(inLogText: importLog)
        #expect(importError?.contains("MSVCR120.dll") == true)

        let loadLog = """
        wine: could not load Z:\\game\\foo.exe, status c0000135
        """
        let loadError = StartupLogFailureDetector.detectFatalError(inLogText: loadLog)
        #expect(loadError?.contains("c0000135") == true)

        let cleanLog = """
        [mvk-info] MoltenVK version 1.4.2
        """
        #expect(StartupLogFailureDetector.detectFatalError(inLogText: cleanLog) == nil)
    }

    @Test("Pattern catalog classifies Wine Mono missing log under dotnet-clr-missing")
    func patternCatalogMatchesWineMonoMissing() {
        let classifier = CrashClassifier()
        let log = "00fc:err:mscoree:CLRRuntimeInfo_GetRuntimeHost Wine Mono is not installed\n"
        let diagnosis = classifier.classify(log: log, exitCode: 1)
        #expect(diagnosis.matches.contains { $0.pattern.id == "dotnet-clr-missing" })
    }

    // MARK: - LocalProxyDLLDetector

    @Test("Detects valid PE proxy DLLs beside executable and ignores graphics DLLs, non-PE files, and windows dir")
    func detectsLocalProxyDLLs() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let gameDir = dir.appending(path: "MyGame")
        try FileManager.default.createDirectory(at: gameDir, withIntermediateDirectories: true)
        let exe = gameDir.appending(path: "game.exe")
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false).write(to: exe)

        // Valid proxy DLLs (mixed case)
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false)
            .write(to: gameDir.appending(path: "WINMM.dll"))
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false)
            .write(to: gameDir.appending(path: "version.dll"))
        // Graphics DLL must be ignored
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false)
            .write(to: gameDir.appending(path: "d3d11.dll"))
        // Non-PE file with proxy name must be ignored
        try Data("not a dll".utf8).write(to: gameDir.appending(path: "dsound.dll"))

        let detected = LocalProxyDLLDetector.detect(beside: exe)
        #expect(detected == [
            DLLOverrideEntry(dllName: "version", mode: .nativeThenBuiltin),
            DLLOverrideEntry(dllName: "winmm", mode: .nativeThenBuiltin)
        ])

        // Executables under drive_c/windows/ must never emit local proxy overrides
        let sysDir = dir.appending(path: "bottle/drive_c/windows/system32")
        try FileManager.default.createDirectory(at: sysDir, withIntermediateDirectories: true)
        let sysExe = sysDir.appending(path: "notepad.exe")
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false).write(to: sysExe)
        try makeSyntheticPE(pe32Plus: false, hasCLRHeader: false)
            .write(to: sysDir.appending(path: "winmm.dll"))
        #expect(LocalProxyDLLDetector.detect(beside: sysExe).isEmpty)
    }

    @Test("User program DLL override takes precedence over detected local proxy DLL")
    func userOverrideBeatsLocalProxy() {
        let resolver = DLLOverrideResolver(
            managed: [(entry: DLLOverrideEntry(dllName: "winmm", mode: .nativeThenBuiltin), source: .localProxy)],
            bottleCustom: [],
            programCustom: [DLLOverrideEntry(dllName: "winmm", mode: .builtin)]
        )
        let resolved = resolver.resolve()
        #expect(resolved.overrides == "winmm=b")
        #expect(resolved.warnings.count == 1)
        #expect(resolved.warnings[0].overriddenSource == .localProxy)
    }
}
