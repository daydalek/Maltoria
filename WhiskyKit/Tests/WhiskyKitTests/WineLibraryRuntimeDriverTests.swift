//
//  WineLibraryRuntimeDriverTests.swift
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
import WhiskyCore
@testable import WhiskyKit

@Suite("Wine library runtime adapter")
@MainActor
struct WineLibraryRuntimeDriverTests {
    @Test func programRequestsReuseSettingsAndPublishActualProcessObservations() async throws {
        let (bottle, _) = try SteamOrchestratorFixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let executable = bottle.url.appendingPathComponent("game.exe")
        try Data().write(to: executable)
        let program = Program(url: executable, bottle: bottle)
        program.settings.arguments = "--saved-setting"
        bottle.programs = [program]
        let entry = LibraryEntry(
            id: "game",
            name: "Game",
            iconURL: nil,
            bottleURL: bottle.url,
            source: .pinned,
            launch: .program(executable)
        )
        let tracker = GameActivityTracker()
        tracker.automaticallyPolls = false
        tracker.wineserverProbe = { _ in true }
        tracker.processProbe = { _ in [WineProcess(imageName: "game.exe", winePID: 1, memoryUsage: "0", kind: .app)] }
        let driver = WineLibraryRuntimeDriver(bottleResolver: { $0 == bottle.url ? bottle : nil }, tracker: tracker)
        var called = false
        driver.programRunner = { chosen, terminal, _, started in
            #expect(chosen === program)
            #expect(chosen.settings.arguments == "--saved-setting")
            #expect(terminal)
            called = true
            started()
            return .launchedInTerminal(programName: chosen.name)
        }
        let runtime = LibraryRuntimeController(driver: driver)
        runtime.launch(LibraryLaunchRequest(entry: entry, mode: .terminal))
        await SteamOrchestratorFixture.eventually("program adapter should run") { called }
        #expect(runtime.state.launch.state(for: entry) == .launching)
        await tracker.poll()
        await SteamOrchestratorFixture.eventually("process observation should cross the async event boundary") {
            runtime.state.launch.state(for: entry) == .running
        }
        #expect(runtime.state.observation.runningEntryIDs == [entry.id])
        runtime.stopTracking()
    }

    @Test func ordinaryLaunchHandsCoordinationToPlatformRunner() async throws {
        final class Lifetime: Sendable {}
        let token = Lifetime()
        let (bottle, _) = try SteamOrchestratorFixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let executable = bottle.url.appendingPathComponent("game.exe")
        try Data().write(to: executable)
        let entry = LibraryEntry(
            id: "game", name: "Game", iconURL: nil, bottleURL: bottle.url, source: .pinned,
            launch: .program(executable)
        )
        let driver = WineLibraryRuntimeDriver(bottleResolver: { _ in bottle }, tracker: GameActivityTracker())
        var called = false
        driver.programRunner = { chosen, terminal, lifetime, _ in
            #expect(!terminal)
            #expect((lifetime as? Lifetime) === token)
            called = true
            return .launchedSuccessfully(programName: chosen.name)
        }
        _ = await driver.launchProgram(.init(entry: entry, lifetime: token)) {}
        #expect(called)
    }

    @Test func steamCommandsAndFactoryHooksUseTheSameRuntimeBoundary() async throws {
        let (bottle, games) = try SteamOrchestratorFixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let game = try #require(games.first)
        let entry = LibraryEntry(
            id: "steam",
            name: game.name,
            iconURL: nil,
            bottleURL: bottle.url,
            source: .steam,
            launch: .steam(appID: game.appId)
        )
        let tracker = GameActivityTracker()
        tracker.automaticallyPolls = false
        let steam = FakeSteamClientDriver(script: [["steam.exe"]])
        steam.onLaunchGame = { _ in steam.script = [["steam.exe", "game1.exe"]] }
        var factoryCalls = 0
        let driver = WineLibraryRuntimeDriver(bottleResolver: { $0 == bottle.url ? bottle : nil }, driverFactory: { _ in
            factoryCalls += 1
            return steam
        }, tracker: tracker)
        driver.steamTiming = SteamOrchestratorFixture.patient
        let runtime = LibraryRuntimeController(driver: driver)
        await runtime.configure(entries: [entry], containerURL: bottle.url)
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await SteamOrchestratorFixture.eventually("Steam launch should reach the injected driver") {
            steam.launched == [game.appId]
        }
        await SteamOrchestratorFixture.eventually("Steam process state should reach the frontend") {
            runtime.state.launch.state(for: entry) == .running
        }
        #expect(factoryCalls == 1)
        #expect(runtime.capabilities(for: entry).contains(.stop))
        await runtime.stop(entry)
        #expect(steam.killed.contains(101))
        runtime.retainContainers([])
        await SteamOrchestratorFixture.eventually("removed containers should release Steam UI state") {
            runtime.state.launch.state(for: entry) == .idle
        }
        #expect(steam.shutdownCalls > 0)
        runtime.stopTracking()
    }

