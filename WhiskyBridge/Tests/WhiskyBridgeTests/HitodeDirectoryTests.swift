//
//  HitodeDirectoryTests.swift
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

@MainActor
struct HitodeDirectoryTests {
    private func fixture(_ root: URL, binary: String, wineRoot: String) throws -> (URL, URL) {
        let files = FileManager.default
        let executable = root.appendingPathComponent(binary)
        try files.createDirectory(at: executable.deletingLastPathComponent(), withIntermediateDirectories: true)
        // Synthetic host header; validation must never execute a selected file.
        var header = Data(repeating: 0, count: 64)
        #if os(macOS)
        header.replaceSubrange(0 ..< 8, with: [0xCF, 0xFA, 0xED, 0xFE, 12, 0, 0, 1])
        header[12] = 2
        #else
        header.replaceSubrange(0 ..< 7, with: [0x7F, 69, 76, 70, 2, 1, 1])
        header[16] = 3
        header[18] = 0xB7
        #endif
        try header.write(to: executable)
        try files.setAttributes([.posixPermissions: 0o755], ofItemAtPath: executable.path)
        let wine = root.appendingPathComponent(wineRoot)
        for relative in AdvRunInstaller.requiredWineFiles {
            let marker = wine.appendingPathComponent(relative)
            try files.createDirectory(at: marker.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data("fixture".utf8).write(to: marker)
        }
        return (executable, wine)
    }

    @Test func directoryPersistsAndResetLeavesSelectedTreeAlone() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let gameRuntime = root.appendingPathComponent("My Local Hitode")
        let (exe, wine) = try fixture(
            gameRuntime,
            binary: "target/release/adv-run",
            wineRoot: "target/wine/wine11-sse-strip"
        )
        let file = root.appendingPathComponent("prefs.plist")
        let prefs = PreferencesService(fileURL: file, defaultBottleDirectory: root)
        let set = "setup.advrun.setDirectory"
        let status = try HitodeDirectory.call(set, params: ["path": .string(gameRuntime.path)], preferences: prefs)
        #expect(status.object?["installed"] == .bool(true))
        #expect(status.object?["customDirectory"] == .string(gameRuntime.path))
        #expect(status.object?["win64"] == .bool(false))
        let toggle: [String: JSONValue] = ["path": .string(gameRuntime.path), "win64": .bool(true)]
        #expect(throws: BridgeFailure.self) {
            try HitodeDirectory.call(set, params: toggle, preferences: prefs)
        }
        let wine64 = gameRuntime.appendingPathComponent("wine64-dist")
        for name in HitodeDirectory.requiredWine64Files + ["bin/wineserver"] {
            let file = wine64.appendingPathComponent(name)
            try FileManager.default.createDirectory(
                at: file.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
            try Data().write(to: file)
        }
        let enabled = try HitodeDirectory.call(set, params: toggle, preferences: prefs)
        #expect(enabled.object?["win64"] == .bool(true))
        let reopened = PreferencesService(fileURL: file, defaultBottleDirectory: root)
        let selected = try #require(try HitodeDirectory.selectedInstallation(preferences: reopened))
        let guest = root.appendingPathComponent("test.exe")
        var image = Data(repeating: 0, count: 128)
        image[0] = 77
        image[1] = 90
        image[60] = 64
        image[64] = 80
        image[65] = 69
        image[68] = 0x64
        image[69] = 0x86
        image[84] = 2
        image[88] = 11
        image[89] = 2
        try image.write(to: guest)
        let args = AdvRunCommandBuilder.arguments(
            installation: selected,
            settings: AdvRunSettings(),
            programLocale: "en",
            dataDir: root,
            executableURL: guest,
            extraArguments: "--backend interpreter"
        )
        #expect(args.contains(wine64.path))
        #expect(args.suffix(2) == ["--arguments", "--backend interpreter"])
        #expect(!args.contains("--backend"))
        #expect(selected.executableURL.path == exe.path)
        #expect(selected.wineDistURL?.path == wine.path)
        #expect(throws: BridgeFailure.self) {
            try HitodeDirectory.call(set, params: ["path": .string("/nonexistent")], preferences: reopened)
        }
        #expect(try HitodeDirectory.savedPath(reopened) == gameRuntime.path)
        let persisted = try HitodeDirectory.call("setup.advrun.status", params: [:], preferences: reopened)
        #expect(persisted.object?["win64"] == .bool(true))
        let other = root.appendingPathComponent("Another")
        _ = try fixture(other, binary: "adv-run", wineRoot: "wine")
        let changed = try HitodeDirectory.call(set, params: ["path": .string(other.path)], preferences: reopened)
        #expect(changed.object?["win64"] == .bool(false))
        #expect(throws: BridgeFailure.self) { try HitodeDirectory.call(set, params: toggle, preferences: reopened) }
        let originalBytes = try Data(contentsOf: exe)
        let cleared = try HitodeDirectory.call(set, params: ["path": .null], preferences: reopened)
        #expect(cleared.object?["installed"] == .bool(false))
        #expect(cleared.object?["customDirectory"] == .null)
        #expect(try Data(contentsOf: exe) == originalBytes)
        #expect(FileManager.default.fileExists(atPath: wine.path))
    }

    @Test func wrongArchAndIncompleteUserlandAreNotLaunchable() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let (exe, wine) = try fixture(root, binary: "bin/adv-run", wineRoot: "wine11-sse-strip")
        let prefs = PreferencesService(
            fileURL: root.appendingPathComponent("prefs.plist"),
            defaultBottleDirectory: root
        )
        _ = try HitodeDirectory.call(
            "setup.advrun.setDirectory",
            params: ["path": .string(root.path)],
            preferences: prefs
        )
        let original = try Data(contentsOf: exe)
        var wrong = original
        #if os(macOS)
        wrong[4] = 7
        #else
        wrong[18] = 0x3E
        #endif
        try wrong.write(to: exe)
        #expect(throws: BridgeFailure.self) { try HitodeDirectory.selectedInstallation(preferences: prefs) }
        let status = try HitodeDirectory.call("setup.advrun.status", params: [:], preferences: prefs)
        #expect(status.object?["installed"] == .bool(false))
        #expect(status.object?["customDirectory"] == .string(root.path))
        try original.write(to: exe)
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: exe.path)
        #expect(throws: BridgeFailure.self) { try HitodeDirectory.installation(at: root.path) }
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: exe.path)
        try FileManager.default.removeItem(at: wine.appendingPathComponent(AdvRunInstaller.requiredWineFiles[0]))
        #expect(throws: BridgeFailure.self) { try HitodeDirectory.installation(at: root.path) }
        #expect(throws: BridgeFailure.self) { try HitodeDirectory.installation(at: "relative") }
    }

    #if os(Linux)
    @Test func nativeRunnerReceivesTheOriginalGuestCommandLineAsOneArgument() throws {
        let exe = URL(fileURLWithPath: "/games/A Game/game.exe")
        let wine = URL(fileURLWithPath: "/runtime/wine11-sse-strip")
        let data = URL(fileURLWithPath: "/bottle/AdvRun Data/test")
        let runtime = AdvRunInstallation(
            executableURL: URL(fileURLWithPath: "/runner"),
            wineDistURL: wine,
            source: "custom"
        )
        let guest = #"-lang "Test Name" --frames 8 C:\Example"# // Must not become adv-run switches.
        var settings = AdvRunSettings(upscaler: "anime4k", scaling: "integer")
        let args = AdvRunCommandBuilder.arguments(
            installation: runtime,
            settings: settings,
            programLocale: "",
            dataDir: data,
            executableURL: exe,
            extraArguments: guest
        )
        #expect(args == [
            "--wine",
            wine.path,
            "--data-dir",
            data.path,
            "--compile",
            "speed",
            "--audio",
            "--exe",
            exe.path,
            "--program",
            exe.path,
            "--arguments",
            guest
        ])
        settings.compileStrategy = "fast"
        let plain = AdvRunCommandBuilder.arguments(
            installation: runtime,
            settings: settings,
            programLocale: "",
            dataDir: data,
            executableURL: exe,
            extraArguments: ""
        )
        #expect(plain == [
            "--wine",
            wine.path,
            "--data-dir",
            data.path,
            "--compile",
            "fast",
            "--audio",
            "--exe",
            exe.path
        ])
        #expect(throws: BridgeFailure.self) { try AdvRunSettings.parse(json: ["windowWidth": .integer(8_193)]) }
        #expect(try AdvRunSettings.parse(json: ["windowWidth": .integer(8_192)]).windowWidth == 8_192)
    }

    @Test func linuxBridgeOnlyAdvertisesManualOperationsOnARM64() {
        let prefs = PreferencesService(
            fileURL: URL(fileURLWithPath: "/unused"),
            defaultBottleDirectory: URL(fileURLWithPath: "/")
        )
        let service = LinuxApplicationServices(preferences: prefs)
        #if arch(arm64)
        #expect(service.methods.contains("setup.advrun.setDirectory"))
        #expect(service.methods.contains("setup.advrun.status"))
        #expect(service.capabilities.contains(AdvRunPlatform.capability))
        #else
        #expect(!service.methods.contains("setup.advrun.setDirectory"))
        #expect(!service.methods.contains("setup.advrun.status"))
        #endif
        #expect(!service.methods.contains("setup.advrun.install"))
        #expect(!service.methods.contains("setup.advrun.remove"))
    }
    #endif
}
