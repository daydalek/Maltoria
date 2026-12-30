//
//  ExecutionBackendPolicyTests.swift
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
import Testing
@testable import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore

private func resolve(
    _ raw: [String: Any] = [:],
    defaultBackend: DefaultExecutionBackend,
    hasBeenRun: Bool = false,
    executableIs64Bit: Bool = false,
    advRunSupported: Bool = true
) -> ExecutionBackendResolution {
    ExecutionBackendPolicy.resolve(
        raw: raw,
        defaultBackend: defaultBackend,
        hasBeenRun: hasBeenRun,
        executableIs64Bit: executableIs64Bit,
        advRunSupported: advRunSupported
    )
}

private func peImage(magic: UInt16, optionalHeaderSize: UInt16 = 2) -> Data {
    var data = Data(repeating: 0, count: 96)
    data[0] = 0x4D
    data[1] = 0x5A
    data[0x3C] = 0x40
    data[0x40] = 0x50
    data[0x41] = 0x45
    data[84] = UInt8(optionalHeaderSize & 0xFF)
    data[85] = UInt8(optionalHeaderSize >> 8)
    data[88] = UInt8(magic & 0xFF)
    data[89] = UInt8(magic >> 8)
    return data
}

@Test func defaultBackendPreferenceParsesEngines() {
    #expect(DefaultExecutionBackend.parse(nil) == .wine)
    #expect(DefaultExecutionBackend.parse("  ") == .wine)
    #expect(DefaultExecutionBackend.parse("wine") == .wine)
    #expect(DefaultExecutionBackend.parse("adv-run") == .advRun)
    #expect(DefaultExecutionBackend.parse("native:engine-1") == .native("engine-1"))
    #expect(DefaultExecutionBackend.parse("native:") == .wine)
    #expect(DefaultExecutionBackend.parse("native:has space") == .wine)
    #expect(DefaultExecutionBackend.parse("nope") == .wine)
    #expect(DefaultExecutionBackend.native("engine-1").preferenceValue == "native:engine-1")
    #expect(DefaultExecutionBackend.isValidPreference("wine"))
    #expect(DefaultExecutionBackend.isValidPreference("adv-run"))
    #expect(DefaultExecutionBackend.isValidPreference("native:engine-1"))
    #expect(!DefaultExecutionBackend.isValidPreference("nope"))
    #expect(!DefaultExecutionBackend.isValidPreference("native:"))
    #expect(!DefaultExecutionBackend.isValidPreference("native:a/b"))
    #expect(!DefaultExecutionBackend.isValidPreference(" adv-run"))
}

@Test func defaultBackendLoadsFromAPreferencesFile() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-default-backend-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    let url = root.appendingPathComponent("preferences.plist")
    #expect(DefaultExecutionBackend.load(fileAt: url) == .wine)
    let stored: [String: Any] = [DefaultExecutionBackend.preferenceKey: "native:engine-1"]
    try PropertyListSerialization.data(fromPropertyList: stored, format: .xml, options: 0).write(to: url)
    #expect(DefaultExecutionBackend.load(fileAt: url) == .native("engine-1"))
}

@Test @MainActor func defaultBackendPreferenceRoundTripsAndRejectsUnknownEngines() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-default-backend-prefs-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    let path = root.appendingPathComponent("preferences.plist")
    let service = PreferencesService(fileURL: path, defaultBottleDirectory: root.appendingPathComponent("Bottles"))
    let schema = try service.call("preferences.schema", params: [:])
    #expect(schema.object?["strings"]?.object?[DefaultExecutionBackend.preferenceKey] == .string("wine"))
    let saved = try service.call("preferences.set", params: [
        "key": .string(DefaultExecutionBackend.preferenceKey),
        "value": .string("adv-run")
    ])
    #expect(saved.object?[DefaultExecutionBackend.preferenceKey] == .string("adv-run"))
    #expect(DefaultExecutionBackend.load(fileAt: path) == .advRun)
    #expect(throws: BridgeFailure.self) {
        try service.call("preferences.set", params: [
            "key": .string(DefaultExecutionBackend.preferenceKey),
            "value": .string("nope")
        ])
    }
    #expect(DefaultExecutionBackend.load(fileAt: path) == .advRun)
}

