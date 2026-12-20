//
//  RuntimeAndLinuxBridgeTests.swift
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
import WhiskyMetadata
#if os(Linux)
import Glibc
#elseif os(macOS)
import Darwin
#endif

@MainActor
private final class PortableTestDriver: LibraryRuntimeDriver {
    var snapshot = LibraryRuntimeDriverSnapshot()
    private var continuation: AsyncStream<LibraryRuntimeDriverEvent>.Continuation?
    var startedRequests: [LibraryLaunchRequest] = []
    var stoppedEntries: [String] = []

    func events() -> AsyncStream<LibraryRuntimeDriverEvent> {
        AsyncStream { continuation in
            self.continuation = continuation
            continuation.yield(.changed(self.snapshot))
        }
    }

    func capabilities(for entry: LibraryEntry) -> LibraryRuntimeCapabilities {
        [.launch, .cancelLaunch, .stop, .terminal]
    }

    func retainContainers(_ urls: Set<URL>) {}
    func configure(entries: [LibraryEntry], containerURL: URL) async {}

    func launchProgram(
        _ request: LibraryLaunchRequest,
        onStarted: @escaping @MainActor () -> Void
    ) async -> LaunchResult {
        onStarted()
        return .launchedSuccessfully(programName: request.entry.name)
    }

    func programDidStart(_ request: LibraryLaunchRequest) {
        startedRequests.append(request)
        snapshot.revision &+= 1
        snapshot.observation.runningEntryIDs.insert(request.entry.id)
        continuation?.yield(.changed(snapshot))
    }

    func launchSteam(_ entry: LibraryEntry) {}
    func cancelSteamLaunch(_ entry: LibraryEntry) {}

    func stop(_ entry: LibraryEntry) async {
        stoppedEntries.append(entry.id)
        snapshot.revision &+= 1
        snapshot.observation.runningEntryIDs.remove(entry.id)
        snapshot.observation.endedEntryIDs = [entry.id]
        continuation?.yield(.changed(snapshot))
    }

    func stopTracking() {}
}

@MainActor
private final class TestClipboard: ClipboardAccess {
    var value = ClipboardSnapshot(kind: .text, sizeBytes: 64_000, textPreview: "secret", version: "v1")
    func snapshot() -> ClipboardSnapshot {
        value
    }

    func clear(ifMatches snapshot: ClipboardSnapshot) -> Bool {
        guard value.version == snapshot.version else { return false }
        value = .init(kind: .empty, sizeBytes: 0, version: "v2")
        return true
    }
}

@Suite("Portable runtime, folders and Linux bridge services")
struct RuntimeAndLinuxBridgeTests {
    @Test @MainActor func portableRuntimeServiceDrivesLaunchInteractionAndEvents() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-rt-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let container = root.appendingPathComponent("Bottle")
        let executable = container.appendingPathComponent("drive_c/Game/play.exe")
        try FileManager.default.createDirectory(
            at: executable.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data([0x4D, 0x5A]).write(to: executable)
        let metadata: [String: Any] = [
            "info": ["name": "Portable", "pins": [], "blocklist": []],
            "cleanupConfig": ["clipboardPolicy": "warn", "clipboardThreshold": 1_024]
        ]
        try PropertyListSerialization.data(fromPropertyList: metadata, format: .xml, options: 0)
            .write(to: container.appendingPathComponent("Metadata.plist"))

        let workspace = ApplicationWorkspace(containers: [container])
        let driver = PortableTestDriver()
        let clipboard = TestClipboard()
        let runtime = RuntimeService(driver: driver, clipboard: { clipboard })
        let service = ApplicationService(workspace: workspace, runtime: runtime)

        _ = try await service.call("programs.pin", params: [
            "container": .string(container.path),
            "executable": .string(executable.path),
            "name": .string("Play"),
            "pinned": .bool(true)
        ])
        let configured = try await service.call("runtime.configure", params: ["container": .string(container.path)])
        let entryID = try #require(configured.object?["entries"]?.arrayValues?.first?.object?["id"]?.string)

        let prompt = try await service.call("runtime.launch", params: [
            "container": .string(container.path),
            "entryID": .string(entryID)
        ])
        #expect(prompt.object?["accepted"] == .bool(false))
        let token = try #require(prompt.object?["interaction"]?.object?["token"]?.string)

        let launched = try await service.call("runtime.launch", params: [
            "container": .string(container.path),
            "entryID": .string(entryID),
            "interactionToken": .string(token),
            "clipboardDecision": .string("clear")
        ])
        #expect(launched.object?["accepted"] == .bool(true))
        #expect(clipboard.value.kind == .empty)

        for _ in 0 ..< 50 where driver.startedRequests.isEmpty {
            await Task.yield()
        }
        #expect(driver.startedRequests.count == 1)

        let events = try await service.call("runtime.events", params: ["after": .string("0")])
        #expect(events.object?["resyncRequired"] == .bool(false))
        let stopped = try await service.call("runtime.stop", params: [
            "container": .string(container.path),
            "entryID": .string(entryID)
        ])
        #expect(stopped.object?["accepted"] == .bool(true))
        #expect(driver.stoppedEntries == [entryID])
        await service.shutdown()
    }

