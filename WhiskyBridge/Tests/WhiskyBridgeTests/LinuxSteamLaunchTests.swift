//
//  LinuxSteamLaunchTests.swift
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
import Synchronization
import Testing
@testable import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore

/// The monitor owns a single poll timer. Advance only when it schedules the next
/// poll so other suites cannot spend this test's retry or timeout budget.
private final class AdvancingSteamPollClock: Clock {
    private let instant = Mutex(ContinuousClock.now)

    var now: ContinuousClock.Instant {
        instant.withLock { $0 }
    }

    var minimumResolution: Duration {
        .nanoseconds(1)
    }

    func sleep(until deadline: ContinuousClock.Instant, tolerance: Duration?) async throws {
        try Task.checkCancellation()
        instant.withLock { $0 = max($0, deadline) }
    }
}

@MainActor
private final class FakeLinuxSteamClientDriver: LinuxSteamClientDriverProtocol {
    var script: [[String]]
    var listCalls = 0
    var startClientCalls = 0
    var launched: [Int] = []
    var killed: [Int32] = []
    var queryFailures = 0
    var listDelay: Duration = .zero
    var acceptedOverride: Bool = true
    var onLaunchGame: ((SteamGame) -> Void)?
    var launchFailure: (any Error)?
    private var cursor = 0

    init(script: [[String]] = [[]]) {
        self.script = script
    }

    func processList() async throws -> [ProcessRecord] {
        listCalls += 1
        if queryFailures > 0 {
            queryFailures -= 1
            throw BridgeFailure("process_query_failed", "Simulated query failure")
        }
        if listDelay > .zero {
            try? await Task.sleep(for: listDelay)
        }
        let images = script[min(cursor, max(script.count - 1, 0))]
        if cursor + 1 < script.count {
            cursor += 1
        }
        return images.enumerated().map { index, name in
            ProcessRecord(pid: Int32(100 + index), name: name, memory: "100 K", kind: "app", source: "untracked")
        }
    }

    func startClient(steamExe _: URL) {
        startClientCalls += 1
    }

    @discardableResult
    func launchGame(
        _ game: SteamGame,
        onRequest: @escaping @MainActor () -> Void
    ) throws -> Task<Int32, any Error>? {
        if let launchFailure { throw launchFailure }
        launched.append(game.appId)
        onRequest()
        onLaunchGame?(game)
        return nil
    }

    func killProcess(winePID: Int32) async {
        killed.append(winePID)
    }

    func launchWasAccepted(_: SteamGame) -> Bool {
        acceptedOverride
    }
}

private enum LinuxSteamFixture {
    static let fast = LinuxSteamClientOrchestrator.Timing(
        clientReadyTimeout: 2,
        launchGrace: 2,
        pollInterval: .milliseconds(10),
        trackingInterval: .milliseconds(20),
        snapshotLifetime: 0.01,
        retryDelay: 0.05
    )

    static let patient = LinuxSteamClientOrchestrator.Timing(
        clientReadyTimeout: 5,
        launchGrace: 5,
        pollInterval: .milliseconds(20),
        trackingInterval: .milliseconds(50),
        snapshotLifetime: 0.01,
        retryDelay: 0.1
    )

    struct SteamContainer {
        let container: URL
        let steamRoot: URL
        let games: [SteamGame]
    }

    static func makeContainer(games appIDs: [Int] = [10]) throws -> SteamContainer {
        let container = FileManager.default.temporaryDirectory
            .appendingPathComponent("whisky-linux-steam-\(UUID().uuidString)")
        let steamRoot = container.appendingPathComponent("drive_c/Program Files (x86)/Steam")
        let steamApps = steamRoot.appendingPathComponent("steamapps")
        let common = steamApps.appendingPathComponent("common")
        try FileManager.default.createDirectory(at: common, withIntermediateDirectories: true)
        try Data().write(to: steamRoot.appendingPathComponent("steam.exe"))
        let metadata: [String: Any] = ["info": ["name": "SteamBottle"]]
        let plist = try PropertyListSerialization.data(fromPropertyList: metadata, format: .xml, options: 0)
        try plist.write(to: container.appendingPathComponent("Metadata.plist"))

        for (index, appID) in appIDs.enumerated() {
            let folderName = "Game \(index + 1)"
            let installDir = common.appendingPathComponent(folderName)
            try FileManager.default.createDirectory(at: installDir, withIntermediateDirectories: true)
            try Data().write(to: installDir.appendingPathComponent("game\(index + 1).exe"))
            let acf = """
            "AppState"
            {
                "appid"        "\(appID)"
                "name"        "\(folderName)"
                "StateFlags"        "4"
                "installdir"        "\(folderName)"
            }
            """
            try Data(acf.utf8).write(to: steamApps.appendingPathComponent("appmanifest_\(appID).acf"))
        }
        let enumerated = SteamLibrary.enumerate(bottleURL: container)
        let byAppID = Dictionary(uniqueKeysWithValues: enumerated.map { ($0.appId, $0) })
        let result = try appIDs.map { try #require(byAppID[$0]) }
        return SteamContainer(container: container, steamRoot: steamRoot, games: result)
    }

    @MainActor
    static func eventually(
        _ message: String,
        timeout: Duration = .seconds(2),
        condition: @MainActor () -> Bool
    ) async {
        let deadline = ContinuousClock.now + timeout
        while ContinuousClock.now < deadline {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(10))
        }
        #expect(condition(), Comment(rawValue: message))
    }

