//
//  LinuxSteamClientOrchestrator.swift
//  WhiskyApplication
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
import WhiskyBridgeProtocol
import WhiskyCore

/// Runs Steam games through a Linux Wine container's Windows Steam client:
/// ensures the client is up silently, waits for session readiness, fires
/// `-applaunch`, confirms via PID-corroborated ownership and log-driven
/// snapshots, and tracks running/exit state with conservative retries.
@MainActor
public final class LinuxSteamClientOrchestrator {
    public typealias Phase = SteamLaunchPhase

    /// Waits and intervals, injectable so tests do not sit through them.
    public struct Timing: Sendable {
        public var clientReadyTimeout: TimeInterval = 150
        public var launchGrace: TimeInterval = 120
        public var pollInterval: Duration = .seconds(2)
        public var trackingInterval: Duration = .seconds(20)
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

    public private(set) var phases: [Int: Phase] = [:] {
        didSet {
            if phases != oldValue { onPhasesChanged?(phases) }
        }
    }

    public private(set) var runningAppIds: Set<Int> = [] {
        didSet {
            if runningAppIds != oldValue { onRunningChanged?(runningAppIds) }
        }
    }

    public var launchError: String? {
        didSet {
            if let launchError { onLaunchError?(launchError) }
        }
    }

    public var onPhasesChanged: (([Int: Phase]) -> Void)?
    public var onRunningChanged: ((Set<Int>) -> Void)?
    public var onLaunchError: ((String) -> Void)?
    var onSteamSample: (([ProcessRecord], LinuxSteamProcessOwnership, Set<Int>) -> Void)?

    let containerURL: URL
    let driver: any LinuxSteamClientDriverProtocol
    let timing: Timing

    var isStartingClient: Bool { clientStartup != nil }

    private var trackingTask: Task<Void, Never>?
    private var trackingSleep: Task<Void, Never>?
    private var logWatcher: LinuxSteamGameLogWatcher?
    private var changedApps = Set<Int>()
    private var removalHints = Set<Int>()
    private var confirmations: [Int: AsyncStream<Void>.Continuation] = [:]
    private var executableNamesByAppId: [Int: Set<String>] = [:]
    private var installedExecutableNamesByAppId: [Int: Set<String>] = [:]
    private var trackedGames: [SteamGame] = []
    /// The in-flight client startup, shared by every concurrent launch.
    private var clientStartup: Task<Void, any Error>?
    private var startupID: UUID?
    private var launchTasks: [Int: Task<Void, Never>] = [:]
    private var launchIDs: [Int: UUID] = [:]
    var processSnapshot: (processes: [ProcessRecord], taken: Date)?
    var snapshotRead: Task<[ProcessRecord], any Error>?

    public init(
        containerURL: URL,
        driver: any LinuxSteamClientDriverProtocol,
        timing: Timing = Timing()
    ) {
        self.containerURL = containerURL
        self.driver = driver
        self.timing = timing
    }

