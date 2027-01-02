//
//  RuntimeLaunchRegistrationTests.swift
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
#if os(Linux)
import Glibc
#else
import Darwin
#endif

private extension JSONValue {
    var arrayValues: [JSONValue]? {
        if case let .array(values) = self {
            values
        } else {
            nil
        }
    }
}

@MainActor
private final class RegistrationDriver: LibraryRuntimeDriver {
    let snapshot = LibraryRuntimeDriverSnapshot()
    var configurations: [[LibraryEntry]] = []
    let launches = AsyncStream<String>.makeStream()
    var suspendLaunch = false
    var releaseLaunch: CheckedContinuation<Void, Never>?

    func events() -> AsyncStream<LibraryRuntimeDriverEvent> {
        AsyncStream { $0.finish() }
    }

    func capabilities(for entry: LibraryEntry) -> LibraryRuntimeCapabilities {
        [.launch, .cancelLaunch]
    }

    func retainContainers(_ urls: Set<URL>) {}
    func configure(entries: [LibraryEntry], containerURL: URL) async {
        configurations.append(entries)
    }

    func launchProgram(
        _ request: LibraryLaunchRequest, onStarted: @escaping @MainActor () -> Void
    ) async -> LaunchResult {
        onStarted()
        launches.continuation.yield(request.entry.id)
        if suspendLaunch {
            await withCheckedContinuation { releaseLaunch = $0 }
        }
        return .launchedSuccessfully(programName: request.entry.name)
    }

    func programDidStart(_ request: LibraryLaunchRequest) {}
    func launchSteam(_ entry: LibraryEntry) {
        launches.continuation.yield(entry.id)
    }

    func cancelSteamLaunch(_ entry: LibraryEntry) {}
    func stop(_ entry: LibraryEntry) async {}
    func stopTracking() {
        launches.continuation.finish()
    }
}

private struct RegistrationFixture {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent("whisky-registration-\(UUID())")
    var container: URL {
        root.appendingPathComponent("Bottle")
    }

    var workspace: ApplicationWorkspace {
        ApplicationWorkspace(containers: [container])
    }

    init() throws {
        try FileManager.default.createDirectory(at: container, withIntermediateDirectories: true)
        let metadata: [String: Any] = ["info": ["name": "Test", "pins": [], "blocklist": []]]
        try PropertyListSerialization.data(fromPropertyList: metadata, format: .xml, options: 0)
            .write(to: container.appendingPathComponent("Metadata.plist"))
    }

