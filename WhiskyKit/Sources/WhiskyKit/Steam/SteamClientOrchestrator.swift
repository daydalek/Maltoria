// swiftlint:disable file_length
//
//  SteamClientOrchestrator.swift
//  WhiskyKit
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

import Combine
import Foundation
import os.log
import WhiskyCore

public enum SteamOrchestratorError: LocalizedError, Equatable {
    /// steam.exe did not appear in the process list within the ready timeout.
    case clientTimeout
    /// The bottle no longer contains a Steam installation.
    case steamNotInstalled
    case clientNotReady
    /// The launch command exited early with a non-zero exit code.
    case launchRequestFailed(code: Int32)

    public var errorDescription: String? {
        switch self {
        case .clientTimeout:
            String(localized: "steam.client.timeout")
        case .steamNotInstalled:
            String(localized: "steam.client.missing")
        case .clientNotReady:
            String(localized: "steam.client.notReady")
        case let .launchRequestFailed(code):
            "Steam launch request failed with code \(code)"
        }
    }
}

/// Runs Steam games through the Windows Steam client without making the user
/// look at it: ensures the client is up (silently), fires `-applaunch`, and
/// watches for the game process to actually appear.
///
/// The side effects go through a ``SteamClientDriver``; this type owns the
/// sequencing. Three pieces of it are the reason it lives in the kit:
///
/// - **Single-flight client startup.** Concurrent launches await one startup
///   attempt instead of each racing to start their own client.
/// - **Per-game phases.** The launch grace period runs for up to two minutes,
///   and starting a second game while the first precompiles shaders is normal.
/// - **One short-lived process snapshot.** Log changes wake the status watch;
///   periodic reconciliation covers missed events and concurrent reads coalesce.
@MainActor
public final class SteamClientOrchestrator: ObservableObject {
    public typealias Phase = SteamLaunchPhase

    /// The waits and intervals, injectable so tests do not sit through them.
    public struct Timing: Sendable {
        /// How long to wait for steam.exe after starting the client.
        public var clientReadyTimeout: TimeInterval = 150
        /// Steam forks the game and the -applaunch invocation returns
        /// immediately; shader precompilation can hold the real game process
        /// back for a long time. Lutris ships 120 seconds for this same wait.
        public var launchGrace: TimeInterval = 120
        /// How often a wait re-reads the process list.
        public var pollInterval: Duration = .seconds(2)
        /// How often running-state tracking re-reads the process list.
        public var trackingInterval: Duration = .seconds(20)
        /// How long one process snapshot answers for.
        public var snapshotLifetime: TimeInterval = 1
        public var retryDelay: TimeInterval = 10

        public init(
            clientReadyTimeout: TimeInterval = 150,
            launchGrace: TimeInterval = 120,
            pollInterval: Duration = .seconds(2),
            trackingInterval: Duration = .seconds(20),
            snapshotLifetime: TimeInterval = 1,
            retryDelay: TimeInterval = 10
        ) {
            self.clientReadyTimeout = clientReadyTimeout
            self.launchGrace = launchGrace
            self.pollInterval = pollInterval
            self.trackingInterval = trackingInterval
            self.snapshotLifetime = snapshotLifetime
            self.retryDelay = retryDelay
        }
    }

    /// Where each in-flight launch is, keyed by App ID.
    @Published public private(set) var phases: [Int: Phase] = [:]
    /// App IDs whose executables are currently in the bottle's process list.
    @Published public private(set) var runningAppIds: Set<Int> = []
    @Published public var launchError: String?

    let bottle: Bottle
    let driver: SteamClientDriver
    let timing: Timing

    private var trackingTask: Task<Void, Never>?
    private var trackingSleep: Task<Void, Never>?
    private var logWatcher: SteamGameLogWatcher?
    private var changedApps = Set<Int>()
    private var removalHints = Set<Int>()
    private var confirmations: [Int: AsyncStream<Void>.Continuation] = [:]
    var onSteamSample: (([WineProcess], SteamProcessOwnership, Set<Int>) -> Void)?
    // Test seams for observing a native log read and driving a periodic wake.
    var onSteamLogRead: (() -> Void)?
    var makeTrackingSleep: ((Duration) -> Task<Void, Never>)?
    private var executableNamesByAppId: [Int: Set<String>] = [:]
    private var installedExecutableNamesByAppId: [Int: Set<String>] = [:]
    private var trackedGames: [SteamGame] = []
    /// The in-flight client startup, shared by every concurrent launch.
    private var clientStartup: Task<Void, Error>?
    private var startupID: UUID?
    private var launchTasks: [Int: Task<Void, Never>] = [:]
    private var launchIDs: [Int: UUID] = [:]
    var processSnapshot: (processes: [WineProcess], taken: Date)?
    var snapshotRead: Task<[WineProcess], Error>?