    @Test func steamLogWakesLaunchAndEndsActivityWithOneSnapshotPerBurst() async throws {
        let (bottle, games) = try SteamOrchestratorFixture.makeBottle(games: [10])
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let logs = try #require(SteamLibrary.detectInstall(bottleURL: bottle.url)).appending(path: "logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let stamp = "[2026-12-17 13:47:09] "
        try Data("\(stamp)Startup - Steam Client launched with: steam.exe\n".utf8)
            .write(to: logs.appending(path: "bootstrap_log.txt"))
        let log = logs.appending(path: "gameprocess_log.txt")
        try Data("\(stamp)Remove 10 from running list\n".utf8).write(to: log)
        let writer = try FileHandle(forWritingTo: log)
        defer { try? writer.close() }
        try writer.seekToEnd()
        let entry = LibraryEntry(
            id: "steam:10", name: games[0].name, iconURL: nil, bottleURL: bottle.url,
            source: .steam, launch: .steam(appID: 10)
        )
        let tracker = GameActivityTracker()
        tracker.automaticallyPolls = false
        let steam = FakeSteamClientDriver(script: [["steam.exe"]])
        let driver = WineLibraryRuntimeDriver(
            bottleResolver: { _ in bottle },
            driverFactory: { _ in steam },
            tracker: tracker
        )
        driver.steamTiming = .init(pollInterval: .seconds(60), trackingInterval: .seconds(60), snapshotLifetime: 60)
        let runtime = LibraryRuntimeController(driver: driver)
        defer { runtime.stopTracking() }
        await runtime.configure(entries: [entry], containerURL: bottle.url)
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await SteamOrchestratorFixture.eventually("Submitted") { steam.launched == [10] }
        let baseline = steam.listCalls
        steam.script = [["steam.exe", "game1.exe"]]
        try writer.write(contentsOf: Data("\(stamp)AppID 10 adding PID 101 as a tracked process \"game1.exe\"\n".utf8))
        await SteamOrchestratorFixture.eventually("Confirmed without polling", timeout: .seconds(3)) {
            runtime.state.observation.runningEntryIDs.contains(entry.id)
                && runtime.state.launch.steamPhases[bottle.url]?.isEmpty == true
        }
        #expect(steam.listCalls == baseline + 1)
        steam.script = [["steam.exe"]]
        let exit = "\(stamp)AppID 10 no longer tracking PID 101, exit code 0\n\(stamp)Remove 10 from running list\n"
        try writer.write(contentsOf: Data(exit.utf8))
        await SteamOrchestratorFixture.eventually("Both states cleared", timeout: .seconds(3)) {
            runtime.state.launch.state(for: entry) == .idle && runtime.state.observation.endedEntryIDs
                .contains(entry.id)
        }
        #expect(steam.listCalls == baseline + 2)
        await tracker.stopPolling()
    }

