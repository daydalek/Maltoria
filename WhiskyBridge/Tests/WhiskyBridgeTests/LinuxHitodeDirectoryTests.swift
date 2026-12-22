#if os(Linux)
import Foundation
import Testing
@testable import WhiskyApplication
import WhiskyBridgeProtocol

@MainActor
struct LinuxHitodeDirectoryTests {
    private func fixture(_ root: URL, binary: String, wineRoot: String) throws -> (URL, URL) {
        let fm = FileManager.default
        let executable = root.appendingPathComponent(binary)
        try fm.createDirectory(at: executable.deletingLastPathComponent(), withIntermediateDirectories: true)
        // Synthetic ELF header; validation must never execute a selected file.
        var header = Data(repeating: 0, count: 64)
        header.replaceSubrange(0..<7, with: [0x7f, 69, 76, 70, 2, 1, 1])
        header[16] = 3
        header[18] = 0xb7
        try header.write(to: executable)
        try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: executable.path)
        let wine = root.appendingPathComponent(wineRoot)
        for relative in AdvRunInstaller.requiredWineFiles {
            let marker = wine.appendingPathComponent(relative)
            try fm.createDirectory(at: marker.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data("fixture".utf8).write(to: marker)
        }
        return (executable, wine)
    }

    @Test func directoryPersistsAndResetLeavesSelectedTreeAlone() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let gameRuntime = root.appendingPathComponent("My Local Hitode")
        let (exe, wine) = try fixture(gameRuntime, binary: "target/release/adv-run", wineRoot: "target/wine/wine11-sse-strip")
        let file = root.appendingPathComponent("prefs.plist")
        let prefs = PreferencesService(fileURL: file, defaultBottleDirectory: root)
        let set = "setup.advrun.setDirectory"
        let status = try LinuxHitodeDirectory.call(set, params: ["path": .string(gameRuntime.path)], preferences: prefs)
        #expect(status.object?["installed"] == .bool(true))
        #expect(status.object?["customDirectory"] == .string(gameRuntime.path))
        let reopened = PreferencesService(fileURL: file, defaultBottleDirectory: root)
        let selected = try #require(try LinuxHitodeDirectory.selectedInstallation(preferences: reopened))
        #expect(selected.executableURL.path == exe.path)
        #expect(selected.wineDistURL?.path == wine.path)
        #expect(throws: BridgeFailure.self) {
            try LinuxHitodeDirectory.call(set, params: ["path": .string("/nonexistent")], preferences: reopened)
        }
        #expect(try LinuxHitodeDirectory.savedPath(reopened) == gameRuntime.path)
        let originalBytes = try Data(contentsOf: exe)
        let cleared = try LinuxHitodeDirectory.call(set, params: ["path": .null], preferences: reopened)
        #expect(cleared.object?["installed"] == .bool(false))
        #expect(cleared.object?["customDirectory"] == .null)
        #expect(try Data(contentsOf: exe) == originalBytes)
        #expect(FileManager.default.fileExists(atPath: wine.path))
    }

    @Test func wrongArchAndIncompleteUserlandAreNotLaunchable() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let (exe, wine) = try fixture(root, binary: "bin/adv-run", wineRoot: "wine11-sse-strip")
        let prefs = PreferencesService(fileURL: root.appendingPathComponent("prefs.plist"), defaultBottleDirectory: root)
        _ = try LinuxHitodeDirectory.call("setup.advrun.setDirectory", params: ["path": .string(root.path)], preferences: prefs)
        let original = try Data(contentsOf: exe)
        var wrong = original
        wrong[18] = 0x3e
        try wrong.write(to: exe)
        #expect(throws: BridgeFailure.self) { try LinuxHitodeDirectory.selectedInstallation(preferences: prefs) }
        let status = try LinuxHitodeDirectory.call("setup.advrun.status", params: [:], preferences: prefs)
        #expect(status.object?["installed"] == .bool(false))
        #expect(status.object?["customDirectory"] == .string(root.path))
        try original.write(to: exe)
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: exe.path)
        #expect(throws: BridgeFailure.self) { try LinuxHitodeDirectory.installation(at: root.path) }
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: exe.path)
        try FileManager.default.removeItem(at: wine.appendingPathComponent(AdvRunInstaller.requiredWineFiles[0]))
        #expect(throws: BridgeFailure.self) { try LinuxHitodeDirectory.installation(at: root.path) }
        #expect(throws: BridgeFailure.self) { try LinuxHitodeDirectory.installation(at: "relative") }
    }

    @Test func nativeRunnerReceivesTheOriginalGuestCommandLineAsOneArgument() throws {
        let exe = URL(fileURLWithPath: "/games/A Game/game.exe")
        let wine = URL(fileURLWithPath: "/runtime/wine11-sse-strip")
        let data = URL(fileURLWithPath: "/bottle/AdvRun Data/test")
        let runtime = AdvRunInstallation(executableURL: URL(fileURLWithPath: "/runner"), wineDistURL: wine, source: "custom")
        let guest = #"-lang "Test Name" --frames 8 C:\Example"#  // Must not become adv-run switches.
        var settings = AdvRunSettings(upscaler: "anime4k", scaling: "integer")
        let args = AdvRunCommandBuilder.arguments(installation: runtime, settings: settings, programLocale: "",
                                                   dataDir: data, executableURL: exe, extraArguments: guest)
        #expect(args == ["--wine", wine.path, "--data-dir", data.path, "--compile", "speed", "--audio",
                         "--exe", exe.path, "--program", exe.path, "--arguments", guest])
        settings.compileStrategy = "fast"
        let plain = AdvRunCommandBuilder.arguments(installation: runtime, settings: settings, programLocale: "",
                                                    dataDir: data, executableURL: exe, extraArguments: "")
        #expect(plain == ["--wine", wine.path, "--data-dir", data.path, "--compile", "fast", "--audio", "--exe", exe.path])
        #expect(throws: BridgeFailure.self) { try AdvRunSettings.parse(json: ["windowWidth": .integer(8193)]) }
        #expect(try AdvRunSettings.parse(json: ["windowWidth": .integer(8192)]).windowWidth == 8192)
    }

    @Test func linuxBridgeOnlyAdvertisesManualOperationsOnARM64() {
        let prefs = PreferencesService(fileURL: URL(fileURLWithPath: "/unused"), defaultBottleDirectory: URL(fileURLWithPath: "/"))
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
}
#endif