@Test func pe32PlusIsTheOnly64BitImage() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-pe-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    let pe64 = root.appendingPathComponent("game64.exe")
    let pe32 = root.appendingPathComponent("game32.exe")
    let truncated = root.appendingPathComponent("short.exe")
    try peImage(magic: 0x020B).write(to: pe64)
    try peImage(magic: 0x010B).write(to: pe32)
    try peImage(magic: 0x020B, optionalHeaderSize: 0).write(to: truncated)
    #expect(ExecutionBackendPolicy.is64BitExecutable(at: pe64))
    #expect(!ExecutionBackendPolicy.is64BitExecutable(at: pe32))
    #expect(!ExecutionBackendPolicy.is64BitExecutable(at: truncated))
    #expect(!ExecutionBackendPolicy.is64BitExecutable(at: root.appendingPathComponent("missing.exe")))
}

@Test func hitodeWin64RequiresAMD64AndAnEnabledRuntime() throws {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: url) }
    var image = peImage(magic: 0x020B)
    for machine: UInt16 in [0x8664, 0xAA64, 0x0200, 0] {
        image[68] = UInt8(truncatingIfNeeded: machine)
        image[69] = UInt8(machine >> 8)
        try image.write(to: url)
        for enabled in [false, true] {
            for raw in [[:], ["executionBackend": "adv-run"]] {
                let result = ExecutionBackendPolicy.resolve(
                    raw: raw, defaultBackend: .advRun, hasBeenRun: false, executable: url,
                    advRunSupported: true, win64Enabled: { enabled }
                )
                let expected = machine == 0x8664 && enabled
                #expect(result.backend == (expected ? .advRun : .wine))
                #expect(result.hitodeBitnessFallback == !expected)
                #expect(result.inherited == raw.isEmpty)
            }
        }
    }
}

@Test func unsetProgramsInheritTheDefaultUntilTheyRun() {
    let wine = resolve(defaultBackend: .wine)
    #expect(wine.backend == .wine && wine.inherited && !wine.hitodeBitnessFallback)

    let hitode = resolve(defaultBackend: .advRun, executableIs64Bit: false)
    #expect(hitode.backend == .advRun && hitode.inherited && !hitode.hitodeBitnessFallback)

    let wide = resolve(defaultBackend: .advRun, executableIs64Bit: true)
    #expect(wide.backend == .wine && wide.inherited && wide.hitodeBitnessFallback)

    let unsupported = resolve(defaultBackend: .advRun, executableIs64Bit: true, advRunSupported: false)
    #expect(unsupported.backend == .wine && unsupported.inherited && !unsupported.hitodeBitnessFallback)

    let native = resolve(defaultBackend: .native("engine-1"))
    #expect(native.backend == .native && native.nativeEngineID == "engine-1" && native.inherited)
}

@Test func explicitAndPreviouslyRunProgramsKeepTheirBackend() {
    let stored = resolve(
        ["executionBackend": "adv-run"],
        defaultBackend: .wine
    )
    #expect(stored.backend == .advRun && !stored.inherited && !stored.hitodeBitnessFallback)

    let pinnedWine = resolve(
        ["executionBackendPinned": true],
        defaultBackend: .advRun,
        executableIs64Bit: true
    )
    #expect(pinnedWine.backend == .wine && !pinnedWine.inherited && !pinnedWine.hitodeBitnessFallback)

    let alreadyRun = resolve(defaultBackend: .advRun, hasBeenRun: true, executableIs64Bit: true)
    #expect(alreadyRun.backend == .wine && !alreadyRun.inherited && !alreadyRun.hitodeBitnessFallback)

    let chosenNative = resolve(
        ["nativeEngineID": "engine-1"],
        defaultBackend: .wine
    )
    #expect(chosenNative.backend == .native && chosenNative.nativeEngineID == "engine-1" && !chosenNative.inherited)
}