    /// Launches a game via `-applaunch`, bringing the client up first if needed.
    public func launch(_ game: SteamGame, lifetime: (any Sendable)? = nil) {
        guard phases[game.appId] == nil else { return }
        let requestID = UUID()
        launchIDs[game.appId] = requestID
        phases[game.appId] = .startingClient
        launchTasks[game.appId] = Task {
            defer { withExtendedLifetime(lifetime) {} }
            await performLaunch(game, requestID: requestID)
        }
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

    /// Watch Steam's per-container process log, even for games launched outside Maltoria.
    public func startTracking(games: [SteamGame]) {
        stopWatching()
        trackedGames = games
        installedExecutableNamesByAppId = [:]
        for game in games {
            installedExecutableNamesByAppId[game.appId] = SteamLibrary.executableNames(under: game.installURL)
        }
        refreshExecutableNames()
        if let root = SteamLibrary.detectInstall(bottleURL: containerURL) {
            let logs = LinuxSteamClientReadiness.logsDirectory(steamRoot: root)
            logWatcher = LinuxSteamGameLogWatcher(logs: logs) { [weak self] event in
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
        let sleeper = Task<Void, Never> { try? await Task.sleep(for: delay) }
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
            if let selected = try? LinuxSteamGameProgram.selectedURL(
                appID: game.appId, installURL: game.installURL, bottleURL: containerURL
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

    /// Cancels any in-flight launch for the game, asks its corroborated running
    /// processes to close, then refreshes the running state.
    public func stop(_ game: SteamGame) async {
        cancelLaunch(appID: game.appId)
        refreshExecutableNames()
        let installed = executableNames(for: game)
        let names = executableNamesByAppId[game.appId] ?? installed
        guard let processes = try? await runningProcesses() else { return }
        let ownership = await LinuxSteamProcessOwnership.read(bottleURL: containerURL, processes: processes)
        // A writable Steam log must not authorize stopping an arbitrary process.
        for process in processes where ownership.matches(process, appID: game.appId, names: names) {
            guard installed.contains(process.name.lowercased())
                || ownership.isInstalledChild(process, game: game, bottleURL: containerURL)
            else { continue }
            await driver.killProcess(winePID: process.pid)
        }
        processSnapshot = nil
        await refreshRunningState(changes: [game.appId], removed: [game.appId])
    }

    /// Stops process tracking, cancels in-flight launches, and releases driver state.
    public func stop() {
        stopWatching()
        for task in launchTasks.values {
            task.cancel()
        }
        launchTasks.removeAll()
        for continuation in confirmations.values {
            continuation.finish()
        }
        confirmations.removeAll()
        launchIDs.removeAll()
        phases.removeAll()
        clientStartup?.cancel()
        clientStartup = nil
        startupID = nil
        driver.cancelClientStartup()
        driver.shutdown()
    }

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

        guard let steamRoot = SteamLibrary.detectInstall(bottleURL: containerURL) else {
            launchError = LinuxSteamError.steamNotInstalled.errorDescription
            return
        }
        let steamExe = CaseInsensitivePath.resolve(base: steamRoot, components: ["steam.exe"])

        do {
            try await ensureClientRunning(steamExe: steamExe)
            try Task.checkCancellation()
            phases[game.appId] = .launching
            logWatcher?.repairIfNeeded()
            if !changedApps.isEmpty { trackingSleep?.cancel() }
            let appeared = try await launchAndConfirm(game)
            try Task.checkCancellation()
            if appeared {
                runningAppIds.insert(game.appId)
            } else {
                launchError = LinuxSteamError.launchTimeout.errorDescription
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
            try await waitForClientReadiness()
            try Task.checkCancellation()
            return
        }
        try Task.checkCancellation()

        driver.startClient(steamExe: steamExe)

        if try await driver.waitForClientProcess(
            timeout: timing.clientReadyTimeout,
            pollInterval: timing.pollInterval
        ) {
            try await waitForClientReadiness()
            try Task.checkCancellation()
            return
        }
        try Task.checkCancellation()
        throw LinuxSteamError.clientTimeout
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
        return try await LinuxSteamGameLaunchMonitor.wait(
            timeout: timing.launchGrace,
            retryDelay: timing.retryDelay,
            pollInterval: timing.pollInterval,
            confirmed: confirmed,
            launch: { _, onRequest in
                try self.driver.launchGame(game) { [weak self] in
                    if self?.launchIDs[game.appId] == requestID { self?.confirmations[game.appId] = signal }
                    onRequest()
                }
            },
            isRunning: {
                let processes = try await self.runningProcesses()
                let ownership = await LinuxSteamProcessOwnership.read(
                    bottleURL: self.containerURL, processes: processes
                )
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
        // Tracking must not create tasklist.exe during client preparation.
        guard clientStartup == nil else { return }
        refreshExecutableNames()
        guard let processes = try? await runningProcesses() else { return }
        let ownership = await LinuxSteamProcessOwnership.read(bottleURL: containerURL, processes: processes)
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

extension LinuxSteamClientOrchestrator {
    private func executableNames(for game: SteamGame) -> Set<String> {
        let selected = try? LinuxSteamGameProgram.selectedURL(
            appID: game.appId, installURL: game.installURL, bottleURL: containerURL
        )
        return SteamLibrary.executableNames(under: game.installURL, selectedURL: selected)
    }

    func runningImageNames() async throws -> Set<String> {
        try await Set(runningProcesses().map { $0.name.lowercased() })
    }

    /// One process list per ``Timing/snapshotLifetime``, and one read at a
    /// time: a caller arriving while a read is in flight awaits that read.
    func runningProcesses() async throws -> [ProcessRecord] {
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