    // swiftlint:disable:next function_body_length
    @Test @MainActor func runtimeServiceOnEntriesEndedFiresOnStopAndLaunchFailure() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-rt-ended-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let container = root.appendingPathComponent("Bottle")
        let executable = container.appendingPathComponent("drive_c/Game/play.exe")
        try FileManager.default.createDirectory(
            at: executable.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data([0x4D, 0x5A]).write(to: executable)
        let metadata: [String: Any] = ["info": ["name": "Portable", "pins": [], "blocklist": []]]
        try PropertyListSerialization.data(fromPropertyList: metadata, format: .xml, options: 0)
            .write(to: container.appendingPathComponent("Metadata.plist"))

        @MainActor
        final class EndingDriver: LibraryRuntimeDriver {
            var snapshot = LibraryRuntimeDriverSnapshot()
            private var continuation: AsyncStream<LibraryRuntimeDriverEvent>.Continuation?
            var failNextLaunch = false

            func events() -> AsyncStream<LibraryRuntimeDriverEvent> {
                AsyncStream { continuation in
                    self.continuation = continuation
                    continuation.yield(.changed(self.snapshot))
                }
            }

            func capabilities(for entry: LibraryEntry) -> LibraryRuntimeCapabilities {
                [.launch, .cancelLaunch, .stop]
            }

            func retainContainers(_ urls: Set<URL>) {}
            func configure(entries: [LibraryEntry], containerURL: URL) async {}

            func launchProgram(
                _ request: LibraryLaunchRequest,
                onStarted: @escaping @MainActor () -> Void
            ) async -> LaunchResult {
                if failNextLaunch {
                    return .launchFailed(programName: request.entry.name, errorDescription: "boom")
                }
                onStarted()
                return .launchedSuccessfully(programName: request.entry.name)
            }

            func programDidStart(_ request: LibraryLaunchRequest) {
                snapshot.revision &+= 1
                snapshot.observation.runningEntryIDs.insert(request.entry.id)
                continuation?.yield(.changed(snapshot))
            }

            func launchSteam(_ entry: LibraryEntry) {}
            func cancelSteamLaunch(_ entry: LibraryEntry) {}

            func stop(_ entry: LibraryEntry) async {
                snapshot.revision &+= 1
                snapshot.observation.runningEntryIDs.remove(entry.id)
                snapshot.observation.endedEntryIDs = [entry.id]
                continuation?.yield(.changed(snapshot))
            }

            func stopTracking() {}
        }

        @MainActor
        final class RecordingNativeServices: NativeApplicationServices {
            var methods: [String] { [] }
            var capabilities: [String] { [] }
            var endedCalls: [(Set<String>, Bool)] = []
            func call(
                _ method: String,
                params: [String: JSONValue],
                workspace: ApplicationWorkspace
            ) async throws -> JSONValue { .null }
            func configurationChanged(
                _ field: ConfigurationField,
                value: ConfigurationValue,
                values: [String: ConfigurationValue],
                container: URL
            ) async throws {}
            func shutdown(applyExitPolicy: Bool) async {}
            func handleRuntimeEntriesEnded(_ entryIDs: Set<String>, stoppedCapture: Bool) {
                endedCalls.append((entryIDs, stoppedCapture))
            }
        }

        let workspace = ApplicationWorkspace(containers: [container])
        let driver = EndingDriver()
        let runtime = RuntimeService(driver: driver)
        let native = RecordingNativeServices()
        let service = ApplicationService(workspace: workspace, native: native, runtime: runtime)

        var endedEvents: [[(id: String, bottleURL: URL)]] = []
        let previousHandler = runtime.onEntriesEnded
        runtime.onEntriesEnded = { entries in
            endedEvents.append(entries)
            previousHandler?(entries)
        }

        _ = try await service.call("programs.pin", params: [
            "container": .string(container.path),
            "executable": .string(executable.path),
            "name": .string("Play"),
            "pinned": .bool(true)
        ])
        let configured = try await service.call("runtime.configure", params: ["container": .string(container.path)])
        let entryID = try #require(configured.object?["entries"]?.arrayValues?.first?.object?["id"]?.string)

        // Running -> idle notifies onEntriesEnded and native.handleRuntimeEntriesEnded
        _ = try await service.call("runtime.launch", params: [
            "container": .string(container.path),
            "entryID": .string(entryID)
        ])
        for _ in 0 ..< 50 where driver.snapshot.observation.runningEntryIDs.isEmpty {
            await Task.yield()
        }
        #expect(driver.snapshot.observation.runningEntryIDs.contains(entryID))

        _ = try await service.call("runtime.stop", params: [
            "container": .string(container.path),
            "entryID": .string(entryID)
        ])
        for _ in 0 ..< 50 where endedEvents.isEmpty {
            await Task.yield()
        }
        #expect(endedEvents.last?.map(\.id) == [entryID])
        #expect(endedEvents.last?.map(\.bottleURL.standardizedFileURL) == [container.standardizedFileURL])
        #expect(native.endedCalls.contains { $0.0 == [entryID] && !$0.1 })

        // Launch failure also notifies onEntriesEnded
        let countBeforeFailure = endedEvents.count
        driver.failNextLaunch = true
        _ = try await service.call("runtime.launch", params: [
            "container": .string(container.path),
            "entryID": .string(entryID)
        ])
        for _ in 0 ..< 50 where endedEvents.count == countBeforeFailure {
            await Task.yield()
        }
        #expect(endedEvents.count > countBeforeFailure)
        #expect(endedEvents.last?.map(\.id) == [entryID])

        await service.shutdown()
    }

