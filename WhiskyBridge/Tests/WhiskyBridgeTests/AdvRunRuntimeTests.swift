//
//  AdvRunRuntimeTests.swift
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

private func makeExecutable(at url: URL) throws {
    let fileManager = FileManager.default
    try fileManager.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    try Data("#!/bin/sh\nexit 0\n".utf8).write(to: url)
    try fileManager.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
}

@Test func cliDownloadURLRejectsTraversalAndQueryInjection() {
    #expect(AdvRunDownloadPlaceholder.isConfigured)
    #expect(AdvRunDownloadPlaceholder.manifestURL?
        .absoluteString == "https://raw.githubusercontent.com/daydalek/hitode/runtime-channel/adv-run-manifest.json")
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "0.3.1")?
        .absoluteString ==
        "https://github.com/daydalek/hitode/releases/download/adv-run-v0.3.1/Hitode-0.3.1-adv-run-macos-arm64.tar.gz")
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "v0.3.1")?
        .lastPathComponent == "Hitode-0.3.1-adv-run-macos-arm64.tar.gz")
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "adv-run-v0.3.1")?
        .lastPathComponent == "Hitode-0.3.1-adv-run-macos-arm64.tar.gz")
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "") == nil)
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "../evil") == nil)
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "0.1.0?foo=bar") == nil)
    #expect(AdvRunDownloadPlaceholder.cliDownloadURL(version: "0.1.0#frag") == nil)
}

@Test func compareVersionsOrdersSemverAndPrereleases() {
    #expect(AdvRunInstaller.compareVersions("0.3.1-rc.1", "0.3.1") == .orderedAscending)
    #expect(AdvRunInstaller.compareVersions("0.3.1-1", "0.3.1-2") == .orderedAscending)
    #expect(AdvRunInstaller.compareVersions("0.3.1", "0.3.2") == .orderedAscending)
    #expect(AdvRunInstaller.compareVersions("0.3.9", "0.3.10") == .orderedAscending)
    #expect(AdvRunInstaller.compareVersions("0.3.1", "0.3.1") == .orderedSame)
    #expect(AdvRunInstaller.compareVersions("0.4.0", "0.3.9") == .orderedDescending)
}

private func populateFakeWineDist(at stagingRoot: URL, marker: String = "v1") throws {
    let fileManager = FileManager.default
    let wineRoot = stagingRoot.appendingPathComponent(AdvRunInstaller.wineDistDirectoryName, isDirectory: true)
    for rel in AdvRunInstaller.requiredWineFiles {
        let file = wineRoot.appendingPathComponent(rel)
        try fileManager.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("\(marker):\(rel)\n".utf8).write(to: file)
    }
}