    /// - Parameters:
    ///   - bottle: The bottle whose Steam client this drives.
    ///   - driver: The side-effect boundary; defaults to Wine.
    ///   - timing: Waits and intervals; defaults are the production values.
    public init(bottle: Bottle, driver: SteamClientDriver? = nil, timing: Timing = Timing()) {
        self.bottle = bottle
        self.driver = driver ?? WineSteamClientDriver(bottle: bottle)
        self.timing = timing
    }

    /// Launches a game via `-applaunch`, bringing the client up first if needed.
    ///
    /// Owns the task rather than the caller so ``stop()`` can cancel a launch
    /// still inside its grace period.
    public func launch(_ game: SteamGame) {
        guard phases[game.appId] == nil else { return }
        let requestID = UUID()
        launchIDs[game.appId] = requestID
        phases[game.appId] = .startingClient
        launchTasks[game.appId] = Task { await performLaunch(game, requestID: requestID) }
    }

    /// Cancel only this request, never Steam or an already-running game.
    public func cancelLaunch(appID: Int) {
        let hadLaunch = launchTasks[appID] != nil || phases[appID] != nil
        launchTasks[appID]?.cancel()
        confirmations.removeValue(forKey: appID)?.finish()
        launchTasks[appID] = nil
        launchIDs[appID] = nil
        phases[appID] = nil
        if hadLaunch, launchTasks.isEmpty {
            clientStartup?.cancel()
            driver.cancelClientStartup()
        }
    }

    /// Watch Steam's per-bottle process log, even for games launched outside Maltoria.
    public func startTracking(games: [SteamGame]) {
        stopWatching()
        trackedGames = games
        installedExecutableNamesByAppId = [:]
        for game in games {
            installedExecutableNamesByAppId[game.appId] = SteamLibrary.executableNames(under: game.installURL)
        }
        refreshExecutableNames()
        if let root = SteamLibrary.detectInstall(bottleURL: bottle.url) {
            logWatcher = SteamGameLogWatcher(
                logs: root.appendingPathComponent("logs"), onRead: onSteamLogRead
            ) { [weak self] event in
                guard let self, executableNamesByAppId[event.appID] != nil else { return }
                changedApps.insert(event.appID)
                switch event.change {
                case .removed: removalHints.insert(event.appID)
                case .added: removalHints.remove(event.appID)
                case .untracked: break
                }
                trackingSleep?.cancel()
            }
        }
        trackingTask = Task { [weak self] in
            while !Task.isCancelled {
                await self?.trackChanges()
                guard !Task.isCancelled, let sleeper = self?.nextTrackingSleep() else { return }
                await sleeper.value
            }
        }
    }

    private func stopWatching() {
        logWatcher?.stop()
        logWatcher = nil
        trackingSleep?.cancel()
        trackingSleep = nil
        trackingTask?.cancel()
        trackingTask = nil
        changedApps.removeAll()
        removalHints.removeAll()
    }

    private func nextTrackingSleep() -> Task<Void, Never> {
        let fallback = logWatcher?.watchingFile != true && !runningAppIds.isEmpty
        let interval = fallback ? min(timing.pollInterval, timing.trackingInterval) : timing.trackingInterval
        let delay = changedApps.isEmpty || clientStartup != nil ? interval : .zero
        let sleeper = makeTrackingSleep?(delay) ?? Task<Void, Never> { try? await Task.sleep(for: delay) }
        trackingSleep = sleeper
        return sleeper
    }

    private func trackChanges() async {
        logWatcher?.repairIfNeeded()
        guard clientStartup == nil else { return }
        if !changedApps.isEmpty {
            // Coalesce a launcher handoff or a burst of PID removals into one
            // observation. A read begun before the write cannot confirm it.
            do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
            if let snapshotRead { _ = await snapshotRead.result }
            guard !Task.isCancelled, clientStartup == nil else { return }
            processSnapshot = nil
        }
        let changes = changedApps
        let removed = removalHints
        changedApps.removeAll()
        removalHints.removeAll()
        await refreshRunningState(changes: changes, removed: removed)
        // Steam may write "Remove" just before the process disappears. Check
        // once more, unless a later log event already scheduled a fresh read.
        let uncertain = removed.intersection(runningAppIds)
        guard !uncertain.isEmpty, changedApps.isEmpty else { return }
        do { try await Task.sleep(for: .milliseconds(350)) } catch { return }
        guard changedApps.isEmpty else { return }
        processSnapshot = nil
        await refreshRunningState(changes: uncertain, removed: uncertain)
    }