    @Test @MainActor func helperCompositionAdvertisesRuntimeAndSnapshotsWithoutAGame() async throws {
        let runtime = RuntimeService(driver: UnavailableLibraryRuntimeDriver())
        let service = ApplicationService(workspace: ApplicationWorkspace(containers: []), runtime: runtime)

        let describe = await service.respond(.init(id: "1", method: "bridge.describe"))
        let methods = try #require(describe.result?.object?["methods"]?.arrayValues?
            .compactMap { $0.string })
        for method in RuntimeService.methods {
            #expect(methods.contains(method))
        }
        let capabilities = try #require(describe.result?.object?["capabilities"]?.arrayValues?
            .compactMap { $0.string })
        for capability in RuntimeService.capabilities {
            #expect(capabilities.contains(capability))
        }

        let snapshot = await service.respond(.init(id: "2", method: "runtime.snapshot"))
        #expect(snapshot.error == nil)
        #expect(snapshot.result?.object?["sequence"] == .string("0"))
        #expect(snapshot.result?.object?["entries"]?.arrayValues?.isEmpty == true)
        #expect(snapshot.result?.object?["queryFailures"]?.object?.isEmpty == true)

        let events = await service.respond(.init(id: "3", method: "runtime.events", params: [
            "after": .string("0")
        ]))
        #expect(events.error == nil)
        #expect(events.result?.object?["events"]?.arrayValues?.isEmpty == true)
        #expect(events.result?.object?["resyncRequired"] == .bool(false))
        #expect(events.result?.object?["snapshot"]?.object?["sequence"] == .string("0"))
        await service.shutdown()
    }

    @Test @MainActor func archiveRegistrationIsAcknowledgedIdempotentAndNeverReplacesAnExistingChoice() async throws {
        let parent = FileManager.default.temporaryDirectory.resolvingSymlinksInPath()
        let root = parent.appendingPathComponent("maltoria-archive-install-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let container = root.appendingPathComponent("Bottle")
        let folder = root.appendingPathComponent("Library/Constructed game")
        let selected = folder.appendingPathComponent("bin/game.exe")
        let alternate = folder.appendingPathComponent("bin/alternate.exe")
        let outside = root.appendingPathComponent("outside.exe")
        try FileManager.default.createDirectory(at: container, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: selected.deletingLastPathComponent(), withIntermediateDirectories: true)
        for path in [selected, alternate, outside] {
            try Data([0x4D, 0x5A]).write(to: path)
        }
        let service = ApplicationService(workspace: ApplicationWorkspace(containers: [container]))
        func params(_ exe: URL) throws -> [String: JSONValue] {
            try archiveInstallParams(bottle: container, game: folder, entry: exe)
        }
        var migrated = try params(selected)
        migrated["migrationProfile"] = .object([
            "title": .string("Migrated title"), "rating": .integer(9), "playTime": .integer(420),
            "playStatus": .string("on_hold"), "lastPlayed": .integer(1_741_200_000),
            "dailyPlayTime": .object(["2025-03-05": .number(420)]),
            "metadata": .object(["notes": .string("Chapter 2")]),
            "tags": .array([.string("VN")]), "hidden": .bool(false)
        ])
        let outsideReply = try? await service.call("folders.installArchive", params: params(outside))
        #expect(outsideReply == nil)
        for _ in 0..<2 {
            let reply = try await service.call("folders.installArchive", params: migrated)
            #expect(reply.object?["assignedFolders"]?.arrayValues == [.string(folder.path)])
            #expect(reply.object?["executables"]?.object?[folder.path] == .string(selected.path))
        }
        let entry = LibraryEntry(id: "fixture", name: "Fixture", iconURL: selected, bottleURL: container,
                                 source: .folder, launch: .program(folder))
        let record = try GameMetadataRecord.decode(Data(contentsOf: LibraryStorageLayout.metadata(for: entry)))
        #expect(record.manualTitle == "Migrated title")
        #expect(record.manualNotes == "Chapter 2")
        let activityURL = LibraryStorageLayout.activity(for: entry)
        var activity = try JSONDecoder().decode(GameActivity.self, from: Data(contentsOf: activityURL))
        #expect(activity.rating == 9 && activity.playTime == 420 && activity.playStatus == .onHold)
        #expect(activity.lastPlayed?.timeIntervalSince1970 == 1_741_200_000)
        #expect(try LibraryTags.load(bottleURL: container).tags(for: entry) == ["VN"])
        activity.rating = 5
        try JSONEncoder().encode(activity).write(to: activityURL)
        _ = try await service.call("folders.installArchive", params: migrated)
        #expect(try JSONDecoder().decode(GameActivity.self, from: Data(contentsOf: activityURL)).rating == 5)
        let replacement = try? await service.call("folders.installArchive", params: params(alternate))
        #expect(replacement == nil)
        let read = try await service.call("folders.read", params: ["container": .string(container.path)])
        #expect(read.object?["executables"]?.object?[folder.path] == .string(selected.path))
        await service.shutdown()
    }

    @Test @MainActor func archiveRegistrationHonoursLegacyAbsoluteKeysInsideABottle() async throws {
        let root = FileManager.default.temporaryDirectory.resolvingSymlinksInPath()
            .appendingPathComponent("maltoria-archive-key-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let bottle = root.appendingPathComponent("Bottle")
        let folder = bottle.appendingPathComponent("drive_c/Games/Adventure")
        let exe = folder.appendingPathComponent("Game.exe")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data([0x4D, 0x5A]).write(to: exe)
        let service = ApplicationService(workspace: ApplicationWorkspace(containers: [bottle]))
        let params = try archiveInstallParams(bottle: bottle, game: folder, entry: exe)
        var state = FolderGameLibrary()
        state.excludedFolders = [folder.path]
        try state.save(bottleURL: bottle)
        let blockedExcluded = try? await service.call("folders.installArchive", params: params)
        #expect(blockedExcluded == nil)
        state.excludedFolders = []
        state.roots = [folder.path]
        try state.save(bottleURL: bottle)
        let blockedRoot = try? await service.call("folders.installArchive", params: params)
        #expect(blockedRoot == nil)
        state.roots = []
        state.assignedFolders = [folder.path]
        state.executables = [folder.path: exe.path]
        try state.save(bottleURL: bottle)
        _ = try await service.call("folders.installArchive", params: params)
        let reread = try FolderGameLibrary.load(bottleURL: bottle)
        #expect(reread.assignedFolders == [folder.path])
        #expect(reread.executables == [folder.path: exe.path])
        await service.shutdown()
    }

    @Test @MainActor func foldersBridgeMethodsManageRootsAssignmentsExclusionsAndExecutables() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-folders-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let container = root.appendingPathComponent("Bottle")
        let gamesRoot = container.appendingPathComponent("drive_c/Games")
        let gameFolder = gamesRoot.appendingPathComponent("Touhou")
        let exe = gameFolder.appendingPathComponent("TH06.EXE")
        try FileManager.default.createDirectory(at: gameFolder, withIntermediateDirectories: true)
        try Data([0x4D, 0x5A]).write(to: exe)

        let service = ApplicationService(workspace: ApplicationWorkspace(containers: [container]))
        let added = try await service.call("folders.addRoot", params: [
            "container": .string(container.path),
            "path": .string(gamesRoot.path)
        ])
        #expect(added.object?["roots"]?.arrayValues == [.string(gamesRoot.path)])

        let assigned = try await service.call("folders.assign", params: [
            "container": .string(container.path),
            "path": .string(gameFolder.path),
            "assigned": .bool(true)
        ])
        #expect(assigned.object?["assignedFolders"]?.arrayValues == [.string(gameFolder.path)])

        let bound = try await service.call("folders.executable", params: [
            "container": .string(container.path),
            "path": .string(gameFolder.path),
            "executable": .string(exe.path)
        ])
        #expect(bound.object?["executables"]?.object?[gameFolder.path] == .string(exe.path))

        let entries = try await service.call("library.entries", params: ["container": .string(container.path)])
        #expect(entries.arrayValues?.first?.object?["icon"] == .string(exe.path))
        #expect(entries.arrayValues?.first?.object?["folder"] == .string(gameFolder.path))

        let candidatesFromFile = try await service.call("folders.candidates", params: [
            "container": .string(container.path),
            "path": .string(exe.path)
        ])
        #expect(candidatesFromFile.object?["folder"] == .string(gameFolder.path))

        let excluded = try await service.call("folders.exclude", params: [
            "container": .string(container.path),
            "path": .string(gameFolder.path),
            "excluded": .bool(true)
        ])
        #expect(excluded.object?["excludedFolders"]?.arrayValues == [.string(gameFolder.path)])

        let other = gamesRoot.appendingPathComponent("Second")
        let batch: [String: JSONValue] = [
            "container": .string(container.path),
            "paths": .array([.string(gameFolder.path), .string(other.path)]),
            "excluded": .bool(true)
        ]
        let blocked = try await service.call("folders.exclude", params: batch)
        #expect(blocked.object?["excludedFolders"]?.arrayValues?.count == 2)
        for _ in 0..<2 {
            let refreshed = try await service.call("library.entries", params: ["container": .string(container.path)])
            #expect(refreshed.arrayValues?.contains { $0.object?["folder"] == .string(gameFolder.path) } == false)
        }
        #expect(FileManager.default.fileExists(atPath: exe.path))
        var clear = batch
        clear["excluded"] = .bool(false)
        let unblocked = try await service.call("folders.exclude", params: clear)
        #expect(unblocked.object?["excludedFolders"]?.arrayValues?.isEmpty == true)
        let restored = try await service.call("library.entries", params: ["container": .string(container.path)])
        #expect(restored.arrayValues?.contains { $0.object?["folder"] == .string(gameFolder.path) } == true)
        _ = try await service.call("folders.exclude", params: batch)

        var visibility = LibraryVisibility()
        visibility.hiddenIdentities.insert("program:drive_c/Games/Touhou")
        try visibility.save(bottleURL: container)

        // Re-adding a root clears exclusions and hidden entries under it, as
        // the SwiftUI folder sheet does.
        let addedAgain = try await service.call("folders.addRoot", params: [
            "container": .string(container.path),
            "path": .string(gamesRoot.path)
        ])
        #expect(addedAgain.object?["excludedFolders"]?.arrayValues?.isEmpty == true)
        #expect(try LibraryVisibility.load(bottleURL: container).hiddenIdentities.isEmpty)

        let automatic = try await service.call("folders.automaticMetadata", params: [
            "container": .string(container.path),
            "enabled": .bool(false)
        ])
        #expect(automatic.object?["automaticMetadata"] == .bool(false))

        let hiddenPinned = try await service.call("folders.visibility", params: [
            "container": .string(container.path),
            "included": .bool(false)
        ])
        #expect(hiddenPinned.object?["includePinnedAndSteam"] == .bool(false))
        #expect(try LibraryVisibility.load(bottleURL: container).includePinnedAndSteam == false)

        let secondRoot = container.appendingPathComponent("drive_c/More")
        try FileManager.default.createDirectory(at: secondRoot, withIntermediateDirectories: true)
        let addedMany = try await service.call("folders.addRoots", params: [
            "container": .string(container.path),
            "paths": .array([.string(gamesRoot.path), .string(secondRoot.path)])
        ])
        #expect(addedMany.object?["roots"]?.arrayValues == [
            .string(gamesRoot.path), .string(secondRoot.path)
        ])
    }

    @Test @MainActor func linuxApplicationServicesAndSchemaPlatformFilter() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-linux-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let container = root.appendingPathComponent("Bottle")
        let bin = root.appendingPathComponent("bin")
        try FileManager.default.createDirectory(at: container, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
        let fakeWine = bin.appendingPathComponent("wine")
        try Data("#!/bin/sh\n".utf8).write(to: fakeWine)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: fakeWine.path)
        let file = container.appendingPathComponent("readme.txt")
        try Data("ok".utf8).write(to: file)

        let opened = LockBox<URL?>()
        let linux = LinuxApplicationServices(searchPaths: [bin]) { url in
            opened.set(url)
        }
        let service = ApplicationService(workspace: ApplicationWorkspace(containers: [container]), native: linux)
        let resources = try await service.call("system.resources", params: [:])
        #expect(resources.object?["tools"]?.object?["wine"] == .string(fakeWine.path))

        _ = try await service.call("system.reveal", params: [
            "container": .string(container.path),
            "path": .string(file.path)
        ])
        #expect(opened.get()?.path == container.path)

        let schema = try await service.call("configuration.schema", params: ["platform": .string("linux")])
        let ids = Set((schema.arrayValues ?? []).compactMap { $0.object?["id"]?.string })
        #expect(!ids.contains("metalFX"))
        #expect(ids.contains("dxvkAsync"))
    }

    @Test func procStatStartTimeAndProcessIdentityProvider() {
        let stat = "4242 (game (final) v2.exe) S 1 4242 4242 0 -1 4194304 100 0 0 0 10 5 0 0 20 0 4 0 987654321 1234"
        #expect(LinuxProcStatParser.startTime(from: stat) == 987_654_321)
        let provider = HostProcessIdentityProvider()
        let current = provider.currentProcess
        #expect(current.pid > 0)
        #expect(provider.isAlive(current))
        #expect(!provider.isAlive(HostProcessIdentity(pid: -1, birth: 1)))
    }

    @Test func linuxWineHostInspectsELFAndBinfmtAndLocale() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-elf-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let runtime = root.appendingPathComponent("wine")
        let bin = runtime.appendingPathComponent("bin")
        let binfmtDir = root.appendingPathComponent("binfmt")
        try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: binfmtDir, withIntermediateDirectories: true)

        var x64Header = Data(repeating: 0, count: 20)
        x64Header[0] = 0x7F
        x64Header[1] = 0x45
        x64Header[2] = 0x4C
        x64Header[3] = 0x46
        x64Header[4] = 2 // 64-bit
        x64Header[5] = 1 // little-endian
        x64Header[6] = 1
        x64Header[16] = 0x02 // ET_EXEC
        x64Header[18] = 0x3E // EM_X86_64
        let wineBin = bin.appendingPathComponent("wine")
        let serverBin = bin.appendingPathComponent("wineserver")
        try x64Header.write(to: wineBin)
        try x64Header.write(to: serverBin)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: wineBin.path)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: serverBin.path)

        let fakeBox64 = root.appendingPathComponent("box64")
        try Data("#!/bin/sh\n".utf8).write(to: fakeBox64)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: fakeBox64.path)

        let host = try #require(LinuxWineHost(
            runtimeURL: runtime,
            environment: ["WHISKY_WINE_EMULATOR": fakeBox64.path]
        ))
        #expect(host.architecture == "x86_64")
        #expect(host.translation == .emulator(fakeBox64))
        #expect(host.canExecute)

        var armHeader = x64Header
        armHeader[18] = 0xB7 // EM_AARCH64
        let rosettaEntry = """
        enabled
        interpreter /run/rosetta/rosetta
        flags: POCF
        offset 0
        magic 7f454c4602010100000000000000000002003e00
        mask fffffffffffefe00fffffffffffffffffeffffff
        """
        try Data(rosettaEntry.utf8).write(to: binfmtDir.appendingPathComponent("rosetta"))
        #expect(LinuxWineHost.binfmtHandler(for: [UInt8](x64Header), directory: binfmtDir) == "rosetta")
        #expect(LinuxWineHost.binfmtHandler(for: [UInt8](armHeader), directory: binfmtDir) == nil)

        var env = ["LANG": "not_A_Real_Locale.GB2312"]
        LinuxWineHost.applyUsableLocale(to: &env)
        #expect(env["LC_ALL"]?.uppercased().contains("UTF") == true || env["LC_ALL"] == "C.UTF-8")
    }

    @Test func linuxLaunchConfigurationComposesSettingsOverridesAndProgramOptions() {
        let composed = LinuxLaunchConfiguration.compose(
            values: [
                "enhancedSync": .text("esync"),
                "graphicsBackend": .text("dxvk"),
                "dxvkAsync": .boolean(true),
                "dxvkHud": .text("fps"),
                "controllerCompatibilityMode": .boolean(true),
                "disableHIDAPI": .boolean(true)
            ],
            bottleEnvironment: ["BOTTLE_VAR": "from-bottle"],
            bottleDLLOverrides: [("dinput8", "n,b")],
            program: [
                "arguments": "--windowed \"--title=Hello World\"",
                "environment": ["PROGRAM_VAR": "from-program", "LANG": "C.UTF-8"],
                "overrides": [
                    "dllOverrides": [
                        ["dllName": "winmm", "mode": "n,b"]
                    ]
                ]
            ]
        )
        #expect(composed.environment["WINEESYNC"] == "1")
        #expect(composed.environment["DXVK_ASYNC"] == "1")
        #expect(composed.environment["DXVK_HUD"] == "fps")
        #expect(composed.environment["SDL_JOYSTICK_HIDAPI"] == "0")
        #expect(composed.environment["SDL_GAMECONTROLLER_USE_BUTTON_LABELS"] == "0")
        #expect(composed.environment["WINEDLLOVERRIDES"]?.contains("d3d11=n,b") == true)
        #expect(composed.environment["WINEDLLOVERRIDES"]?.contains("dinput8=n,b") == true)
        #expect(composed.environment["WINEDLLOVERRIDES"]?.contains("winmm=n,b") == true)
        #expect(composed.environment["BOTTLE_VAR"] == "from-bottle")
        #expect(composed.environment["PROGRAM_VAR"] == "from-program")
        #expect(composed.environment["LC_ALL"] == "C.UTF-8")
        #expect(composed.arguments == ["--windowed", "--title=Hello World"])
    }

    @Test @MainActor func linuxTasklistParserAndWinetricksServiceWork() async throws {
        let csv = """
        "services.exe","48","Console","0","12,345 K"
        " explorer.exe ","76","Console","0","24,000 K"
        "tasklist.exe","104","Console","0","8,000 K"
        "game, edition.exe","220","Console","0","120,000 K"
        """
        let parsed = LinuxWineProcessHost.parseTasklist(csv)
        #expect(parsed == [
            .init(pid: 48, name: "services.exe", memory: "12,345 K", kind: "service", source: "untracked"),
            .init(pid: 76, name: "explorer.exe", memory: "24,000 K", kind: "system", source: "untracked"),
            .init(pid: 220, name: "game, edition.exe", memory: "120,000 K", kind: "app", source: "untracked")
        ])

        let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-wt-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try Data("vcrun2022\ncjkfonts\n# comment\nvcrun2022\n".utf8)
            .write(to: root.appendingPathComponent("winetricks.log"))

        let workspace = ApplicationWorkspace(containers: [root])
        let service = LinuxWinetricksService()
        let catalog = try await service.call("winetricks.catalog", params: [:], workspace: workspace)
        #expect(catalog.object?["categories"]?.arrayValues?.isEmpty == false)
        let installed = try await service.call(
            "winetricks.installed",
            params: ["container": .string(root.path)],
            workspace: workspace
        )
        let verbs = installed.object?["verbs"]?.arrayValues?.compactMap(\.string) ?? []
        #expect(verbs.contains("cjkfonts"))
        #expect(verbs.contains("vcrun2022"))
    }
}