@Test func stageAndActivateFreshInstallIncrementalUpdateAndRollbackSafety() throws {
    guard AdvRunPlatform.isSupported else { return }
    let fileManager = FileManager.default
    let temp = fileManager.temporaryDirectory.appendingPathComponent(
        "advrun-stage-\(UUID().uuidString)",
        isDirectory: true
    )
    defer { try? fileManager.removeItem(at: temp) }

    let managedRoot = temp.appendingPathComponent("adv-run", isDirectory: true)
    let shaCLI1 = String(repeating: "1", count: 64)
    let shaCLI2 = String(repeating: "2", count: 64)
    let shaWine1 = String(repeating: "a", count: 64)

    // 1. Fresh install stages CLI + Wine + manifest + version atomically.
    let v1Manifest = AdvRunInstalledManifest(
        version: "0.3.1",
        tag: "adv-run-v0.3.1",
        cliSHA256: shaCLI1,
        wineRuntimeSHA256: shaWine1
    )
    let first = try AdvRunInstaller.stageAndActivate(
        managedRoot: managedRoot,
        manifest: v1Manifest,
        populateCLI: { binDir in
            try Data("#!/bin/sh\necho v1\n".utf8).write(to: binDir.appendingPathComponent("adv-run"))
        },
        populateWine: { stagingRoot in
            try populateFakeWineDist(at: stagingRoot, marker: "wine-v1")
        }
    )
    #expect(first.source == "application-support")
    #expect(first.wineDistURL?.lastPathComponent == "wine11-sse-strip")
    #expect(AdvRunInstaller.installedManifest(in: managedRoot) == v1Manifest)
    #expect(AdvRunInstaller.isManagedCurrent(
        managedRoot: managedRoot,
        remoteVersion: "0.3.1",
        remoteCLISHA256: shaCLI1,
        remoteWineSHA256: shaWine1
    ))
    #expect(!AdvRunInstaller.isUpdateAvailable(
        managedRoot: managedRoot,
        remoteVersion: "0.3.1",
        remoteCLISHA256: shaCLI1,
        remoteWineSHA256: shaWine1
    ))
    #expect(AdvRunInstaller.canReuseWineDist(in: managedRoot, expectedSHA256: shaWine1))

    // 2. CLI-only update reuses existing Wine 11 runtime when wineRuntimeSHA256 matches.
    #expect(AdvRunInstaller.isUpdateAvailable(
        managedRoot: managedRoot,
        remoteVersion: "0.3.2",
        remoteCLISHA256: shaCLI2,
        remoteWineSHA256: shaWine1
    ))
    let v2Manifest = AdvRunInstalledManifest(
        version: "0.3.2",
        tag: "adv-run-v0.3.2",
        cliSHA256: shaCLI2,
        wineRuntimeSHA256: shaWine1
    )
    let second = try AdvRunInstaller.stageAndActivate(
        managedRoot: managedRoot,
        manifest: v2Manifest,
        populateCLI: { binDir in
            try Data("#!/bin/sh\necho v2\n".utf8).write(to: binDir.appendingPathComponent("adv-run"))
        },
        populateWine: nil
    )
    #expect(second.wineDistURL != nil)
    #expect(AdvRunInstaller.installedManifest(in: managedRoot) == v2Manifest)
    let reusedReg = try String(
        contentsOf: managedRoot.appendingPathComponent("wine11-sse-strip/share/hitode/prefix/system.reg"),
        encoding: .utf8
    )
    #expect(reusedReg.contains("wine-v1"))

    // 3. Failed staging (missing binary) leaves live v2 installation untouched.
    let badManifest = AdvRunInstalledManifest(
        version: "0.3.3",
        tag: "adv-run-v0.3.3",
        cliSHA256: String(repeating: "3", count: 64),
        wineRuntimeSHA256: shaWine1
    )
    #expect(throws: AdvRunInstaller.InstallError.missingBinaryAfterExtraction) {
        _ = try AdvRunInstaller.stageAndActivate(
            managedRoot: managedRoot,
            manifest: badManifest,
            populateCLI: { _ in },
            populateWine: nil
        )
    }
    #expect(AdvRunInstaller.installedManifest(in: managedRoot) == v2Manifest)
    let statusAfterFailure = AdvRunInstaller.status(environment: ["PATH": ""], managedRoot: managedRoot)
    #expect(statusAfterFailure.installed)
    #expect(statusAfterFailure.version == "0.3.2")
}

@Test func managedWine64UpgradeReusesLegacyWineAndRollsBackIncompletePayload() throws {
    guard AdvRunPlatform.isSupported else { return }
    let files = FileManager.default
    let root = files.temporaryDirectory.appendingPathComponent(UUID().uuidString).appendingPathComponent("adv-run")
    defer { try? files.removeItem(at: root.deletingLastPathComponent()) }
    let old = AdvRunInstalledManifest(version: "0.3.3", cliSHA256: "a", wineRuntimeSHA256: "b")
    let dual = AdvRunInstalledManifest(
        version: "0.3.4",
        cliSHA256: "c",
        wineRuntimeSHA256: "b",
        wine64RuntimeSHA256: "d"
    )
    func cli(_ bin: URL) throws { try makeExecutable(at: bin.appendingPathComponent("adv-run")) }
    try AdvRunInstaller.stageAndActivate(
        managedRoot: root,
        manifest: old,
        populateCLI: cli,
        populateWine: { try populateFakeWineDist(at: $0) }
    )
    #expect(throws: AdvRunInstaller.InstallError.self) {
        try AdvRunInstaller.stageAndActivate(
            managedRoot: root,
            manifest: dual,
            populateCLI: cli,
            populateWine: nil,
            populateWine64: { _ in }
        )
    }
    #expect(AdvRunInstaller.installedManifest(in: root) == old)
    let installed = try AdvRunInstaller.stageAndActivate(
        managedRoot: root, manifest: dual, populateCLI: cli, populateWine: nil,
        populateWine64: { staging in
            for file in HitodeDirectory.requiredWine64Files + [
                "lib/wine/x86_64-windows/kernel32.dll", "lib/wine/x86_64-windows/kernelbase.dll",
                "lib/wine/x86_64-windows/win32u.dll", "share/hitode/win64-dist.json"
            ] {
                let url = staging.appendingPathComponent("wine64-dist/\(file)")
                try files.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try Data("fixture".utf8).write(to: url)
            }
        }
    )
    #expect(installed.sharedWineRoot?.path == root.path)
    #expect(AdvRunInstaller.canReuseWineDist(in: root, expectedSHA256: "b"))
    #expect(AdvRunInstaller.managedWine64(in: root, matching: "wrong") == nil)
    try AdvRunInstaller.stageAndActivate(managedRoot: root, manifest: dual, populateCLI: cli, populateWine: nil)
    #expect(AdvRunInstaller.managedWine64(in: root, matching: "d") != nil)
}