    private func refreshExecutableNames() {
        executableNamesByAppId = installedExecutableNamesByAppId
        for game in trackedGames {
            if let selected = try? SteamGameProgram.selectedURL(
                appID: game.appId, installURL: game.installURL, bottleURL: bottle.url
            ) {
                executableNamesByAppId[game.appId, default: []].insert(selected.lastPathComponent.lowercased())
            }
        }
        var seen = Set<String>()
        var shared = Set<String>()
        for names in executableNamesByAppId.values {
            shared.formUnion(seen.intersection(names))
            seen.formUnion(names)
        }
        executableNamesByAppId = executableNamesByAppId.mapValues { $0.subtracting(shared) }
    }

    /// Cancels any in-flight launch for the game, asks its running processes to
    /// close, then refreshes the running state.
    public func stop(_ game: SteamGame) async {
        cancelLaunch(appID: game.appId)
        refreshExecutableNames()
        let installed = executableNames(for: game)
        let names = executableNamesByAppId[game.appId] ?? installed
        guard let processes = try? await runningProcesses() else { return }
        let ownership = await SteamProcessOwnership.read(bottleURL: bottle.url, processes: processes)
        // A writable Steam log must not authorize stopping an arbitrary process.
        for process in processes where ownership.matches(process, appID: game.appId, names: names) {
            guard installed.contains(process.imageName.lowercased())
                || ownership.isInstalledChild(process, game: game, bottleURL: bottle.url)
            else { continue }
            await driver.killProcess(winePID: process.winePID)
        }
        processSnapshot = nil
        await refreshRunningState()
    }

    /// Stops process tracking, cancels in-flight launches, and lets the driver
    /// release anything the ready hook started. Call when the owning view
    /// disappears.
    public func stop() {
        stopWatching()
        for task in launchTasks.values {
            task.cancel()
        }
        launchTasks.removeAll()
        confirmations.removeAll()
        launchIDs.removeAll()
        phases.removeAll()
        clientStartup?.cancel()
        clientStartup = nil
        startupID = nil
        driver.cancelClientStartup()
        driver.shutdown()
    }

    // Whether Play should apply Steam's launcher fixes to this bottle.
    //
    // Skipped in manual mode: the user picked that launcher and that compat
    // setting, and Play must not quietly overrule either. Skipped too when
    // the bottle is already configured for Steam, so a launch does not
    // re-persist settings it did not change.

    // MARK: - Launch sequence

    private func performLaunch(_ game: SteamGame, requestID: UUID) async {
        defer {
            if launchIDs[game.appId] == requestID {
                phases[game.appId] = nil
                launchTasks[game.appId] = nil
                launchIDs[game.appId] = nil
            }
        }

        guard !Task.isCancelled else { return }

        guard let steamRoot = SteamLibrary.detectInstall(bottleURL: bottle.url) else {
            launchError = SteamOrchestratorError.steamNotInstalled.errorDescription
            return
        }
        let steamExe = steamRoot.appending(path: "steam.exe")

        do {
            try await ensureClientRunning(steamExe: steamExe)
            try Task.checkCancellation()
            phases[game.appId] = .launching
            logWatcher?.repairIfNeeded()
            if !changedApps.isEmpty { trackingSleep?.cancel() }
            let appeared = try await launchAndConfirm(game)
            try Task.checkCancellation()
            Logger.wineKit.info("Steam AppID \(game.appId) process confirmed: \(appeared)")
            if appeared {
                runningAppIds.insert(game.appId)
            } else {
                launchError = String(localized: "steam.launch.timeout")
            }
        } catch is CancellationError {
            return
        } catch {
            if !Task.isCancelled {
                launchError = error.localizedDescription
            }
        }
    }

    private func ensureClientRunning(steamExe: URL) async throws {
        if let clientStartup, !clientStartup.isCancelled {
            return try await clientStartup.value
        }
        let id = UUID()
        let startup = Task { try await startClient(steamExe: steamExe) }
        startupID = id
        clientStartup = startup
        var completed = false
        defer {
            if startupID == id {
                if !completed {
                    driver.cancelClientStartup()
                }
                clientStartup = nil
                startupID = nil
            }
        }
        try await startup.value
        completed = true
    }