@Test func runHistoryAndActivityMarkAProgramAsRun() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-run-state-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    let container = root.appendingPathComponent("bottle")
    let executable = container.appendingPathComponent("drive_c/Game/game.exe")
    try FileManager.default.createDirectory(
        at: executable.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    try Data([0x4D, 0x5A]).write(to: executable)
    let identity = "program:drive_c/Game/game.exe"
    #expect(!ExecutionBackendPolicy.hasBeenRun(
        executable: executable, containerURL: container, metadataIdentity: identity
    ))

    let history = container
        .appendingPathComponent("Program Settings")
        .appendingPathComponent("game.exe.run-history.plist")
    try FileManager.default.createDirectory(at: history.deletingLastPathComponent(), withIntermediateDirectories: true)
    try PropertyListSerialization.data(
        fromPropertyList: ["entries": []], format: .xml, options: 0
    ).write(to: history)
    #expect(!ExecutionBackendPolicy.hasBeenRun(
        executable: executable, containerURL: container, metadataIdentity: identity
    ))
    try PropertyListSerialization.data(
        fromPropertyList: ["entries": [["id": "one"]]], format: .xml, options: 0
    ).write(to: history)
    #expect(ExecutionBackendPolicy.hasBeenRun(
        executable: executable, containerURL: container, metadataIdentity: nil
    ))
    try FileManager.default.removeItem(at: history)

    let activityURL = container
        .appendingPathComponent("Game Activity")
        .appendingPathComponent(LibraryStorageLayout.key(identity))
        .appendingPathExtension("json")
    try FileManager.default.createDirectory(
        at: activityURL.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    try Data(#"{"rating":5}"#.utf8).write(to: activityURL)
    #expect(!ExecutionBackendPolicy.hasBeenRun(
        executable: executable, containerURL: container, metadataIdentity: identity
    ))
    var activity = GameActivity()
    activity.playTime = 12
    try JSONEncoder().encode(activity).write(to: activityURL)
    #expect(ExecutionBackendPolicy.hasBeenRun(
        executable: executable, containerURL: container, metadataIdentity: identity
    ))
}

@Test func pinningAnInheritedLaunchKeepsThatBackend() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-pin-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    let container = root.appendingPathComponent("bottle")
    let executable = container.appendingPathComponent("drive_c/Game/game.exe")
    try FileManager.default.createDirectory(
        at: executable.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    try peImage(magic: 0x010B).write(to: executable)

    let inherited = ProgramSettingsService.nativeLaunchSettings(
        executable: executable,
        containerURL: container,
        defaultBackend: .native("engine-1")
    )
    #expect(inherited.executionBackend == .native)
    #expect(inherited.nativeEngineID == "engine-1")
    #expect(inherited.inheritedDefault)
    #expect(!inherited.hitodeBitnessFallback)

    ProgramSettingsService.pinResolvedBackend(
        executable: executable,
        containerURL: container,
        backend: .native,
        nativeEngineID: "engine-1"
    )
    let pinned = ProgramSettingsService.nativeLaunchSettings(
        executable: executable,
        containerURL: container,
        defaultBackend: .wine
    )
    #expect(pinned.executionBackend == .native)
    #expect(pinned.nativeEngineID == "engine-1")
    #expect(!pinned.inheritedDefault)

    let stored = try #require(PropertyListSerialization.propertyList(
        from: Data(contentsOf: ProgramStorageLayout.locations(
            for: executable, containerURL: container
        ).identity),
        format: nil
    ) as? [String: Any])
    #expect(stored["executionBackendPinned"] as? Bool == true)
    #expect(stored["executionBackend"] as? String == "native")
}