@Test func envAndPathInstallsNeverReadManagedOrParentVersionFiles() throws {
    guard AdvRunPlatform.isSupported else { return }
    let fileManager = FileManager.default
    let temp = fileManager.temporaryDirectory.appendingPathComponent(
        "advrun-test-\(UUID().uuidString)",
        isDirectory: true
    )
    defer { try? fileManager.removeItem(at: temp) }

    // Create a managed installation with a version file.
    let managedRoot = temp.appendingPathComponent("managed", isDirectory: true)
    let managedBin = managedRoot.appendingPathComponent("bin/adv-run")
    try makeExecutable(at: managedBin)
    try Data("1.2.3\n".utf8).write(to: managedRoot.appendingPathComponent("version"))

    // Create a PATH-like installation whose parent directory has an unrelated `version` file.
    let fakePrefix = temp.appendingPathComponent("usr-local", isDirectory: true)
    let pathBin = fakePrefix.appendingPathComponent("bin/adv-run")
    try makeExecutable(at: pathBin)
    try Data("unrelated-system-file\n".utf8).write(to: fakePrefix.appendingPathComponent("version"))

    // 1. Managed install reads its own version file.
    let managedStatus = AdvRunInstaller.status(environment: ["PATH": ""], managedRoot: managedRoot)
    #expect(managedStatus.installed)
    #expect(managedStatus.source == "application-support")
    #expect(managedStatus.managed)
    #expect(managedStatus.managedInstalled)
    #expect(managedStatus.version == "1.2.3")

    // 2. Explicit env override shadows managed install, must NOT inherit managed or parent version.
    let envStatus = AdvRunInstaller.status(
        environment: ["MALTORIA_ADV_RUN_BIN": pathBin.path, "PATH": ""],
        managedRoot: managedRoot
    )
    #expect(envStatus.installed)
    #expect(envStatus.source == "env")
    #expect(!envStatus.managed)
    #expect(envStatus.managedInstalled)
    #expect(envStatus.version == nil)

    // 3. Removing managed installation while shadowed by env cleans managedRoot and keeps env binary intact.
    let afterRemove = try AdvRunInstaller.removeManagedInstallation(
        environment: ["MALTORIA_ADV_RUN_BIN": pathBin.path, "PATH": ""],
        managedRoot: managedRoot
    )
    #expect(!fileManager.fileExists(atPath: managedRoot.path))
    #expect(fileManager.isExecutableFile(atPath: pathBin.path))
    #expect(!afterRemove.managedInstalled)
    #expect(afterRemove.installed)
    #expect(afterRemove.source == "env")

    // 4. PATH install must NOT read unrelated parent `version` file.
    let pathStatus = AdvRunInstaller.status(
        environment: ["PATH": fakePrefix.appendingPathComponent("bin").path],
        managedRoot: managedRoot
    )
    #expect(pathStatus.installed)
    #expect(pathStatus.source == "path")
    #expect(!pathStatus.managed)
    #expect(!pathStatus.managedInstalled)
    #expect(pathStatus.version == nil)
}

@Test func removeManagedInstallationCleansIncompleteManagedDirectory() throws {
    guard AdvRunPlatform.isSupported else { return }
    let fileManager = FileManager.default
    let temp = fileManager.temporaryDirectory.appendingPathComponent(
        "advrun-corrupt-\(UUID().uuidString)",
        isDirectory: true
    )
    defer { try? fileManager.removeItem(at: temp) }

    let managedRoot = temp.appendingPathComponent("managed", isDirectory: true)
    try fileManager.createDirectory(at: managedRoot, withIntermediateDirectories: true)
    try Data("leftover".utf8).write(to: managedRoot.appendingPathComponent("partial.tmp"))

    let before = AdvRunInstaller.status(environment: ["PATH": ""], managedRoot: managedRoot)
    #expect(!before.installed)
    #expect(!before.managed)
    #expect(before.managedInstalled)

    let after = try AdvRunInstaller.removeManagedInstallation(environment: ["PATH": ""], managedRoot: managedRoot)
    #expect(!fileManager.fileExists(atPath: managedRoot.path))
    #expect(!after.managedInstalled)
}