    private func startClient(steamExe: URL) async throws {
        try Task.checkCancellation()
        processSnapshot = nil
        if try await runningImageNames().contains("steam.exe") {
            Logger.wineKit.info("Steam already running; checking session readiness")
            try await waitForClientReadiness()
            try Task.checkCancellation()
            driver.clientDidBecomeReady()
            return
        }
        try Task.checkCancellation()

        if Self.shouldApplyLauncherFixes(settings: bottle.settings) {
            driver.applyLauncherFixes()
        }
        Logger.wineKit.info("Starting Steam silently; waiting for a new session")
        driver.startClient(steamExe: steamExe)

        if try await driver
            .waitForClientProcess(timeout: timing.clientReadyTimeout, pollInterval: timing.pollInterval) {
            try await waitForClientReadiness()
            try Task.checkCancellation()
            driver.clientDidBecomeReady()
            return
        }
        try Task.checkCancellation()
        throw SteamOrchestratorError.clientTimeout
    }

    private func waitForClientReadiness() async throws {
        try await driver.waitUntilReady { [weak self] state in
            guard let self, !state.canLaunch else { return }
            for appID in Array(self.phases.keys) where self.phases[appID] != .launching {
                self.phases[appID] = .waitingForClient
            }
        }
    }

    private func launchAndConfirm(_ game: SteamGame) async throws -> Bool {
        refreshExecutableNames()
        let names = executableNamesByAppId[game.appId] ?? executableNames(for: game)
        let requestID = launchIDs[game.appId]
        let (confirmed, signal) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        defer {
            signal.finish()
            if launchIDs[game.appId] == requestID { confirmations[game.appId] = nil }
        }
        return try await SteamGameLaunchMonitor.wait(
            timeout: timing.launchGrace, retryDelay: timing.retryDelay,
            pollInterval: timing.pollInterval, confirmed: confirmed,
            launch: { _, onRequest in
                try self.driver.launchGame(game) { [weak self] in
                    if self?.launchIDs[game.appId] == requestID { self?.confirmations[game.appId] = signal }
                    onRequest()
                }
            },
            isRunning: {
                let processes = try await self.runningProcesses()
                let ownership = await SteamProcessOwnership.read(bottleURL: self.bottle.url, processes: processes)
                return processes.contains { ownership.matches($0, appID: game.appId, names: names) }
            },
            accepted: { self.driver.launchWasAccepted(game) },
            prepareRetry: {
                try await self.driver.waitUntilReady { state in
                    guard !Task.isCancelled, self.phases[game.appId] != nil else { return }
                    self.phases[game.appId] = state.canLaunch ? .launching : .waitingForClient
                }
            }
        )
    }

    private func refreshRunningState(changes: Set<Int> = [], removed: Set<Int> = []) async {
        // Tracking must not create tasklist.exe during client preparation, even
        // though Wine's background services already show up in the host list.
        guard clientStartup == nil else { return }
        refreshExecutableNames()
        guard let processes = try? await runningProcesses() else { return }
        let ownership = await SteamProcessOwnership.read(bottleURL: bottle.url, processes: processes)
        guard !Task.isCancelled else { return }
        let running = Set(executableNamesByAppId.filter { appID, names in
            processes.contains { ownership.matches($0, appID: appID, names: names) }
        }.keys)
        if !changes.isEmpty {
            onSteamSample?(processes, ownership, removed.subtracting(running))
            for id in changes.intersection(running) {
                confirmations[id]?.yield()
            }
        }
        if runningAppIds != running { runningAppIds = running }
    }
}

// MARK: - Process snapshot

extension SteamClientOrchestrator {
    /// Helper to get executable names including any selectedURL
    private func executableNames(for game: SteamGame) -> Set<String> {
        let selected = try? SteamGameProgram.selectedURL(
            appID: game.appId, installURL: game.installURL, bottleURL: bottle.url
        )
        return SteamLibrary.executableNames(under: game.installURL, selectedURL: selected)
    }

    func runningImageNames() async throws -> Set<String> {
        try await Set(runningProcesses().map { $0.imageName.lowercased() })
    }

    /// One process list per ``Timing/snapshotLifetime``, and one read at a
    /// time: a caller arriving while a read is in flight awaits that read.
    func runningProcesses() async throws -> [WineProcess] {
        if let processSnapshot, Date().timeIntervalSince(processSnapshot.taken) < timing.snapshotLifetime {
            return processSnapshot.processes
        }
        if let snapshotRead {
            return try await snapshotRead.value
        }

        let read = Task {
            defer { snapshotRead = nil }
            let processes = try await driver.confirmedProcesses()
            processSnapshot = (processes, Date())
            return processes
        }
        snapshotRead = read
        return try await read.value
    }
}

extension SteamClientOrchestrator {
    public static func shouldApplyLauncherFixes(settings: BottleSettings) -> Bool {
        guard settings.launcherMode == .auto else { return false }
        return !(settings.launcherCompatibilityMode && settings.detectedLauncher == .steam)
    }
}