    @MainActor
    static func awaitIdle(_ orchestrator: LinuxSteamClientOrchestrator) async {
        await eventually("Orchestrator returned to idle", timeout: .seconds(3)) {
            orchestrator.phases.isEmpty
        }
    }
}

/// Minimal fake Linux Wine runtime for end-to-end Steam driver verification.
private struct FakeSteamWineHost {
    let root: URL
    let container: URL
    let steamRoot: URL
    let games: [SteamGame]
    let host: LinuxWineHost

    init(games appIDs: [Int] = [10]) throws {
        let made = try LinuxSteamFixture.makeContainer(games: appIDs)
        container = made.container
        steamRoot = made.steamRoot
        games = made.games
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("whisky-linux-steam-host-\(UUID().uuidString)")
        let bin = root.appendingPathComponent("bin")
        try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(
            at: root.appendingPathComponent("lib"), withIntermediateDirectories: true
        )
        let wine = bin.appendingPathComponent("wine")
        let server = bin.appendingPathComponent("wineserver")
        let wineScript = """
        #!/bin/sh
        set -eu
        prefix="$WINEPREFIX"
        printf '%s\n' "$*" >> "$prefix/wine-invocations.log"
        case "${1:-}" in
          tasklist.exe)
            [ -f "$prefix/tasklist.csv" ] && cat "$prefix/tasklist.csv"
            exit 0
            ;;
          taskkill.exe)
            printf '%s\n' "$*" >> "$prefix/taskkill.log"
            [ -f "$prefix/after-kill-tasklist.csv" ] && cp "$prefix/after-kill-tasklist.csv" "$prefix/tasklist.csv"
            exit 0
            ;;
          reg)
            exit 0
            ;;
          *steam.exe)
            shift
            if [ "${1:-}" = "-silent" ]; then
              logs="$prefix/drive_c/Program Files (x86)/Steam/logs"
              mkdir -p "$logs"
              printf '[2026-12-17 14:00:00] Startup - Steam Client launched with: steam.exe -silent\n' >> "$logs/bootstrap_log.txt"
              printf '[2026-12-17 14:00:01] [Logged On, 4, 7] Logon response processing complete\n' >> "$logs/connection_log.txt"
              printf '[2026-12-17 14:00:02] System startup time: 12.34 seconds\n' >> "$logs/console_log.txt"
              printf '"steam.exe","100","Console","1","100 K"\n' > "$prefix/tasklist.csv"
              touch "$prefix/server-running"
              exit 0
            elif [ "${1:-}" = "-applaunch" ]; then
              appid="${2:-0}"
              logs="$prefix/drive_c/Program Files (x86)/Steam/logs"
              mkdir -p "$logs"
              printf '[2026-12-17 14:00:05] GameAction [AppID %s, ActionID 1] : Starting\n' "$appid" >> "$logs/console_log.txt"
              printf '"steam.exe","100","Console","1","100 K"\n' > "$prefix/tasklist.csv"
              printf '"game1.exe","101","Console","1","200 K"\n' >> "$prefix/tasklist.csv"
              game_path='C:\\Program Files (x86)\\Steam\\steamapps\\common\\Game 1\\game1.exe'
              printf '[2026-12-17 14:00:06] AppID %s adding PID 101 as a tracked process "%s"\n' \
                "$appid" "$game_path" >> "$logs/gameprocess_log.txt"
              exit 0
            fi
            exit 0
            ;;
        esac
        exit 0
        """
        let serverScript = """
        #!/bin/sh
        if [ "${1:-}" = "-k0" ]; then
          [ -f "$WINEPREFIX/server-running" ] && exit 0 || exit 1
        fi
        exit 0
        """
        try Data(wineScript.utf8).write(to: wine)
        try Data(serverScript.utf8).write(to: server)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: wine.path)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: server.path)
        host = try #require(LinuxWineHost(runtimeURL: root, environment: [
            "PATH": "/usr/bin:/bin",
            "WHISKY_WINE_EMULATOR": "/bin/sh"
        ]))
    }

    func cleanup() {
        try? FileManager.default.removeItem(at: root)
        try? FileManager.default.removeItem(at: container)
    }
}

@Suite("Linux Steam launch and tracking")
@MainActor
struct LinuxSteamLaunchTests {
    private let bootstrap = "[2026-10-16 15:00:00] Startup - Steam Client launched with: steam.exe"
    private let initialized = "[2026-10-16 15:00:10] STARTUP SlowJSMethodCall UI.NotifyAppInitialized took 1ms"
    private let login = "[2026-10-16 15:00:09] [Logged On, 4, 7] Logon response processing complete"

