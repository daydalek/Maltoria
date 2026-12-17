//
//  SteamClientOrchestratorProcessTests.swift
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

@Suite("Steam client orchestrator: processes, stopping, tracking")
@MainActor
struct SteamClientOrchestratorProcessTests {
    private typealias Fixture = SteamOrchestratorFixture

    @Test func steamRemovalIsOnlyAHintUntilLastProcessExits() async throws {
        let (bottle, games) = try Fixture.makeBottle(games: [10])
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let logs = try #require(SteamLibrary.detectInstall(bottleURL: bottle.url)).appending(path: "logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let log = logs.appending(path: "gameprocess_log.txt")
        try Data().write(to: log)
        let driver = FakeSteamClientDriver(script: [["steam.exe", "game1.exe"]])
        var timing = Fixture.patient
        timing.trackingInterval = .seconds(60)
        timing.snapshotLifetime = 60
        let model = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)
        defer { model.stop() }
        var samples: [Set<Int>] = []
        model.onSteamSample = { _, _, exits in
            samples.append(exits)
            if samples.count == 1 {
                // Make the process disappear only after observing the sample
                // triggered by Steam's removal hint, not after an arbitrary wait.
                driver.script = [["steam.exe"]]
            }
        }
        model.startTracking(games: games)
        try await Fixture.requireEventually("Initial snapshot") { model.runningAppIds == [10] }
        let writer = try FileHandle(forWritingTo: log)
        defer { try? writer.close() }
        try writer.write(contentsOf: Data("[2026-12-17 13:47:23] Remove 10 from running list\n".utf8))
        try await Fixture.requireEventually("Late process exit confirmed") { samples.contains([10]) }
        #expect(samples == [[], [10]])
        #expect(model.runningAppIds.isEmpty)
        #expect(driver.listCalls == 3)
    }

    @Test func quietLogStillReconcilesWithoutFastPolling() async throws {
        let (bottle, games) = try Fixture.makeBottle(games: [10])
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let logs = try #require(SteamLibrary.detectInstall(bottleURL: bottle.url)).appending(path: "logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let log = logs.appending(path: "gameprocess_log.txt")
        try Data().write(to: log)
        let driver = FakeSteamClientDriver(script: [["steam.exe", "game1.exe"]])
        var timing = Fixture.patient
        timing.trackingInterval = .milliseconds(600)
        timing.snapshotLifetime = 0
        let model = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)
        let (wakes, wake) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        defer {
            model.stop()
            wake.finish()
        }
        var sleeping: [Task<Void, Never>] = []
        var delays: [Duration] = []
        var reads = 0
        model.onSteamLogRead = { reads += 1 }
        model.makeTrackingSleep = { delay in
            delays.append(delay)
            let task = Task { for await _ in wakes {
                return
            } }
            sleeping.append(task)
            return task
        }
        model.startTracking(games: games)
        try await Fixture.requireEventually("Initial snapshot and fallback timer") {
            model.runningAppIds == [10] && !sleeping.isEmpty
        }
        let writer = try FileHandle(forWritingTo: log)
        defer { try? writer.close() }
        try writer.write(contentsOf: Data("[2026-12-17 13:47:23] SSGL: InternalUpdateClientGame\n".utf8))
        try await Fixture.requireEventually("Native watcher consumed the quiet line") { reads > 0 }
        #expect(delays == [.milliseconds(600)])
        #expect(sleeping.first?.isCancelled == false)
        #expect(driver.listCalls == 1)

        driver.script = [["steam.exe"]]
        wake.yield()
        try await Fixture.requireEventually("Fallback caught missed exit") { model.runningAppIds.isEmpty }
        #expect(driver.listCalls == 2)
    }

    @Test func deepTrackedChildMustBelongToTheInstallBeforeStop() throws {
        let (bottle, games) = try Fixture.makeBottle(games: [10, 20])
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let child = games[0].installURL.appending(path: "Binaries/Win64/game.exe")
        try FileManager.default.createDirectory(
            at: child.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data().write(to: child)
        let process = WineProcess(imageName: "game.exe", winePID: 101, memoryUsage: "0", kind: .app)
        let path = #"C:\Program Files (x86)\Steam\steamapps\common\Game 1\Binaries\Win64\game.exe"#
        for game in games {
            let log = "[2026-12-17 11:48:40] AppID \(game.appId) adding PID 101 as a tracked process \"\(path)\""
            let ownership = SteamProcessOwnership.parse(log, session: "2026-12-17 11:48:29", processes: [process])
            #expect(ownership.isInstalledChild(process, game: game, bottleURL: bottle.url) == (game.appId == 10))
        }
    }

    @Test func sharedNameRequiresSteamOwnershipForTrackingAndStop() async throws {
        let (bottle, games) = try Fixture.makeBottle(games: [10, 20])
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        for game in games {
            try Data().write(to: game.installURL.appending(path: "shared.exe"))
        }
        let root = try #require(SteamLibrary.detectInstall(bottleURL: bottle.url))
        let logs = root.appending(path: "logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        try "[2026-12-17 11:48:29] Startup - Steam Client launched with: steam.exe"
            .write(to: logs.appending(path: "bootstrap_log.txt"), atomically: true, encoding: .utf8)
        try #"[2026-12-17 11:48:40] AppID 20 adding PID 102 as a tracked process "C:\game\shared.exe""#
            .write(to: logs.appending(path: "gameprocess_log.txt"), atomically: true, encoding: .utf8)
        let driver = FakeSteamClientDriver(script: [["steam.exe", "shared.exe", "shared.exe"]])
        let model = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: Fixture.patient)
        defer { model.stop() }
        model.startTracking(games: games)
        await Fixture.eventually("Only the owning AppID should run") { model.runningAppIds == [20] }
        await model.stop(games[0])
        #expect(driver.killed.isEmpty)
        await model.stop(games[1])
        #expect(driver.killed == [102])
    }

    private final class PreparationProbeDriver: WineSteamClientDriver {
        var listCalls = 0

        override func processList() async -> [WineProcess] {
            listCalls += 1
            return [WineProcess(imageName: "steam.exe", winePID: 42, memoryUsage: "0", kind: .app)]
        }
    }

    @Test func coldStartupWaitsForNewBootstrapBeforeQueryingWindows() async throws {
        let (bottle, _) = try Fixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let root = try #require(SteamLibrary.detectInstall(bottleURL: bottle.url))
        let logs = root.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let bootstrap = logs.appendingPathComponent("bootstrap_log.txt")
        try "[2026-10-20 09:00:00] Startup - Steam Client launched with: steam.exe\n"
            .write(to: bootstrap, atomically: true, encoding: .utf8)
        let driver = PreparationProbeDriver(bottle: bottle, clientStarter: { _, _, _, _ in Task {} })
        driver.startClient(steamExe: root.appendingPathComponent("steam.exe"))
        #expect(try await driver.waitForClientProcess(timeout: 0, pollInterval: .milliseconds(1)) == false)
        #expect(driver.listCalls == 0)
        try "[2026-10-20 09:01:00] Startup - Steam Client launched with: steam.exe\n"
            .write(to: bootstrap, atomically: true, encoding: .utf8)
        #expect(try await driver.waitForClientProcess(timeout: 0, pollInterval: .milliseconds(1)))
        #expect(driver.listCalls == 1)
        driver.shutdown()
    }

    @Test("Reads inside the snapshot lifetime share one process list")
    func snapshotIsShared() async throws {
        let (bottle, _) = try Fixture.makeBottle()
        var timing = Fixture.patient
        // In this test the snapshot can only become stale by explicit invalidation.
        timing.snapshotLifetime = .infinity
        let driver = FakeSteamClientDriver(script: [["steam.exe"]])
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)

        _ = try await orchestrator.runningProcesses()
        _ = try await orchestrator.runningProcesses()
        #expect(driver.listCalls == 1)
    }

    @Test("A snapshot past its lifetime is re-read")
    func snapshotExpires() async throws {
        let (bottle, _) = try Fixture.makeBottle()
        let driver = FakeSteamClientDriver(script: [["steam.exe"]])
        var timing = Fixture.patient
        timing.snapshotLifetime = 0.02
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)

        _ = try await orchestrator.runningProcesses()
        orchestrator.processSnapshot?.taken = .distantPast
        _ = try await orchestrator.runningProcesses()
        #expect(driver.listCalls == 2)
    }

    @Test("Concurrent reads coalesce into one process list")
    func concurrentReadsCoalesce() async throws {
        let (bottle, _) = try Fixture.makeBottle()
        let driver = FakeSteamClientDriver(script: [["steam.exe"]])
        driver.listDelay = .milliseconds(30)
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: Fixture.patient)

        async let first = orchestrator.runningProcesses()
        async let second = orchestrator.runningProcesses()
        let (one, two) = try await (first, second)

        #expect(driver.listCalls == 1)
        #expect(one.map(\.imageName) == two.map(\.imageName))
    }

    @Test("Windows process confirmation works with generic or empty host names")
    func hostShortCircuit() async throws {
        let (bottle, _) = try Fixture.makeBottle()
        let driver = FakeSteamClientDriver(script: [["steam.exe"]])
        driver.hostOverride = []
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: Fixture.patient)

        let names = try await orchestrator.runningImageNames()

        #expect(names == ["steam.exe"])
        #expect(driver.hostCalls == 0)
        #expect(driver.listCalls == 1)
    }

    @Test("Stopping a game kills only its processes and drops the snapshot")
    func stopGame() async throws {
        let (bottle, games) = try Fixture.makeBottle()
        var timing = Fixture.patient
        // In this test the snapshot can only become stale by explicit invalidation.
        timing.snapshotLifetime = .infinity
        let driver = FakeSteamClientDriver(script: [["steam.exe", "game1.exe"]])
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)
        _ = try await orchestrator.runningProcesses()
        #expect(driver.listCalls == 1)

        await orchestrator.stop(games[0])

        #expect(driver.killed == [101])
        #expect(driver.cancelClientStartupCalls == 0)
        #expect(driver.listCalls == 2, "the refresh after a kill must not answer from the stale snapshot")
    }

    @Test("Stopping a game during Steam startup cancels its in-flight launch")
    func stopGameCancelsInFlightLaunch() async throws {
        let (bottle, games) = try Fixture.makeBottle()
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let driver = FakeSteamClientDriver(script: [[]])
        var timing = Fixture.patient
        timing.clientReadyTimeout = 60
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)
        defer { orchestrator.stop() }

        orchestrator.launch(games[0])
        await Fixture.eventually("launch should start the Steam client") { driver.startClientCalls == 1 }
        #expect(orchestrator.phases[games[0].appId] == .startingClient)

        await orchestrator.stop(games[0])

        #expect(orchestrator.phases[games[0].appId] == nil)
        #expect(driver.cancelClientStartupCalls >= 1)
        #expect(driver.launched.isEmpty)
    }

    @Test("Stop cancels an in-flight launch and hands the driver its shutdown")
    func stopAll() async throws {
        let (bottle, games) = try Fixture.makeBottle()
        let driver = FakeSteamClientDriver(script: [[]])
        var timing = Fixture.patient
        // Longer than `eventually` waits, so only the stop can clear the phase in time.
        timing.clientReadyTimeout = 60
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: timing)

        orchestrator.launch(games[0])
        try await Task.sleep(for: .milliseconds(20))
        orchestrator.stop()

        #expect(driver.shutdownCalls == 1)
        await Fixture.eventually("the cancelled launch should clear its phase") { orchestrator.phases.isEmpty }
        #expect(driver.launched.isEmpty)
    }

    @Test("Tracking reports the games whose executables are running")
    func trackingReflectsProcessList() async throws {
        let (bottle, games) = try Fixture.makeBottle(games: [1_086_940, 1_245_620])
        let driver = FakeSteamClientDriver(script: [["steam.exe", "game2.exe"]])
        let orchestrator = SteamClientOrchestrator(bottle: bottle, driver: driver, timing: Fixture.patient)

        orchestrator.startTracking(games: games)
        await Fixture.eventually("game 2 should show as running") { orchestrator.runningAppIds == [games[1].appId] }

        driver.script = [["steam.exe"]]
        orchestrator.processSnapshot = nil
        await Fixture.eventually("game 2 should stop showing as running") { orchestrator.runningAppIds.isEmpty }
        orchestrator.stop()
    }
}