@Test func advRunSettingsUpscalerAndScalingRoundtripAndCLIArgs() throws {
    let defaults = AdvRunSettings()
    #expect(defaults.upscaler == "off")
    #expect(defaults.scaling == "fit")

    let custom = AdvRunSettings(upscaler: "artcnn", scaling: "integer")
    let fromPlist = AdvRunSettings.from(plist: custom.plistDictionary())
    #expect(fromPlist.upscaler == "artcnn")
    #expect(fromPlist.scaling == "integer")

    let wireObj = try #require(custom.wireValue().object)
    let parsed = try AdvRunSettings.parse(json: wireObj)
    #expect(parsed.upscaler == "artcnn")
    #expect(parsed.scaling == "integer")

    #expect(throws: Error.self) {
        _ = try AdvRunSettings.parse(json: ["upscaler": .string("real_cugan")])
    }
    #expect(throws: Error.self) {
        _ = try AdvRunSettings.parse(json: ["scaling": .string("bogus")])
    }

    guard AdvRunPlatform.isSupported else { return }
    let fileManager = FileManager.default
    let temp = fileManager.temporaryDirectory.appendingPathComponent(
        "advrun-upscale-\(UUID().uuidString)",
        isDirectory: true
    )
    defer { try? fileManager.removeItem(at: temp) }

    let bin = temp.appendingPathComponent("adv-run")
    try makeExecutable(at: bin)
    let gameDir = temp.appendingPathComponent("game", isDirectory: true)
    try fileManager.createDirectory(at: gameDir, withIntermediateDirectories: true)
    let exe = gameDir.appendingPathComponent("game.exe")
    let dataDir = temp.appendingPathComponent("data", isDirectory: true)
    let installation = AdvRunInstallation(executableURL: bin, wineDistURL: nil, source: "env")

    let defaultPlan = try AdvRunCommandBuilder.buildLaunchPlan(
        installation: installation,
        settings: defaults,
        programLocale: "ja_JP",
        gameDirectory: gameDir,
        executableURL: exe,
        defaultDataDirectory: dataDir,
        extraArguments: "",
        extraEnvironment: [:]
    )
    #expect(!defaultPlan.arguments.contains("--upscaler"))
    #expect(!defaultPlan.arguments.contains("--scaling"))
    #expect(!defaultPlan.arguments.contains("--codepage"))

    let customPlan = try AdvRunCommandBuilder.buildLaunchPlan(
        installation: installation,
        settings: custom,
        programLocale: "ja_JP",
        gameDirectory: gameDir,
        executableURL: exe,
        defaultDataDirectory: dataDir,
        extraArguments: "",
        extraEnvironment: [:]
    )
    #expect(!customPlan.arguments.contains("--upscaler"))
    #expect(!customPlan.arguments.contains("--scaling"))
    #expect(!customPlan.arguments.contains("--codepage"))

    let explicitCodepagePlan = try AdvRunCommandBuilder.buildLaunchPlan(
        installation: installation,
        settings: AdvRunSettings(codepage: "936"),
        programLocale: "ja_JP",
        gameDirectory: gameDir,
        executableURL: exe,
        defaultDataDirectory: dataDir,
        extraArguments: "",
        extraEnvironment: [:]
    )
    let codepageIdx = try #require(explicitCodepagePlan.arguments.firstIndex(of: "--codepage"))
    #expect(explicitCodepagePlan.arguments[codepageIdx + 1] == "936")
}

@Test func defaultDataDirectoryCapsLongEntryIDsAndPreservesExistingLegacyDir() throws {
    let fileManager = FileManager.default
    let temp = fileManager.temporaryDirectory.appendingPathComponent(
        "advrun-datadir-\(UUID().uuidString)",
        isDirectory: true
    )
    defer { try? fileManager.removeItem(at: temp) }

    let shortURL = AdvRunCommandBuilder.defaultDataDirectory(containerURL: temp, entryID: "steam_12345")
    #expect(shortURL.lastPathComponent == "steam_12345")

    let longEntryID = "folder:/Users/example/Library/Containers/com.example.App/Bottles/"
        + "00000000-0000-0000-0000-000000000000:/Users/example/Library/Application Support/"
        + "com.example.App/CloudArchives-v1/Library/Sample Game - Long Subtitle Path Test"
    let boundedURL = AdvRunCommandBuilder.defaultDataDirectory(containerURL: temp, entryID: longEntryID)
    #expect(boundedURL.lastPathComponent.utf8.count <= 96)
    #expect(boundedURL == AdvRunCommandBuilder.defaultDataDirectory(containerURL: temp, entryID: longEntryID))

    // When a legacy directory already exists on disk, keep using it so saves are preserved.
    let legacyName = String(repeating: "a", count: 140)
    let legacyURL = temp
        .appendingPathComponent("AdvRun Data", isDirectory: true)
        .appendingPathComponent(legacyName, isDirectory: true)
    try fileManager.createDirectory(at: legacyURL, withIntermediateDirectories: true)
    let resolvedLegacy = AdvRunCommandBuilder.defaultDataDirectory(containerURL: temp, entryID: legacyName)
    #expect(resolvedLegacy.lastPathComponent == legacyName)
}