@Test func pinningCopiesLegacyProgramSettingsIntoTheIdentityFile() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-pin-legacy-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    let container = root.appendingPathComponent("bottle")
    let executable = container.appendingPathComponent("drive_c/Game/game.exe")
    try FileManager.default.createDirectory(
        at: executable.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    try Data([0x4D, 0x5A]).write(to: executable)
    let locations = ProgramStorageLayout.locations(for: executable, containerURL: container)
    try FileManager.default.createDirectory(
        at: locations.legacy.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    try PropertyListSerialization.data(
        fromPropertyList: [
            "arguments": "--windowed",
            "locale": "ja_JP.UTF-8",
            "environment": ["CUSTOM": "kept"],
            "future": ["keep": 1]
        ],
        format: .xml,
        options: 0
    ).write(to: locations.legacy)

    ProgramSettingsService.pinResolvedBackend(
        executable: executable,
        containerURL: container,
        backend: .wine,
        nativeEngineID: nil
    )

    let stored = try #require(PropertyListSerialization.propertyList(
        from: Data(contentsOf: locations.identity),
        format: nil
    ) as? [String: Any])
    #expect(stored["arguments"] as? String == "--windowed")
    #expect(stored["locale"] as? String == "ja_JP.UTF-8")
    #expect((stored["environment"] as? [String: String])?["CUSTOM"] == "kept")
    #expect((stored["future"] as? [String: Int])?["keep"] == 1)
    #expect(stored["executionBackendPinned"] as? Bool == true)
    #expect(stored["executionBackend"] == nil)
    let launched = ProgramSettingsService.nativeLaunchSettings(
        executable: executable,
        containerURL: container,
        defaultBackend: .advRun
    )
    #expect(launched.executionBackend == .wine)
    #expect(launched.arguments == "--windowed")
    #expect(!launched.inheritedDefault)
}

@Test func reselectingExecutableInPlayedFolderGameStillInheritsDefaultBackend() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("whisky-reselect-exe-\(UUID())")
    defer { try? FileManager.default.removeItem(at: root) }
    let container = root.appendingPathComponent("bottle")
    let gameDir = container.appendingPathComponent("drive_c/Games/MyGame")
    try FileManager.default.createDirectory(at: gameDir, withIntermediateDirectories: true)
    let firstExe = gameDir.appendingPathComponent("launcher.exe")
    let secondExe = gameDir.appendingPathComponent("game.exe")
    try peImage(magic: 0x010B).write(to: firstExe)
    try peImage(magic: 0x010B).write(to: secondExe)

    // Folder games store activity under the folder's `program:<folder>` identity.
    let folderIdentity = "program:drive_c/Games/MyGame"
    let activityURL = container
        .appendingPathComponent("Game Activity")
        .appendingPathComponent(LibraryStorageLayout.key(folderIdentity))
        .appendingPathExtension("json")
    try FileManager.default.createDirectory(
        at: activityURL.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    var activity = GameActivity()
    activity.playTime = 60
    activity.lastPlayed = Date()
    try JSONEncoder().encode(activity).write(to: activityURL)

    // Simulate the first executable having been run and pinned to Hitode.
    ProgramSettingsService.pinResolvedBackend(
        executable: firstExe,
        containerURL: container,
        backend: .advRun,
        nativeEngineID: nil
    )

    // Re-selecting a brand new executable inside the same folder must still
    // inherit the configured default backend instead of falling back to Wine.
    #expect(!ExecutionBackendPolicy.hasBeenRun(
        executable: secondExe,
        containerURL: container,
        metadataIdentity: folderIdentity
    ))
    let resolved = ProgramSettingsService.nativeLaunchSettings(
        executable: secondExe,
        containerURL: container,
        metadataIdentity: folderIdentity,
        defaultBackend: .native("engine-1")
    )
    #expect(resolved.executionBackend == .native)
    #expect(resolved.nativeEngineID == "engine-1")
    #expect(resolved.inheritedDefault)
}