    @Test func normalStartupWithoutSlowJSWarning() {
        let finished = "[2026-10-16 15:01:17] System startup time: 77.17 seconds"
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: login, console: finished)
            .state == .ready)
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: "", console: finished)
            .state == .waitingForLogin)
        let disconnected = login + "\n[2026-10-16 15:02:00] [Logged Off, 0, 0] Disconnected"
        #expect(!LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: disconnected, console: finished)
            .state.canLaunch)
        let offline = finished + "\n[2026-10-16 15:01:18] Running in offline mode"
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: "", console: offline)
            .state == .offlineReady)
        let reconnect = "[2026-10-16 15:01:18] [Connecting, 3, 7] Starting connection"
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: reconnect, console: offline)
            .state == .waitingForLogin)
        let laterOffline = finished + "\n[2026-10-16 15:01:19] Entering offline mode"
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: reconnect, console: laterOffline)
            .state == .offlineReady)

        for invalid in [
            "[2026-10-16 14:59:59] System startup time: 11.04 seconds",
            "[2026-10-16 15:00:20] System startup time: failed",
            "[2026-10-16 15:00:20] ExecCommandLine: System startup time: 2 seconds"
        ] {
            #expect(!LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: login, console: invalid)
                .state.canLaunch)
        }
    }

    @Test func requiresBothLoginAndInitializedUI() {
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: login, console: "")
            .state == .initializing)
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: "", console: initialized)
            .state == .waitingForLogin)
        #expect(LinuxSteamClientReadiness.parse(bootstrap: bootstrap, connection: login, console: initialized)
            .state == .ready)
    }

    @Test func receiptDetectsAcceptanceAndDisablesRetryOnRotationOrTruncation() throws {
        let made = try LinuxSteamFixture.makeContainer()
        let container = made.container
        let steamRoot = made.steamRoot
        defer { try? FileManager.default.removeItem(at: container) }
        let logs = steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let console = logs.appendingPathComponent("console_log.txt")
        try Data("[2026-12-17 13:00:00] existing line\n".utf8).write(to: console)

        let receipt = LinuxSteamLaunchReceipt(steamRoot: steamRoot)
        #expect(receipt.status(appID: 10) == .waiting)

        let writer = try FileHandle(forWritingTo: console)
        try writer.seekToEnd()
        try writer.write(contentsOf: Data("[2026-12-17 13:00:01] GameAction [AppID 10, ActionID 1] : Starting\n".utf8))
        try writer.close()
        #expect(receipt.status(appID: 10) == .accepted)
        #expect(receipt.status(appID: 20) == .waiting)

        // Truncating loses continuity so retries are suppressed.
        try Data("short".utf8).write(to: console)
        #expect(receipt.status(appID: 20) == .unavailable)

        // Rotating to a new inode also loses continuity.
        let freshReceipt = LinuxSteamLaunchReceipt(steamRoot: steamRoot)
        try FileManager.default.moveItem(at: console, to: logs.appendingPathComponent("console_log.previous.txt"))
        try Data("short".utf8).write(to: console)
        #expect(freshReceipt.status(appID: 20) == .unavailable)
    }

    @Test func incrementalLogEventsSurviveCreationPartialLinesAndRotation() async throws {
        let logs = FileManager.default.temporaryDirectory
            .appendingPathComponent("whisky-linux-log-watch-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: logs) }
        let file = logs.appendingPathComponent("gameprocess_log.txt")
        var ids: [Int] = []
        let watcher = LinuxSteamGameLogWatcher(logs: logs) { ids.append($0.appID) }
        defer { watcher.stop() }
        let stamp = "[2026-12-17 13:47:09] "
        try Data("\(stamp)SSGL: unrelated\n\(stamp)AppID 10 adding PID 12".utf8).write(to: file)
        await LinuxSteamFixture.eventually("Attached to new log", timeout: .seconds(3)) { watcher.watchingFile }
        #expect(ids.isEmpty)
        let writer = try FileHandle(forWritingTo: file)
        try writer.seekToEnd()
        try writer.write(contentsOf: Data(" as a tracked process \"game.exe\"\r\n".utf8))
        try writer.close()
        await LinuxSteamFixture.eventually("Completed line", timeout: .seconds(3)) { ids == [10] }
        try FileManager.default.moveItem(at: file, to: logs.appendingPathComponent("gameprocess_log.previous.txt"))
        try Data("\(stamp)Remove 20 from running list\n".utf8).write(to: file)
        await LinuxSteamFixture.eventually("Reattached after rotation", timeout: .seconds(3)) { ids == [10, 20] }
        watcher.stop()
        try Data("\(stamp)Remove 30 from running list\n".utf8).write(to: file)
        try await Task.sleep(for: .milliseconds(150))
        #expect(ids == [10, 20])
    }

    @Test func corroboratesOnlyLiveCurrentSessionProcesses() {
        let game = ProcessRecord(pid: 101, name: "Game.exe", memory: "0", kind: "app", source: "untracked")
        let other = ProcessRecord(pid: 102, name: "game.exe", memory: "0", kind: "app", source: "untracked")
        let session = "2026-12-17 11:48:29"
        let log = #"""
        [2026-12-16 11:00:00] AppID 20 adding PID 102 as a tracked process "C:\other\game.exe"
        [2026-12-17 13:05:05] AppID 10 adding PID 101 as a tracked process ""C:\deep folder\bin\game.exe""
        [2026-12-17 13:05:06] AppID 10 adding PID 102 as a tracked process "C:\different.exe"
        """#
        let ownership = LinuxSteamProcessOwnership.parse(log, session: session, processes: [game, other])
        #expect(ownership.owners == [101: 10])
        #expect(ownership.matches(game, appID: 10, names: ["launcher.exe"]))
        #expect(!ownership.matches(game, appID: 20, names: ["game.exe"]))
        #expect(!ownership.matches(other, appID: 10, names: ["game.exe"]))
        for marker in ["AppID 10 no longer tracking PID 101, exit code 0", "Remove 10 from running list"] {
            let ended = log + "\n[2026-12-17 13:06:14] " + marker
            #expect(LinuxSteamProcessOwnership.parse(ended, session: session, processes: [game, other]).owners.isEmpty)
        }
    }

    @Test func deepTrackedChildMustBelongToTheInstallBeforeStop() throws {
        let made = try LinuxSteamFixture.makeContainer(games: [10, 20])
        let container = made.container
        let games = made.games
        defer { try? FileManager.default.removeItem(at: container) }
        let child = games[0].installURL.appendingPathComponent("Binaries/Win64/game.exe")
        try FileManager.default.createDirectory(
            at: child.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data().write(to: child)
        let process = ProcessRecord(pid: 101, name: "game.exe", memory: "0", kind: "app", source: "untracked")
        let path = #"C:\Program Files (x86)\Steam\steamapps\common\Game 1\Binaries\Win64\game.exe"#
        for game in games {
            let log = "[2026-12-17 11:48:40] AppID \(game.appId) adding PID 101 as a tracked process \"\(path)\""
            let ownership = LinuxSteamProcessOwnership.parse(log, session: "2026-12-17 11:48:29", processes: [process])
            #expect(ownership.isInstalledChild(process, game: game, bottleURL: container) == (game.appId == 10))
        }
    }

    @Test func steamRemovalIsOnlyAHintUntilLastProcessExits() async throws {
        let made = try LinuxSteamFixture.makeContainer(games: [10])
        let container = made.container
        let steamRoot = made.steamRoot
        let games = made.games
        defer { try? FileManager.default.removeItem(at: container) }
        let logs = steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let log = logs.appendingPathComponent("gameprocess_log.txt")
        try Data().write(to: log)
        let driver = FakeLinuxSteamClientDriver(script: [["steam.exe", "game1.exe"]])
        var timing = LinuxSteamFixture.patient
        timing.trackingInterval = .seconds(60)
        timing.snapshotLifetime = 60
        let model = LinuxSteamClientOrchestrator(containerURL: container, driver: driver, timing: timing)
        defer { model.stop() }
        var ended = Set<Int>()
        var samples = 0
        model.onSteamSample = { _, _, exits in
            samples += 1
            ended.formUnion(exits)
        }
        model.startTracking(games: games)
        await LinuxSteamFixture.eventually("Initial snapshot", timeout: .seconds(3)) { model.runningAppIds == [10] }
        let writer = try FileHandle(forWritingTo: log)
        defer { try? writer.close() }
        try writer.write(contentsOf: Data("[2026-12-17 13:47:23] Remove 10 from running list\n".utf8))
        await LinuxSteamFixture.eventually("Removal checked", timeout: .seconds(3)) { samples == 1 }
        #expect(ended.isEmpty)
        #expect(model.runningAppIds == [10])
        driver.script = [["steam.exe"]]
        await LinuxSteamFixture.eventually("Late process exit confirmed", timeout: .seconds(3)) { ended == [10] }
        #expect(model.runningAppIds.isEmpty)
        #expect(driver.listCalls == 3)
    }

    @Test func quietLogStillReconcilesWithoutFastPolling() async throws {
        let made = try LinuxSteamFixture.makeContainer(games: [10])
        let container = made.container
        let steamRoot = made.steamRoot
        let games = made.games
        defer { try? FileManager.default.removeItem(at: container) }
        let logs = steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let log = logs.appendingPathComponent("gameprocess_log.txt")
        try Data().write(to: log)
        let driver = FakeLinuxSteamClientDriver(script: [["steam.exe", "game1.exe"]])
        var timing = LinuxSteamFixture.patient
        timing.trackingInterval = .milliseconds(600)
        let model = LinuxSteamClientOrchestrator(containerURL: container, driver: driver, timing: timing)
        defer { model.stop() }
        model.startTracking(games: games)
        await LinuxSteamFixture.eventually("Initial snapshot", timeout: .seconds(3)) { model.runningAppIds == [10] }
        let writer = try FileHandle(forWritingTo: log)
        defer { try? writer.close() }
        try writer.write(contentsOf: Data("[2026-12-17 13:47:23] SSGL: InternalUpdateClientGame\n".utf8))
        try await Task.sleep(for: .milliseconds(200))
        #expect(driver.listCalls == 1)
        driver.script = [["steam.exe"]]
        await LinuxSteamFixture.eventually("Fallback caught missed exit", timeout: .seconds(3)) {
            model.runningAppIds.isEmpty
        }
    }

    @Test func sharedNameRequiresSteamOwnershipForTrackingAndStop() async throws {
        let made = try LinuxSteamFixture.makeContainer(games: [10, 20])
        let container = made.container
        let steamRoot = made.steamRoot
        let games = made.games
        defer { try? FileManager.default.removeItem(at: container) }
        for game in games {
            try Data().write(to: game.installURL.appendingPathComponent("shared.exe"))
        }
        let logs = steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        try "[2026-12-17 11:48:29] Startup - Steam Client launched with: steam.exe"
            .write(to: logs.appendingPathComponent("bootstrap_log.txt"), atomically: true, encoding: .utf8)
        try #"[2026-12-17 11:48:40] AppID 20 adding PID 102 as a tracked process "C:\game\shared.exe""#
            .write(to: logs.appendingPathComponent("gameprocess_log.txt"), atomically: true, encoding: .utf8)
        let driver = FakeLinuxSteamClientDriver(script: [["steam.exe", "shared.exe", "shared.exe"]])
        let model = LinuxSteamClientOrchestrator(
            containerURL: container,
            driver: driver,
            timing: LinuxSteamFixture.patient
        )
        defer { model.stop() }
        model.startTracking(games: games)
        await LinuxSteamFixture.eventually("Only the owning AppID should run") { model.runningAppIds == [20] }
        await model.stop(games[0])
        #expect(driver.killed.isEmpty)
        await model.stop(games[1])
        #expect(driver.killed == [102])
    }

    @Test(arguments: [1, 2])
    func queryFailureNeverStartsAnotherClient(failures: Int) async throws {
        let made = try LinuxSteamFixture.makeContainer()
        let container = made.container
        let games = made.games
        defer { try? FileManager.default.removeItem(at: container) }
        let driver = FakeLinuxSteamClientDriver(script: [["steam.exe", "game1.exe"]])
        driver.queryFailures = failures
        let model = LinuxSteamClientOrchestrator(
            containerURL: container,
            driver: driver,
            timing: LinuxSteamFixture.fast
        )
        defer { model.stop() }
        model.launch(games[0])
        await LinuxSteamFixture.awaitIdle(model)
        #expect(driver.startClientCalls == 0)
        #expect(driver.launched.count == (failures == 1 ? 1 : 0))
        #expect((model.launchError != nil) == (failures == 2))
    }

    @Test func preparationDoesNotConsumeRetryOrConfirmationBudget() async throws {
        var attempts = 0
        var handedOff = false
        var polls = 0
        let appeared = try await LinuxSteamGameLaunchMonitor.wait(
            timeout: 0.2,
            retryDelay: 0.01,
            pollInterval: .milliseconds(5),
            launch: { _, submit in
                attempts += 1
                return Task {
                    try await Task.sleep(for: .milliseconds(250))
                    handedOff = true
                    submit()
                    return 0
                }
            },
            isRunning: {
                #expect(handedOff)
                polls += 1
                return polls >= 2
            },
            accepted: { false },
            prepareRetry: {}
        )
        #expect(appeared)
        #expect(attempts == 1)
    }

    @Test func failureBeforeHandoffSurfacesWithoutPolling() async throws {
        await #expect(throws: LinuxSteamError.clientNotReady) {
            _ = try await LinuxSteamGameLaunchMonitor.wait(
                launch: { _, _ in Task { throw LinuxSteamError.clientNotReady } },
                isRunning: {
                    Issue.record("Polled before submission")
                    return false
                },
                accepted: { false },
                prepareRetry: {}
            )
        }
    }

    @Test func cancellationStopsUnsubmittedPreparation() async throws {
        var preparing: Task<Int32, any Error>?
        let monitor = Task {
            try await LinuxSteamGameLaunchMonitor.wait(
                launch: { _, _ in
                    let task = Task<Int32, any Error> {
                        try await Task.sleep(for: .seconds(60))
                        throw LinuxSteamError.clientTimeout
                    }
                    preparing = task
                    return task
                },
                isRunning: { false },
                accepted: { false },
                prepareRetry: {}
            )
        }
        await LinuxSteamFixture.eventually("Preparation started") { preparing != nil }
        monitor.cancel()
        await #expect(throws: CancellationError.self) { _ = try await monitor.value }
        #expect(preparing?.isCancelled == true)
    }

    private final class PreparationProbeDriver: LinuxWineSteamClientDriver {
        var listCalls = 0

        override func processList() async throws -> [ProcessRecord] {
            listCalls += 1
            return [ProcessRecord(pid: 100, name: "steam.exe", memory: "0", kind: "app", source: "untracked")]
        }
    }

    @Test func coldStartWaitsForNewBootstrapSessionBeforeQueryingProcesses() async throws {
        let fixture = try FakeSteamWineHost()
        defer { fixture.cleanup() }
        let logs = fixture.steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let bootstrap = logs.appendingPathComponent("bootstrap_log.txt")
        try "[2026-10-20 09:00:00] Startup - Steam Client launched with: steam.exe\n"
            .write(to: bootstrap, atomically: true, encoding: .utf8)
        let driver = PreparationProbeDriver(
            containerURL: fixture.container,
            logDirectory: fixture.root,
            resolveHost: { _ in fixture.host },
            resolveContext: { LinuxSteamLaunchContext(host: fixture.host, engine: nil, overrides: [:], lease: nil) },
            clientStarter: { _, _, _ in Task {} }
        )
        driver.startClient(steamExe: fixture.steamRoot.appendingPathComponent("steam.exe"))
        #expect(try await driver.waitForClientProcess(timeout: 0, pollInterval: .milliseconds(1)) == false)
        #expect(driver.listCalls == 0)
        try "[2026-10-20 09:01:00] Startup - Steam Client launched with: steam.exe\n"
            .write(to: bootstrap, atomically: true, encoding: .utf8)
        #expect(try await driver.waitForClientProcess(timeout: 0, pollInterval: .milliseconds(1)))
        #expect(driver.listCalls == 1)
        driver.shutdown()
    }

    @Test func failedPreparationStopsClientWaitImmediately() async throws {
        let fixture = try FakeSteamWineHost()
        defer { fixture.cleanup() }
        let driver = LinuxWineSteamClientDriver(
            containerURL: fixture.container,
            logDirectory: fixture.root,
            resolveHost: { _ in fixture.host },
            resolveContext: { LinuxSteamLaunchContext(host: fixture.host, engine: nil, overrides: [:], lease: nil) },
            clientStarter: { _, _, onFailure in
                Task { onFailure(LinuxSteamError.launchRequestFailed(code: 42)) }
            }
        )
        driver.startClient(steamExe: fixture.steamRoot.appendingPathComponent("steam.exe"))
        await #expect(throws: LinuxSteamError.launchRequestFailed(code: 42)) {
            _ = try await driver.waitForClientProcess(timeout: 1, pollInterval: .milliseconds(5))
        }
        driver.shutdown()
    }

    @Test func steamLogWakesLaunchAndEndsActivityWithOneSnapshotPerBurst() async throws {
        let fixture = try FakeSteamWineHost(games: [10])
        defer { fixture.cleanup() }
        let logs = fixture.steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        let stamp = "[2026-12-17 13:47:09] "
        try Data("\(stamp)Startup - Steam Client launched with: steam.exe\n".utf8)
            .write(to: logs.appendingPathComponent("bootstrap_log.txt"))
        let log = logs.appendingPathComponent("gameprocess_log.txt")
        try Data("\(stamp)Remove 10 from running list\n".utf8).write(to: log)
        let writer = try FileHandle(forWritingTo: log)
        defer { try? writer.close() }
        try writer.seekToEnd()
        let entry = LibraryEntry(
            id: "steam:\(fixture.container.path):10",
            name: fixture.games[0].name,
            iconURL: nil,
            bottleURL: fixture.container,
            source: .steam,
            launch: .steam(appID: 10)
        )
        let steam = FakeLinuxSteamClientDriver(script: [["steam.exe"]])
        let driver = LinuxWineRuntimeDriver(host: fixture.host, logDirectory: fixture.root)
        driver.automaticallyPolls = false
        driver.steamDriverFactory = { _ in steam }
        driver.steamTiming = .init(pollInterval: .seconds(60), trackingInterval: .seconds(60), snapshotLifetime: 60)
        let runtime = LibraryRuntimeController(driver: driver)
        defer { runtime.stopTracking() }
        #expect(runtime.capabilities(for: entry) == [.launch, .cancelLaunch, .stop])
        await runtime.configure(entries: [entry], containerURL: fixture.container)
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await LinuxSteamFixture.eventually("Submitted") { steam.launched == [10] }
        let baseline = steam.listCalls
        steam.script = [["steam.exe", "game1.exe"]]
        try writer.write(contentsOf: Data("\(stamp)AppID 10 adding PID 101 as a tracked process \"game1.exe\"\n".utf8))
        await LinuxSteamFixture.eventually("Confirmed without polling", timeout: .seconds(3)) {
            runtime.state.observation.runningEntryIDs.contains(entry.id)
                && runtime.state.launch.steamPhases[fixture.container]?.isEmpty == true
        }
        #expect(steam.listCalls == baseline + 1)
        steam.script = [["steam.exe"]]
        let exit = "\(stamp)AppID 10 no longer tracking PID 101, exit code 0\n\(stamp)Remove 10 from running list\n"
        try writer.write(contentsOf: Data(exit.utf8))
        await LinuxSteamFixture.eventually("Both states cleared", timeout: .seconds(3)) {
            runtime.state.launch.state(for: entry) == .idle
                && runtime.state.observation.endedEntryIDs.contains(entry.id)
        }
        #expect(steam.listCalls == baseline + 2)
    }

    @Test func steamOwnedPIDDoesNotLightUpSameNamedFolderGame() async throws {
        let fixture = try FakeSteamWineHost(games: [10])
        defer { fixture.cleanup() }
        try Data().write(to: fixture.games[0].installURL.appendingPathComponent("shared.exe"))
        let folder = fixture.container.appendingPathComponent("drive_c/Games/Other")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let folderExe = folder.appendingPathComponent("shared.exe")
        try Data().write(to: folderExe)
        let logs = fixture.steamRoot.appendingPathComponent("logs")
        try FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
        try "[2026-12-17 11:48:29] Startup - Steam Client launched with: steam.exe\n"
            .write(to: logs.appendingPathComponent("bootstrap_log.txt"), atomically: true, encoding: .utf8)
        try #"[2026-12-17 11:48:40] AppID 10 adding PID 101 as a tracked process "C:\game\shared.exe""#
            .write(to: logs.appendingPathComponent("gameprocess_log.txt"), atomically: true, encoding: .utf8)
        try Data(
            "\"steam.exe\",\"100\",\"Console\",\"1\",\"100 K\"\n\"shared.exe\",\"101\",\"Console\",\"1\",\"200 K\"\n"
                .utf8
        )
        .write(to: fixture.container.appendingPathComponent("tasklist.csv"))
        try Data().write(to: fixture.container.appendingPathComponent("server-running"))

        let steamEntry = LibraryEntry(
            id: "steam:\(fixture.container.path):10",
            name: fixture.games[0].name,
            iconURL: nil,
            bottleURL: fixture.container,
            source: .steam,
            launch: .steam(appID: 10)
        )
        let folderEntry = LibraryEntry(
            id: "folder:\(folder.path)",
            name: "Other",
            iconURL: nil,
            bottleURL: fixture.container,
            source: .folder,
            launch: .program(folder)
        )
        let driver = LinuxWineRuntimeDriver(host: fixture.host, logDirectory: fixture.root)
        driver.automaticallyPolls = false
        await driver.configure(entries: [steamEntry, folderEntry], containerURL: fixture.container)
        await driver.poll()
        #expect(driver.snapshot.observation.runningEntryIDs == [steamEntry.id])
        driver.stopTracking()
    }

    @Test func endToEndColdStartLaunchAndStopWithLinuxWineHost() async throws {
        let fixture = try FakeSteamWineHost(games: [10])
        defer { fixture.cleanup() }
        try Data("\"steam.exe\",\"100\",\"Console\",\"1\",\"100 K\"\n".utf8)
            .write(to: fixture.container.appendingPathComponent("after-kill-tasklist.csv"))

        let entry = LibraryEntry(
            id: "steam:\(fixture.container.path):10",
            name: fixture.games[0].name,
            iconURL: nil,
            bottleURL: fixture.container,
            source: .steam,
            launch: .steam(appID: 10)
        )
        let driver = LinuxWineRuntimeDriver(host: fixture.host, logDirectory: fixture.root)
        driver.automaticallyPolls = false
        driver.steamTiming = LinuxSteamFixture.fast
        let runtime = LibraryRuntimeController(driver: driver)
        defer { runtime.stopTracking() }
        await runtime.configure(entries: [entry], containerURL: fixture.container)
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await LinuxSteamFixture.eventually("Steam game launched and confirmed via fake Wine", timeout: .seconds(5)) {
            runtime.state.launch.state(for: entry) == .running
                && runtime.state.launch.steamPhases[fixture.container]?.isEmpty == true
        }
        let invocations = try String(
            contentsOf: fixture.container.appendingPathComponent("wine-invocations.log"),
            encoding: .utf8
        )
        #expect(invocations.contains("-silent"))
        #expect(invocations.contains("-applaunch 10"))

        await runtime.stop(entry)
        await LinuxSteamFixture.eventually("Steam game stopped via taskkill", timeout: .seconds(3)) {
            runtime.state.launch.state(for: entry) == .idle
        }
        let kills = try String(
            contentsOf: fixture.container.appendingPathComponent("taskkill.log"),
            encoding: .utf8
        )
        #expect(kills.contains("/PID 101 /F"))
    }

    @Test func waitShowsClientAfterDelayAndFailsImmediatelyOnStartupError() async throws {
        let made = try LinuxSteamFixture.makeContainer()
        let container = made.container
        let steamRoot = made.steamRoot
        defer { try? FileManager.default.removeItem(at: container) }
        var shown = 0
        var shouldFail = false
        await #expect(throws: LinuxSteamError.launchRequestFailed(code: 9)) {
            try await LinuxSteamClientReadiness.wait(
                steamRoot: steamRoot,
                timeout: 2,
                pollInterval: .milliseconds(10),
                showClientDelay: .milliseconds(15),
                showClient: {
                    shown += 1
                    shouldFail = true
                },
                checkStartup: {
                    if shouldFail { throw LinuxSteamError.launchRequestFailed(code: 9) }
                }
            )
        }
        #expect(shown == 1)
    }

    @Test func retryFiresOnceWhenUnacceptedAndNeverWhenAccepted() async throws {
        var unacceptedAttempts = 0
        var prepared = 0
        let appeared = try await LinuxSteamGameLaunchMonitor.wait(
            timing: .init(
                timeout: 0.25,
                retryDelay: 0.02,
                pollInterval: .milliseconds(10),
                clock: AdvancingSteamPollClock()
            ),
            launch: { _, submit in
                unacceptedAttempts += 1
                submit()
                return nil
            },
            isRunning: { unacceptedAttempts >= 2 },
            accepted: { false },
            prepareRetry: { prepared += 1 }
        )
        #expect(appeared)
        #expect(prepared == 1)
        #expect(unacceptedAttempts == 2)

        var acceptedAttempts = 0
        let timedOut = try await LinuxSteamGameLaunchMonitor.wait(
            timing: .init(
                timeout: 0.08,
                retryDelay: 0.01,
                pollInterval: .milliseconds(10),
                clock: AdvancingSteamPollClock()
            ),
            launch: { _, submit in
                acceptedAttempts += 1
                submit()
                return nil
            },
            isRunning: { false },
            accepted: { true },
            prepareRetry: { Issue.record("Accepted launch must not prepare retry") }
        )
        #expect(!timedOut)
        #expect(acceptedAttempts == 1)
    }

    @Test func snapshotCoalescesConcurrentReadsAndRespectsLifetime() async throws {
        let made = try LinuxSteamFixture.makeContainer()
        let container = made.container
        defer { try? FileManager.default.removeItem(at: container) }
        let driver = FakeLinuxSteamClientDriver(script: [["steam.exe"]])
        driver.listDelay = .milliseconds(30)
        var timing = LinuxSteamFixture.patient
        timing.snapshotLifetime = 0.03
        let model = LinuxSteamClientOrchestrator(containerURL: container, driver: driver, timing: timing)
        defer { model.stop() }

        async let first = model.runningProcesses()
        async let second = model.runningProcesses()
        let (one, two) = try await (first, second)
        #expect(driver.listCalls == 1)
        #expect(one.map(\.name) == two.map(\.name))

        try await Task.sleep(for: .milliseconds(50))
        _ = try await model.runningProcesses()
        #expect(driver.listCalls == 2)
    }

    @Test func compositeDriverDelegatesSteamCapabilitiesAndCancellation() async throws {
        let fixture = try FakeSteamWineHost(games: [10])
        defer { fixture.cleanup() }
        let entry = LibraryEntry(
            id: "steam:\(fixture.container.path):10",
            name: fixture.games[0].name,
            iconURL: nil,
            bottleURL: fixture.container,
            source: .steam,
            launch: .steam(appID: 10)
        )
        let steam = FakeLinuxSteamClientDriver(script: [["steam.exe"]])
        let wineDriver = LinuxWineRuntimeDriver(host: fixture.host, logDirectory: fixture.root)
        wineDriver.automaticallyPolls = false
        wineDriver.steamDriverFactory = { _ in steam }
        wineDriver.steamTiming = LinuxSteamFixture.patient
        let composite = CompositeRuntimeDriver(
            wineDriver: wineDriver,
            nativeEngines: NativeEngineStore(registryURL: fixture.root.appendingPathComponent("Registry.plist")),
            logsDirectory: fixture.root
        )
        let runtime = LibraryRuntimeController(driver: composite)
        defer { runtime.stopTracking() }

        #expect(runtime.capabilities(for: entry) == [.launch, .cancelLaunch, .stop])
        await runtime.configure(entries: [entry], containerURL: fixture.container)
        runtime.launch(LibraryLaunchRequest(entry: entry))
        await LinuxSteamFixture.eventually("Launch entered launching phase") {
            runtime.state.launch.state(for: entry) == .launching
        }
        runtime.cancelLaunch(for: entry)
        await LinuxSteamFixture.eventually("Cancelled launch returned to idle") {
            runtime.state.launch.state(for: entry) == .idle
        }
    }
}