    func addEntry(_ source: String) async throws -> LibraryEntry {
        if source == "steam" {
            let steam = container.appendingPathComponent("drive_c/Program Files (x86)/Steam")
            let apps = steam.appendingPathComponent("steamapps")
            try FileManager.default.createDirectory(
                at: apps.appendingPathComponent("common/Test Game"), withIntermediateDirectories: true
            )
            try Data().write(to: steam.appendingPathComponent("steam.exe"))
            try Data(#"""
            "AppState" { "appid" "440" "name" "Test Game" "installdir" "Test Game" "StateFlags" "4" }
            """#.utf8).write(to: apps.appendingPathComponent("appmanifest_440.acf"))
        } else {
            let folder = container.appendingPathComponent("drive_c/Test Game")
            let executable = folder.appendingPathComponent("play.exe")
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try Data([0x4D, 0x5A]).write(to: executable)
            if source == "pinned" {
                let file = ConfigurationFile(
                    url: container.appendingPathComponent("Metadata.plist"), locking: HostFileLock()
                )
                try await file.setPinned(true, executable: executable, name: "Test Game")
            } else {
                var folders = FolderGameLibrary()
                folders.assignedFolders = [folder.path]
                folders.executables[FolderGameLibrary.key(for: folder, bottleURL: container)] =
                    FolderGameLibrary.key(for: executable, bottleURL: container)
                try folders.save(bottleURL: container)
            }
        }
        return try #require(try await workspace.entries(in: container).first { $0.source.rawValue == source })
    }

    func remove() {
        try? FileManager.default.removeItem(at: root)
    }
}

@MainActor
private final class RestoreProcessProbe: ProcessSnapshotProviding {
    var stopped = true
    var checked = 0
    func confirmStoppedForRestore(in container: URL) async throws {
        checked += 1
        if !stopped { throw BridgeFailure("container_busy", "Synthetic active process") }
    }

    func listProcesses(in container: URL) async throws -> [ProcessRecord] { [] }
    func terminateProcess(in container: URL, pid: Int32, force: Bool) async throws {}
    func terminateAllProcesses(in container: URL) async throws {}
}

@Suite("Runtime launch registration", .timeLimit(.minutes(1)))
struct RuntimeLaunchRegistrationTests {
    @Test(arguments: ["pinned", "folder", "steam"], ["firstLaunch", "newEntry", "invalidated", "configured"])
    @MainActor func launchRegistersLiveEntry(source: String, scenario: String) async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        let driver = RegistrationDriver()
        let runtime = RuntimeService(
            driver: driver,
            backendResolver: { _, _ in (backend: "DXMT", fallbackFrom: nil) }
        )
        let service = ApplicationService(workspace: fixture.workspace, runtime: runtime)
        defer { runtime.stopTracking() }
        let container: [String: JSONValue] = ["container": .string(fixture.container.path)]
        if scenario == "newEntry" {
            _ = try await service.call("runtime.configure", params: container)
        }
        let entry = try await fixture.addEntry(source)
        if scenario == "invalidated" || scenario == "configured" {
            _ = try await service.call("runtime.configure", params: container)
        }
        if scenario == "invalidated" {
            runtime.invalidate(container: fixture.container)
        }
        let response = await service.respond(.init(id: "launch", method: "runtime.launch", params: [
            "container": .string(fixture.container.path), "entryID": .string(entry.id)
        ]))
        #expect(response.error == nil)
        try #require(response.result?.object?["accepted"] == .bool(true))
        #expect(response.result?.object?["backend"] == .string("DXMT"))
        #expect(driver.configurations.last?.contains { $0.id == entry.id } == true)
        #expect(driver.configurations.count == (scenario == "newEntry" || scenario == "invalidated" ? 2 : 1))
        var iterator = driver.launches.stream.makeAsyncIterator()
        let started = await iterator.next()
        #expect(started == entry.id)
        let snapshot = try await service.call("runtime.snapshot", params: [:])
        #expect(snapshot.object?["entries"]?.arrayValues?.contains { $0.object?["id"] == .string(entry.id) } == true)
    }

    @Test @MainActor func saveRestoreBlocksLaunchWithKernelLeaseAndRecoveryMarker() async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        let driver = RegistrationDriver()
        let runtime = RuntimeService(driver: driver)
        let service = ApplicationService(workspace: fixture.workspace, runtime: runtime)
        defer { runtime.stopTracking() }
        let entry = try await fixture.addEntry("folder")
        let descriptor = open(fixture.container.path, O_RDONLY | O_DIRECTORY)
        try #require(descriptor >= 0)
        defer { close(descriptor) }
        try #require(flock(descriptor, LOCK_EX | LOCK_NB) == 0)
        let request = BridgeRequest(id: "launch", method: "runtime.launch", params: [
            "container": .string(fixture.container.path), "entryID": .string(entry.id)
        ])
        let locked = await service.respond(request)
        #expect(locked.error?.code == "container_busy")
        try #require(flock(descriptor, LOCK_UN) == 0)
        try Data("interrupted".utf8).write(to: fixture.container.appendingPathComponent(".maltoria-restore-pending"))
        let pending = await service.respond(request)
        #expect(pending.error?.code == "recovery_pending")
        let status = await service.respond(.init(id: "probe", method: "runtime.restoreStatus", params: [
            "container": .string(fixture.container.path)
        ]))
        #expect(status.error != nil)
        #expect(status.result == nil)
    }

    @Test(arguments: ["completed", "cancelled", "invalidated"])
    @MainActor func launchLeaseFollowsPreparationInsteadOfLibraryTracking(disposition: String) async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        let driver = RegistrationDriver()
        driver.suspendLaunch = true
        let runtime = RuntimeService(driver: driver)
        let service = ApplicationService(workspace: fixture.workspace, runtime: runtime)
        let entry = try await fixture.addEntry("pinned")
        let params: [String: JSONValue] = ["container": .string(fixture.container.path), "entryID": .string(entry.id)]
        _ = try await service.call("runtime.launch", params: params)
        var events = driver.launches.stream.makeAsyncIterator()
        _ = await events.next()
        defer { driver.releaseLaunch?.resume() }

        if disposition == "cancelled" {
            _ = try await service.call("runtime.cancel", params: params)
        }
        if disposition == "invalidated" {
            runtime.invalidate(container: fixture.container)
            runtime.stopTracking()
        }
        let descriptor = open(fixture.container.path, O_RDONLY | O_DIRECTORY)
        try #require(descriptor >= 0)
        defer { close(descriptor) }
        #expect(flock(descriptor, LOCK_EX | LOCK_NB) != 0)

        let continuation = try #require(driver.releaseLaunch)
        driver.releaseLaunch = nil
        continuation.resume()
        for _ in 0 ..< 100 {
            if flock(descriptor, LOCK_EX | LOCK_NB) == 0 { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        Issue.record("A finished launch must not retain a save lease")
    }

    @Test @MainActor func emptyLibraryStillChecksTheStoppedContainer() async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        let probe = RestoreProcessProbe()
        let service = ApplicationService(
            workspace: fixture.workspace, runtime: RuntimeService(driver: RegistrationDriver()),
            processes: ProcessService(host: probe)
        )
        let state = try await service.call("runtime.restoreStatus", params: [
            "container": .string(fixture.container.path)
        ])
        #expect(state.object?["stopped"] == .bool(true))
        #expect(probe.checked == 1)
    }

    @Test @MainActor func restoreStatusRequiresFreshContainerBoundEvidence() async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        _ = try await fixture.addEntry("folder")
        let runtime = RuntimeService(driver: RegistrationDriver())
        let probe = RestoreProcessProbe()
        let service = ApplicationService(
            workspace: fixture.workspace, runtime: runtime, processes: ProcessService(host: probe)
        )
        defer { runtime.stopTracking() }
        let request = BridgeRequest(id: "status", method: "runtime.restoreStatus", params: [
            "container": .string(fixture.container.path)
        ])
        let stopped = await service.respond(request)
        #expect(stopped.result?.object?["stopped"] == .bool(true))
        #expect(stopped.result?.object?["container"] == .string(fixture.container.resolvingSymlinksInPath().path))
        probe.stopped = false
        let running = await service.respond(request)
        #expect(running.result == nil)
        #expect(running.error?.code == "container_busy")
        #expect(probe.checked == 2)
        probe.stopped = true
        let exe = fixture.container.appendingPathComponent("drive_c/Test Game/play.exe")
        let plist = ProgramStorageLayout.locations(for: exe, containerURL: fixture.container).identity
        try FileManager.default.createDirectory(
            at: plist.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data("not a plist".utf8).write(to: plist)
        let unknown = await service.respond(request)
        #expect(unknown.error != nil)
        #expect(unknown.result == nil)
        #expect(probe.checked == 2)
    }

    @Test @MainActor func restoreStatusChecksOnlySelectedGameAndEchoesIdentity() async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        let selected = try await fixture.addEntry("steam")
        let unrelated = try await fixture.addEntry("folder")
        let unrelatedExe = fixture.container.appendingPathComponent("drive_c/Test Game/play.exe")
        let settings = ProgramStorageLayout.locations(for: unrelatedExe, containerURL: fixture.container).identity
        try FileManager.default.createDirectory(at: settings.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("invalid unrelated settings".utf8).write(to: settings)
        let processes = RestoreProcessProbe()
        let runtime = RuntimeService(driver: RegistrationDriver())
        defer { runtime.stopTracking() }
        let service = ApplicationService(workspace: fixture.workspace, runtime: runtime, processes: ProcessService(host: processes))
        let dir = try #require(selected.gameDirectoryURL)
        let file = dir.appendingPathComponent("bgi.gdb")
        let entries = [selected, unrelated]
        #expect(SaveLaunchLease.independentTargets([file], game: selected, entries: entries, container: fixture.container))
        #expect(!SaveLaunchLease.independentTargets([fixture.container.appendingPathComponent("drive_c/users/Player/Documents/saves")],
                                                   game: selected, entries: entries, container: fixture.container))
        var params: [String: JSONValue] = ["container": .string(fixture.container.path), "entryID": .string(selected.id),
                                           "savePaths": .array([.string(file.path)])]
        let reply = try await service.call("runtime.restoreStatus", params: params)
        #expect(reply.object?["stopped"] == .bool(true))
        #expect(reply.object?["entryID"] == .string(selected.id))
        #expect(processes.checked == 1)
        processes.stopped = false
        let busy = await service.respond(.init(id: "busy", method: "runtime.restoreStatus", params: params))
        #expect(busy.error?.code == "save_scope_busy")
        #expect(busy.error?.message.contains("Wine") == true)
        params["entryID"] = .string("missing")
        let missing = await service.respond(.init(id: "missing", method: "runtime.restoreStatus", params: params))
        #expect(missing.error?.code == "unknown_entry")
        #expect(processes.checked == 2)
    }

    @Test func hitodeProcessUsesExactArgvAndPhysicalScope() {
        let roots: Set<String> = ["/bottles/A/AdvRun Data/Game One", "/games/Game One"]
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--data-dir", "/bottles/B/AdvRun Data/Game Two"],
                                               scopes: roots) == false)
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--data-dir=/bottles/A/AdvRun Data/Game One"],
                                               scopes: roots) == true)
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--data-dir", "/bottles/B/Data", "--exe", "/games/Game One/BGI.exe"],
                                               scopes: roots) == true)
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--data-dir", "/external/scopes/other"], scopes: roots,
                                               targets: [URL(fileURLWithPath: "/external/scopes/wine/drive_c/users/Player/AppData/slot")]) == true)
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--data-dir", "relative"], scopes: roots) == nil)
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--exe", "Game Two.exe"], scopes: roots,
                                               cwd: URL(fileURLWithPath: "/games/Game Two")) == false)
        #expect(SaveLaunchLease.hitodeConflict(arguments: ["adv-run", "--exe", "BGI.exe"], scopes: roots,
                                               cwd: URL(fileURLWithPath: "/games/Game One")) == true)
    }

    @Test @MainActor func unknownEntryKeepsWorkspaceValidation() async throws {
        let fixture = try RegistrationFixture()
        defer { fixture.remove() }
        let driver = RegistrationDriver()
        let runtime = RuntimeService(driver: driver)
        let service = ApplicationService(workspace: fixture.workspace, runtime: runtime)
        defer { runtime.stopTracking() }
        let response = await service.respond(.init(id: "unknown", method: "runtime.launch", params: [
            "container": .string(fixture.container.path), "entryID": .string("missing")
        ]))
        #expect(response.error?.code == "unknown_entry")
        #expect(driver.configurations.isEmpty)
    }
}

@Test func restoreSupportsOnlyTheKnownInProcessHitodeDistribution() throws {
    let managed = AdvRunInstallation(
        executableURL: URL(fileURLWithPath: "/sample/bin/adv-run"), wineDistURL: nil, source: "application-support"
    )
    let external = AdvRunInstallation(
        executableURL: managed.executableURL, wineDistURL: nil, source: "path"
    )
    try SaveLaunchLease.requireManagedHitode(managed, environment: [:])
    #expect(throws: BridgeFailure.self) { try SaveLaunchLease.requireManagedHitode(external, environment: [:]) }
    #expect(throws: BridgeFailure.self) { try SaveLaunchLease.requireManagedHitode(nil, environment: [:]) }
    #expect(throws: BridgeFailure.self) {
        try SaveLaunchLease.requireManagedHitode(managed, environment: ["MALTORIA_ADV_RUN_WINE_DIST": "/sample"])
    }
}