@Suite("Wine Steam client driver: process listing")
struct WineSteamClientDriverTests {
    @Test("Only .exe entries survive, lower-cased, by their last path component")
    func exeNamesFromListing() {
        let listing = """
        /sbin/launchd
        C:\\Program Files (x86)\\Steam\\steam.exe
        C:\\Program Files (x86)\\Steam\\steamwebhelper.EXE
        Z:\\Users\\me\\Games\\Deep Rock Galactic\\FSD\\Binaries\\Win64\\FSD-Win64-Shipping.exe
        wineserver
        /usr/bin/ps
        """
        let names = WineSteamClientDriver.exeImageNames(inProcessListing: listing)
        #expect(names == ["steam.exe", "steamwebhelper.exe", "fsd-win64-shipping.exe"])
    }

    @Test("A listing without Wine processes yields nothing to check")
    func emptyWhenNoExe() {
        #expect(WineSteamClientDriver.exeImageNames(inProcessListing: "/sbin/launchd\nwineserver\n").isEmpty)
        #expect(WineSteamClientDriver.exeImageNames(inProcessListing: "").isEmpty)
    }

    @Test("A bare image name without a path is kept as is")
    func bareName() {
        #expect(WineSteamClientDriver.exeImageNames(inProcessListing: "explorer.exe") == ["explorer.exe"])
    }

    @Test("The real driver reads the host process list without Wine")
    @MainActor func readsHostProcessList() async throws {
        let (bottle, _) = try SteamOrchestratorFixture.makeBottle()
        let driver = WineSteamClientDriver(bottle: bottle)

        let names = await driver.hostWineImageNames()

        // Whatever Wine processes the host happens to have, the answer is
        // only ever .exe image names; on a quiet machine it is empty.
        #expect(names.allSatisfy { $0.hasSuffix(".exe") && $0 == $0.lowercased() })
    }
}