    @Test func steamExitAfterBottleReloadClearsRunningAndAllowsRelaunch() async throws {
        let (bottle, games) = try SteamOrchestratorFixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let game = try #require(games.first)
        let entry = LibraryEntry(
            id: "steam", name: game.name, iconURL: nil, bottleURL: bottle.url,
            source: .steam, launch: .steam(appID: game.appId)
        )
        let reloaded = Bottle(bottleUrl: bottle.url, inFlight: false, isAvailable: true)
        var resolutions = [bottle, reloaded]
        let tracker = GameActivityTracker()
        tracker.automaticallyPolls = false
        let steam = FakeSteamClientDriver(script: [["steam.exe"]])
        steam.onLaunchGame = { [weak steam] _ in steam?.script = [["steam.exe", "game1.exe"]] }
        let driver = WineLibraryRuntimeDriver(
            bottleResolver: { _ in resolutions.count > 1 ? resolutions.removeFirst() : reloaded },
            driverFactory: { $0 === bottle ? FakeSteamClientDriver(script: [[]]) : steam },
            tracker: tracker
        )
        driver.steamTiming = SteamOrchestratorFixture.fast
        let runtime = LibraryRuntimeController(driver: driver)
        defer { runtime.stopTracking() }
        await runtime.configure(entries: [entry], containerURL: bottle.url)
        // The macOS bridge invalidates its Bottle cache immediately before launch.
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await SteamOrchestratorFixture.eventually("Game confirmed") {
            let launch = runtime.state.launch
            return launch.state(for: entry) == .running && launch.steamPhases[bottle.url]?.isEmpty == true
        }
        steam.script = [["steam.exe"]]
        await SteamOrchestratorFixture.eventually("Game exited but Steam stayed open", timeout: .seconds(2)) {
            runtime.state.launch.state(for: entry) == .idle
        }
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await SteamOrchestratorFixture.eventually("Second click reaches Steam", timeout: .seconds(2)) {
            steam.launched == [game.appId, game.appId]
        }
    }

    @Test func folderLaunchWithoutARecordedExecutableFailsAndUnknownContainersExposeNoCapabilities() async throws {
        let (bottle, _) = try SteamOrchestratorFixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let folder = bottle.url.appendingPathComponent("Folder")
        let entry = LibraryEntry(
            id: "folder",
            name: "Folder",
            iconURL: nil,
            bottleURL: bottle.url,
            source: .folder,
            launch: .program(folder)
        )
        let tracker = GameActivityTracker()
        tracker.automaticallyPolls = false
        let driver = WineLibraryRuntimeDriver(bottleResolver: { $0 == bottle.url ? bottle : nil }, tracker: tracker)
        var calls = 0
        driver.programRunner = { _, _, _, _ in calls += 1
            return .launchedSuccessfully(programName: "Folder")
        }
        let result = await driver.launchProgram(LibraryLaunchRequest(entry: entry), onStarted: {})
        #expect(result.errorDescription != nil)
        #expect(calls == 0)
        let unknown = LibraryEntry(
            id: "other",
            name: "Other",
            iconURL: nil,
            bottleURL: bottle.url.appendingPathComponent("missing"),
            source: .pinned,
            launch: .program(folder)
        )
        #expect(driver.capabilities(for: unknown).isEmpty)
        driver.stopTracking()
    }

    /// A folder entry names its folder, so the launch reads the executable the
    /// user picked out of the folder library instead of failing.
    @Test func folderLaunchRunsTheExecutableRecordedForIt() async throws {
        let (bottle, _) = try SteamOrchestratorFixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let folder = bottle.url.appendingPathComponent("Folder")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let executable = folder.appendingPathComponent("game.exe")
        try Data().write(to: executable)
        let folderKey = FolderGameLibrary.key(for: folder, bottleURL: bottle.url)
        var library = FolderGameLibrary()
        library.roots = [folderKey]
        library.executables[folderKey] = FolderGameLibrary.key(for: executable, bottleURL: bottle.url)
        try library.save(bottleURL: bottle.url)

        let entry = LibraryEntry(
            id: "folder",
            name: "Folder",
            iconURL: nil,
            bottleURL: bottle.url,
            source: .folder,
            launch: .program(folder)
        )
        let tracker = GameActivityTracker()
        tracker.automaticallyPolls = false
        let driver = WineLibraryRuntimeDriver(bottleResolver: { $0 == bottle.url ? bottle : nil }, tracker: tracker)
        var launched: URL?
        driver.programRunner = { program, _, _, _ in
            launched = program.url
            return .launchedSuccessfully(programName: program.name)
        }
        let result = await driver.launchProgram(LibraryLaunchRequest(entry: entry), onStarted: {})
        #expect(result.errorDescription == nil)
        #expect(launched == executable)

        // A recorded executable that has since been deleted is not a target.
        try FileManager.default.removeItem(at: executable)
        let stale = await driver.launchProgram(LibraryLaunchRequest(entry: entry), onStarted: {})
        #expect(stale.errorDescription != nil)
        driver.stopTracking()
    }
}