private final class LockBox<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value
    init(_ value: Value = nil) where Value: ExpressibleByNilLiteral {
        self.value = value
    }

    func set(_ newValue: Value) {
        lock.lock()
        value = newValue
        lock.unlock()
    }

    func get() -> Value {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

private extension JSONValue {
    var arrayValues: [Self]? {
        if case let .array(values) = self {
            values
        } else {
            nil
        }
    }
}


private func archiveDirectoryNode(_ path: URL) throws -> JSONValue {
    let attrs = try FileManager.default.attributesOfItem(atPath: path.path)
    let device = try #require(attrs[.systemNumber] as? NSNumber)
    let inode = try #require(attrs[.systemFileNumber] as? NSNumber)
    return .array([.string(device.stringValue), .string(inode.stringValue)])
}

@Test @MainActor func archiveRegistrationPreservesApprovedBottleAfterRename() throws {
    let manager = FileManager.default
    let base = manager.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("approved-bottle-" + UUID().uuidString)
    defer { try? manager.removeItem(at: base) }
    let bottle = base.appendingPathComponent("Bottle")
    let original = base.appendingPathComponent("Original")
    let game = base.appendingPathComponent("Library/Installed")
    try manager.createDirectory(at: bottle, withIntermediateDirectories: true)
    let held = try ArchiveRegistrationRoot(bottle, expected: archiveDirectoryNode(bottle))
    try manager.moveItem(at: bottle, to: original)
    try manager.createDirectory(at: bottle, withIntermediateDirectories: true)
    let sentinel = bottle.appendingPathComponent("Keep.txt")
    try Data("untouched".utf8).write(to: sentinel)
    try held.withLock("Folder Games.json.lock") {
        var folders = try held.load("Folder Games.json", fallback: FolderGameLibrary())
        folders.assignedFolders.append(game.path)
        try held.save(folders, as: "Folder Games.json")
    }
    let entry = LibraryEntry(id: "fixture", name: "Fixture", iconURL: game.appendingPathComponent("Game.exe"),
                             bottleURL: bottle, source: .folder, launch: .program(game))
    let profile = try ArchiveProfile.read(.object([
        "title": .string("Imported title"), "tags": .array([.string("VN")]),
        "hidden": .bool(true), "dailyPlayTime": .object([:])
    ]))
    try profile.restore(for: entry, in: held)
    try profile.restore(for: entry, in: held)
    #expect(try manager.contentsOfDirectory(atPath: bottle.path) == ["Keep.txt"])
    #expect(try Data(contentsOf: sentinel) == Data("untouched".utf8))
    #expect(try FolderGameLibrary.load(bottleURL: original).assignedFolders == [game.path])
    #expect(try LibraryTags.load(bottleURL: original).tags(for: entry) == ["VN"])
    #expect(try LibraryVisibility.load(bottleURL: original).isHidden(entry))
    #expect(throws: (any Error).self) { try held.checkVisible(at: bottle) }
}


private func archiveInstallParams(bottle: URL, game: URL, entry: URL) throws -> [String: JSONValue] {
    var info = stat()
    guard lstat(entry.path, &info) == 0 else { throw CocoaError(.fileReadNoSuchFile) }
    #if os(macOS)
    let modified = info.st_mtimespec, changed = info.st_ctimespec
    #else
    let modified = info.st_mtim, changed = info.st_ctim
    #endif
    return [
        "container": .string(bottle.path), "path": .string(game.path), "executable": .string(entry.path),
        "containerNode": try archiveDirectoryNode(bottle),
        "libraryNode": try archiveDirectoryNode(game.deletingLastPathComponent()),
        "gameNode": try archiveDirectoryNode(game),
        "entryNode": .array([.string(String(UInt64(truncatingIfNeeded: info.st_dev))), .string(String(info.st_ino))]),
        "entryStamp": .array([String(info.st_size), String(modified.tv_sec), String(modified.tv_nsec),
                             String(changed.tv_sec), String(changed.tv_nsec)].map(JSONValue.string))
    ]
}

@Test @MainActor func archiveRegistrationRejectsChangedVerifiedTargets() async throws {
    let fm = FileManager.default
    let root = fm.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("approved-targets-" + UUID().uuidString)
    defer { try? fm.removeItem(at: root) }
    let bottle = root.appendingPathComponent("Bottle")
    let game = root.appendingPathComponent("Library/Installed")
    let entry = game.appendingPathComponent("Game.exe")
    try fm.createDirectory(at: bottle, withIntermediateDirectories: true)
    try fm.createDirectory(at: game, withIntermediateDirectories: true)
    try Data("MZ-original".utf8).write(to: entry)
    let service = ApplicationService(workspace: ApplicationWorkspace(containers: [bottle]))
    let verified = try archiveInstallParams(bottle: bottle, game: game, entry: entry)
    try Data("MZ-local edit".utf8).write(to: entry)
    let edited = try? await service.call("folders.installArchive", params: verified)
    #expect(edited == nil)
    let editedVerified = try archiveInstallParams(bottle: bottle, game: game, entry: entry)
    let retained = game.deletingLastPathComponent().appendingPathComponent("Retained")
    try fm.moveItem(at: game, to: retained)
    try fm.createDirectory(at: game, withIntermediateDirectories: true)
    try Data("MZ-local edit".utf8).write(to: entry)
    // Even if the newly opened executable is legitimate, it belongs to a
    // different physical game directory than the transaction had approved.
    var replacement = try archiveInstallParams(bottle: bottle, game: game, entry: entry)
    replacement["gameNode"] = editedVerified["gameNode"]
    let changedDirectory = try? await service.call("folders.installArchive", params: replacement)
    #expect(changedDirectory == nil)
    #expect(try fm.contentsOfDirectory(atPath: bottle.path).isEmpty)
    #expect(try Data(contentsOf: retained.appendingPathComponent("Game.exe")) == Data("MZ-local edit".utf8))
    await service.shutdown()
}

@Test @MainActor func archiveRemovalUnregistersOnlyTheAttestedStagedEntry() async throws {
    let fm = FileManager.default
    let root = fm.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("remove-archive-" + UUID().uuidString)
    defer { try? fm.removeItem(at: root) }
    let bottle = root.appendingPathComponent("Bottle")
    let library = root.appendingPathComponent("Library")
    let game = library.appendingPathComponent("Installed")
    let keep = library.appendingPathComponent("Independent")
    let entry = game.appendingPathComponent("Game.exe")
    for folder in [bottle, game, keep] { try fm.createDirectory(at: folder, withIntermediateDirectories: true) }
    try Data("MZ-fixture".utf8).write(to: entry)
    try Data("own unrelated data".utf8).write(to: keep.appendingPathComponent("keep.dat"))
    let service = ApplicationService(workspace: ApplicationWorkspace(containers: [bottle]))
    let work = UUID().uuidString.lowercased(), install = UUID().uuidString.lowercased()
    let attempt = UUID().uuidString.lowercased(), proof = String(repeating: "a", count: 64)
    let recovery = library.appendingPathComponent(".maltoria-archive-recovery-" + attempt)
    let recoveredGame = recovery.appendingPathComponent("Recovered game")
    let provenance = JSONValue.object(["work": .string(work), "install": .string(install), "proof": .string(proof)])
    var params = try archiveInstallParams(bottle: bottle, game: game, entry: entry)
    params["cloudProvenance"] = provenance
    let registered = try await service.call("folders.installArchive", params: params)
    let expected = FolderGameLibrary.entryID(forKey: FolderGameLibrary.key(for: game, bottleURL: bottle), bottleURL: bottle)
    guard case let .object(ack) = registered else { throw CocoaError(.fileReadCorruptFile) }
    #expect(ack["registeredEntryID"]?.string == expected)
    _ = try await service.call("folders.assign", params: ["container": .string(bottle.path), "path": .string(keep.path)])
    try fm.createDirectory(at: recovery, withIntermediateDirectories: true)
    try fm.moveItem(at: game, to: recoveredGame)
    let journal = try JSONSerialization.data(withJSONObject: [
        "version": 1, "attempt": attempt, "owner": [
            "work": work, "transaction": install, "entry_id": expected, "proof": proof,
            "container": bottle.path, "library": library.path, "directory": game.path
        ] as [String: Any]
    ])
    try journal.write(to: bottle.appendingPathComponent(".maltoria-archive-removal-pending"))
    try journal.write(to: recovery.appendingPathComponent("pending.json"))
    params["attempt"] = .string(attempt)
    params["entryID"] = .string(expected)
    params["recoveryNode"] = try archiveDirectoryNode(recovery)
    let result = try await service.call("folders.removeOwnedArchive", params: params)
    let expectedResult = JSONValue.object(["outcome": .string("removed"), "attempt": .string(attempt)])
    #expect(result == expectedResult)
    let retry = try await service.call("folders.removeOwnedArchive", params: params)
    #expect(retry == expectedResult)
    #expect(try FolderGameLibrary.load(bottleURL: bottle).assignedFolders == [keep.path])
    #expect(try Data(contentsOf: recoveredGame.appendingPathComponent("Game.exe")) == Data("MZ-fixture".utf8))
    #expect(try Data(contentsOf: keep.appendingPathComponent("keep.dat")) == Data("own unrelated data".utf8))
    await service.shutdown()
}

@Test @MainActor func archiveRegistrationReinstallAndLateCoverThroughAlias() async throws {
    let fm = FileManager.default
    let root = try #require(ApplicationWorkspace.physicalDirectory(fm.temporaryDirectory))
        .appendingPathComponent(UUID().uuidString)
    defer { try? fm.removeItem(at: root) }
    let bottle = root.appendingPathComponent("physical/Bottle")
    let alias = root.appendingPathComponent("alias")
    let game = root.appendingPathComponent("Library/Game")
    let executable = game.appendingPathComponent("Start.exe")
    for folder in [bottle, game] { try fm.createDirectory(at: folder, withIntermediateDirectories: true) }
    try fm.createSymbolicLink(at: alias, withDestinationURL: bottle.deletingLastPathComponent())
    try Data("MZ".utf8).write(to: executable)
    let workspace = ApplicationWorkspace(containers: [alias.appendingPathComponent("Bottle")])
    let service = ApplicationService(workspace: workspace)
    let work = UUID().uuidString.lowercased(), install = UUID()
    var params = try archiveInstallParams(bottle: bottle, game: game, entry: executable)
    params["container"] = .string(alias.appendingPathComponent("Bottle").path)
    #expect(try workspace.resolve(params).path == bottle.path)
    var previous: [String: JSONValue] = [
        "work": .string(work), "install": .string(install.uuidString.lowercased()),
        "proof": .string(String(repeating: "a", count: 64))
    ]
    params["cloudProvenance"] = .object(previous)
    let ack = try await service.call("folders.installArchive", params: params)
    let id = try #require(ack.object?["registeredEntryID"]?.string)
    let store = GameMetadataStore(directory: bottle.appendingPathComponent("Game Metadata"), networkAccess: {})
    let original = try await store.importCover(pngPixel, for: "cloud:" + work)
    let fresh = ApplicationWorkspace(containers: [bottle])
    let entries = try await fresh.entries(in: bottle)
    let entry = try #require(entries.first { $0.id == id })
    let inherited = try await store.loadCoverSettings(for: entry.metadataIdentity)
    #expect(inherited.customFileName == install.uuidString)
    let image = try #require(store.customCoverURL(for: inherited))
    try fm.removeItem(at: #require(store.customCoverURL(for: original)))
    #expect(try Data(contentsOf: image) == pngPixel)
    try await store.saveCoverSettings(GameCoverSettings(), for: entry.metadataIdentity)
    _ = try await service.call("folders.installArchive", params: params)
    #expect(try await store.loadCoverSettings(for: entry.metadataIdentity) == GameCoverSettings())

    previous["gameNode"] = params["gameNode"]
    previous["executable"] = .string(executable.path)
    var library = try FolderGameLibrary.load(bottleURL: bottle)
    library.excludedFolders.insert(game.path)
    try library.save(bottleURL: bottle)
    try fm.moveItem(at: game, to: root.appendingPathComponent("retired"))
    try fm.createDirectory(at: game, withIntermediateDirectories: true)
    let replacement = game.appendingPathComponent("New.exe")
    try Data("MZ-new".utf8).write(to: replacement)
    var next = try archiveInstallParams(bottle: bottle, game: game, entry: replacement)
    var owner: [String: JSONValue] = ["work": .string(work), "install": .string(UUID().uuidString.lowercased()),
                                      "proof": .string(String(repeating: "b", count: 64))]
    next["cloudProvenance"] = .object(owner)
    let denied = await service.respond(.init(id: "missing", method: "folders.installArchive", params: next))
    #expect(denied.error != nil)
    owner["previous"] = .object(previous)
    next["cloudProvenance"] = .object(owner)
    let result = try await service.call("folders.installArchive", params: next)
    #expect(result.object?["registeredEntryID"]?.string == id)
    let updated = try FolderGameLibrary.load(bottleURL: bottle)
    #expect(updated.excludedFolders.isEmpty)
    #expect(updated.executables.values.contains(FolderGameLibrary.key(for: replacement, bottleURL: bottle)))
}
