//
//  LinuxWineRuntimeDriver.swift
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

/// Linux Wine runtime driver backed by a relocatable Wine runtime tree
/// (the ge-proton Linux build: `bin/wine`, `bin/wineserver`, bundled `lib`).
///
/// Windows process observations feed the shared state machine and activity store.
/// Each game is matched by its executable names and the user's launch selection.
@MainActor
public final class LinuxWineRuntimeDriver: LibraryRuntimeDriver {
    public private(set) var snapshot = LibraryRuntimeDriverSnapshot()
    private let channel = RuntimeEventChannel<LibraryRuntimeDriverEvent>()
    public let host: LinuxWineHost?
    private let engineStore: LinuxWineEngineStore?
    private let logDirectory: URL
    private var processes: [String: LinuxManagedProcess] = [:]
    private var leases: [String: LinuxWineEngineLease] = [:]
    private var entries: [String: LibraryEntry] = [:]
    private var observationTask: Task<Void, Never>?
    private var names: [String: Set<String>] = [:]
    private var selections: [URL: [String: String]] = [:]
    private var clocks: [URL: GameActivityClock] = [:]
    private var completions: [String: Date] = [:]
    private var histories: [String: LinuxProgramRunHistory] = [:]
    private let activity = LinuxActivityStore()
    private var polling = false
    private var steamClients: [URL: LinuxSteamClientOrchestrator] = [:]
    private var steamSampleRevision: [URL: UInt64] = [:]
    private var configurationIDs: [URL: UUID] = [:]
    var steamTiming = LinuxSteamClientOrchestrator.Timing()
    var steamDriverFactory: (@MainActor (URL) -> any LinuxSteamClientDriverProtocol)?
    var automaticallyPolls = true

    /// How long a fresh Wine process is watched for an immediate failure
    /// (missing libraries, an absent translator, a broken prefix).
    static let startupWindow: Duration = .seconds(3)

    public init(host: LinuxWineHost, logDirectory: URL = HostPaths.logs()) {
        self.host = host
        engineStore = nil
        self.logDirectory = logDirectory
    }

    public init(engineStore: LinuxWineEngineStore, logDirectory: URL = HostPaths.logs()) {
        host = nil
        self.engineStore = engineStore
        self.logDirectory = logDirectory
    }

    public convenience init?(runtimeURL: URL) {
        guard let host = LinuxWineHost(runtimeURL: runtimeURL) else { return nil }
        self.init(host: host)
    }

    public func events() -> AsyncStream<LibraryRuntimeDriverEvent> {
        channel.stream(replaying: [.changed(snapshot)])
    }

    public func capabilities(for entry: LibraryEntry) -> LibraryRuntimeCapabilities {
        switch entry.launch {
        case .program, .steam:
            [.launch, .cancelLaunch, .stop]
        }
    }

    public func retainContainers(_ urls: Set<URL>) {
        for url in steamClients.keys where !urls.contains(url) {
            removeSteamClient(at: url)
        }
        configurationIDs = configurationIDs.filter { urls.contains($0.key) }
        steamSampleRevision = steamSampleRevision.filter { urls.contains($0.key) }
        snapshot.steamPhases = snapshot.steamPhases.filter { urls.contains($0.key) }
        snapshot.steamRunning = snapshot.steamRunning.filter { urls.contains($0.key) }
        let retained = entries.filter { urls.contains($0.value.bottleURL) }
        snapshot.observation.endedEntryIDs = snapshot.observation.endedEntryIDs
            .intersection(retained.keys)
        snapshot.observation.completedAt = snapshot.observation.completedAt
            .filter { retained[$0.key] != nil }
        entries = entries.filter { urls.contains($0.value.bottleURL) || processes[$0.key] != nil }
        publish()
    }

    public func configure(entries newEntries: [LibraryEntry], containerURL: URL) async {
        let generation = UUID()
        configurationIDs[containerURL] = generation
        entries = entries.filter { $0.value.bottleURL != containerURL || processes[$0.key] != nil }
        for entry in newEntries where entry.bottleURL == containerURL {
            entries[entry.id] = entry
            let selected = executable(for: .init(entry: entry))
            names[entry.id] = await Task.detached {
                let launchOptions = (try? LibraryLaunchOptions.load(bottleURL: containerURL)) ?? LibraryLaunchOptions()
                let extraNames = Set(launchOptions.resolvedExecutables(for: entry, existingOnly: false).map {
                    $0.lastPathComponent.lowercased()
                })
                switch entry.launch {
                case let .program(url):
                    if entry.source == .folder {
                        return SteamLibrary.executableNames(under: url, selectedURL: selected).union(extraNames)
                    }
                    return Set([url.lastPathComponent.lowercased()]).union(extraNames)
                case let .steam(appID):
                    let game = SteamLibrary.enumerate(bottleURL: containerURL).first { $0.appId == appID }
                    let picked = game.flatMap {
                        try? LinuxSteamGameProgram.selectedURL(
                            appID: appID, installURL: $0.installURL, bottleURL: containerURL
                        )
                    }
                    return game.map { SteamLibrary.executableNames(under: $0.installURL, selectedURL: picked) } ?? []
                }
            }.value
        }
        guard configurationIDs[containerURL] == generation else { return }
        let games = SteamLibrary.enumerate(bottleURL: containerURL)
        if games.isEmpty {
            removeSteamClient(at: containerURL)
        } else {
            _ = steamClient(for: containerURL, games: games, refresh: true)
        }
        if automaticallyPolls, observationTask == nil {
            observationTask = Task { [weak self] in
                while !Task.isCancelled {
                    await self?.poll()
                    do { try await Task.sleep(for: .seconds(3)) } catch { return }
                }
            }
        }
        publish()
    }

    public func launchProgram(
        _ request: LibraryLaunchRequest, onStarted: @escaping @MainActor () -> Void
    ) async -> LaunchResult {
        let entry = request.entry
        var heldLease: LinuxWineEngineLease?
        do {
            let context = try resolveLaunchContext(for: entry.bottleURL)
            heldLease = context.lease
            let executable = try launchTarget(request, host: context.host)
            let configuration = try await LinuxLaunchConfiguration.load(
                container: entry.bottleURL,
                executable: executable,
                engine: context.engine,
                featureOverrides: context.overrides
            )
            try await LinuxWineConfiguration.prepare(container: entry.bottleURL, host: context.host)
            try Task.checkCancellation()
            let started = try spawn(
                entry,
                executable: executable,
                configuration: configuration,
                host: context.host,
                lease: context.lease,
                lifetime: request.lifetime
            )
            heldLease = nil
            let process = started.process, run = started.history, exit = started.exit
            do {
                let deadline = ContinuousClock.now + Self.startupWindow
                while ContinuousClock.now < deadline, exit.status == nil {
                    try await Task.sleep(for: .milliseconds(100))
                }
                try Task.checkCancellation()
            } catch {
                if process.isRunning {
                    process.terminate()
                }
                if let run = histories.removeValue(forKey: entry.id) {
                    try run.finish(exitCode: -1)
                }
                processes.removeValue(forKey: entry.id)
                leases.removeValue(forKey: entry.id)?.release()
                throw error
            }
            if let status = exit.status, status != 0 {
                throw BridgeFailure("launch_failed", "Wine exited with status \(status): \(Self.tail(of: run.log))")
            }
            onStarted()
            await poll()
            if exit.status == 0, !snapshot.observation.runningEntryIDs.contains(entry.id) {
                snapshot.observation.endedEntryIDs.insert(entry.id)
                snapshot.observation.completedAt[entry.id] = Date()
                snapshot.observation.revision &+= 1
                publish()
            }
            return .launchedSuccessfully(programName: entry.name)
        } catch {
            heldLease?.release()
            return .launchFailed(programName: entry.name, errorDescription: error.localizedDescription)
        }
    }

    private func resolveHost(for container: URL) throws -> LinuxWineHost {
        if let engineStore {
            do {
                return try engineStore.resolveHost(for: container).host
            } catch let error as LinuxWineEngineStoreError {
                throw BridgeFailure("runtime_unavailable", error.localizedDescription)
            }
        }
        guard let host else {
            throw BridgeFailure("runtime_unavailable", "The Wine runtime is unavailable")
        }
        return host
    }

    private struct LaunchContext {
        let host: LinuxWineHost
        let engine: LinuxWineEngine?
        let overrides: [String: String]
        let lease: LinuxWineEngineLease?
    }

    private func resolveLaunchContext(for container: URL) throws -> LaunchContext {
        if let engineStore {
            let resolved: LinuxWineEngineStore.ResolvedHost
            do {
                resolved = try engineStore.resolveHost(for: container)
            } catch let error as LinuxWineEngineStoreError {
                throw BridgeFailure("runtime_unavailable", error.localizedDescription)
            }
            let lease = try engineStore.acquireSharedLease(for: resolved.engine.id)
            return LaunchContext(
                host: resolved.host,
                engine: resolved.engine,
                overrides: resolved.overrides,
                lease: lease
            )
        }
        guard let host else {
            throw BridgeFailure("runtime_unavailable", "The Wine runtime is unavailable")
        }
        return LaunchContext(host: host, engine: nil, overrides: [:], lease: nil)
    }

    private func launchTarget(_ request: LibraryLaunchRequest, host: LinuxWineHost) throws -> URL {
        guard host.canExecute else {
            throw BridgeFailure(
                "runtime_unavailable",
                host.unavailableReason ?? "The Wine runtime cannot run on this host"
            )
        }
        guard let executable = executable(for: request), FileManager.default.fileExists(atPath: executable.path) else {
            throw BridgeFailure("file_missing", "Launch target unavailable")
        }
        guard processes[request.entry.id]?.isRunning != true else {
            throw BridgeFailure("runtime_busy", "This program is already running")
        }
        return executable
    }

    private func spawn(
        _ entry: LibraryEntry,
        executable: URL,
        configuration: LinuxLaunchConfiguration,
        host: LinuxWineHost,
        lease: LinuxWineEngineLease?,
        lifetime: (any Sendable)?
    ) throws -> StartedWineProcess {
        let launchExecutable = ASCIILaunchPathBridge.resolve(
            executableURL: executable,
            bottleURL: entry.bottleURL,
            locale: configuration.environment["LC_ALL"] ?? configuration.environment["LANG"],
            enabled: configuration.asciiLaunchPath
        )
        let process = host.process(
            host.loader,
            arguments: configuration.wineArguments(for: launchExecutable, guardingSaveRestore: lifetime != nil),
            prefix: entry.bottleURL,
            environment: configuration.environment
        )
        process.currentDirectoryURL = launchExecutable.deletingLastPathComponent()
        let run = try LinuxProgramRunHistory.begin(
            container: entry.bottleURL,
            executable: executable,
            logs: logDirectory
        )
        let log = try FileHandle(forWritingTo: run.log)
        defer { try? log.close() }
        process.standardOutput = log
        process.standardError = log
        let id = entry.id
        let exit = ExitRecorder()
        let retention = SaveProcessLifetime(lifetime)
        process.terminationHandler = { [weak self] finished in
            defer { retention.finished() }
            exit.record(finished.terminationStatus)
            Task { @MainActor in self?.processDidTerminate(id: id, process: finished) }
        }
        do {
            try process.run()
        } catch {
            try run.finish(exitCode: -1)
            throw error
        }
        processes[id] = process
        if let lease {
            leases[id] = lease
        }
        histories[id] = run
        entries[id] = entry
        selections[entry.bottleURL, default: [:]][executable.lastPathComponent.lowercased()] = id
        return StartedWineProcess(process: process, history: run, exit: exit)
    }

    public func programDidStart(_ request: LibraryLaunchRequest) {
        // The configured process observer publishes confirmed Windows process state.
    }

    public func launchSteam(_ entry: LibraryEntry) {
        launchSteam(entry, lifetime: nil)
    }

    public func launchSteam(_ entry: LibraryEntry, lifetime: (any Sendable)?) {
        guard let (client, game) = steamTarget(for: entry) else {
            channel.send(.failure("Steam game is no longer installed"))
            return
        }
        for name in names[entry.id] ?? [] {
            selections[entry.bottleURL, default: [:]][name] = entry.id
        }
        client.launch(game, lifetime: lifetime)
    }

    public func cancelSteamLaunch(_ entry: LibraryEntry) {
        guard case let .steam(appID) = entry.launch else { return }
        steamClients[entry.bottleURL]?.cancelLaunch(appID: appID)
    }

    public func stop(_ entry: LibraryEntry) async {
        if case .steam = entry.launch {
            guard let (client, game) = steamTarget(for: entry) else { return }
            await client.stop(game)
            return
        }
        do {
            let probe = LinuxWineProcessHost(resolveHost: { [weak self] container in
                guard let self else {
                    throw BridgeFailure("runtime_unavailable", "The Wine runtime is unavailable")
                }
                return try self.resolveHost(for: container)
            })
            let wanted = names[entry.id] ?? executableNames(for: entry)
            let targets = try await probe.listProcesses(in: entry.bottleURL)
                .filter { $0.kind == "app" && wanted.contains($0.name.lowercased()) }
            for target in targets {
                try await probe.terminateProcess(in: entry.bottleURL, pid: target.pid, force: true)
            }
            if let process = processes[entry.id], process.isRunning {
                process.terminate()
            }
            if targets.isEmpty, processes[entry.id]?.isRunning != true {
                channel.send(.failure("No running Windows process matches \(entry.name)"))
            }
            await poll()
        } catch {
            channel.send(.failure(error.localizedDescription))
        }
    }

    private func executableNames(for entry: LibraryEntry) -> Set<String> {
        guard case let .program(url) = entry.launch else { return [] }
        return [url.lastPathComponent.lowercased()]
    }

    public func stopTracking() {
        observationTask?.cancel()
        observationTask = nil
        configurationIDs.removeAll()
        for client in steamClients.values {
            client.stop()
        }
        for entry in entries.values {
            do {
                try activity.release(entry)
            } catch {
                channel.send(.failure(error.localizedDescription))
            }
        }
        clocks.removeAll()
    }

    private func steamTarget(for entry: LibraryEntry) -> (LinuxSteamClientOrchestrator, SteamGame)? {
        guard case let .steam(appID) = entry.launch else { return nil }
        let games = SteamLibrary.enumerate(bottleURL: entry.bottleURL)
        guard let game = games.first(where: { $0.appId == appID }) else { return nil }
        return (steamClient(for: entry.bottleURL, games: games), game)
    }

    private func steamClient(
        for url: URL,
        games: [SteamGame],
        refresh: Bool = false
    ) -> LinuxSteamClientOrchestrator {
        if let existing = steamClients[url] {
            if refresh { existing.startTracking(games: games) }
            return existing
        }
        let driver = steamDriverFactory?(url) ?? LinuxWineSteamClientDriver(
            containerURL: url,
            logDirectory: logDirectory,
            resolveHost: { [weak self] container in
                guard let self else {
                    throw BridgeFailure("runtime_unavailable", "The Wine runtime is unavailable")
                }
                return try self.resolveHost(for: container)
            },
            resolveContext: { [weak self] in
                guard let self else {
                    throw BridgeFailure("runtime_unavailable", "The Wine runtime is unavailable")
                }
                let context = try self.resolveLaunchContext(for: url)
                return LinuxSteamLaunchContext(
                    host: context.host,
                    engine: context.engine,
                    overrides: context.overrides,
                    lease: context.lease
                )
            }
        )
        let made = LinuxSteamClientOrchestrator(containerURL: url, driver: driver, timing: steamTiming)
        made.onSteamSample = { [weak self] records, ownership, _ in
            self?.acceptSteamSample(in: url, records: records, ownership: ownership)
        }
        made.onPhasesChanged = { [weak self] phases in
            self?.snapshot.steamPhases[url] = phases
            self?.publish()
        }
        made.onRunningChanged = { [weak self] running in
            self?.snapshot.steamRunning[url] = running
            self?.publish()
        }
        made.onLaunchError = { [weak self] message in
            self?.channel.send(.failure(message))
        }
        steamClients[url] = made
        made.startTracking(games: games)
        return made
    }

    private func removeSteamClient(at url: URL) {
        steamClients.removeValue(forKey: url)?.stop()
        snapshot.steamPhases[url] = nil
        snapshot.steamRunning[url] = nil
        publish()
    }

    /// `wine` arguments for a Windows file, relative to its own directory.
    nonisolated static func wineArguments(for executable: URL, guardingSaveRestore: Bool = false) -> [String] {
        let path = executable.path
        switch executable.pathExtension.lowercased() {
        case "msi": return ["msiexec", "/i", path]
        case "bat", "cmd": return ["cmd", "/c", path]
        case "exe", "com": return [path]
        default: return guardingSaveRestore ? ["start", "/wait", "/unix", path] : ["start", "/unix", path]
        }
    }

    private func processDidTerminate(id: String, process: LinuxManagedProcess) {
        guard processes[id] === process else { return }
        processes.removeValue(forKey: id)
        leases.removeValue(forKey: id)?.release()
        if let run = histories.removeValue(forKey: id) {
            do {
                try run.finish(exitCode: process.terminationStatus)
            } catch {
                channel.send(.failure("Could not save run history: \(error.localizedDescription)"))
            }
        }
        Task { [weak self] in await self?.poll() }
    }

    private func executable(for request: LibraryLaunchRequest) -> URL? {
        if let executable = request.executableURL {
            return executable
        }
        guard case let .program(target) = request.entry.launch else { return nil }
        guard request.entry.source == .folder else { return target }
        // A folder entry names its folder, never a file: the executable is the
        // one the user picked, recorded in the folder library.
        if let library = try? FolderGameLibrary.load(bottleURL: request.entry.bottleURL),
           let executable = library.executable(for: target, bottleURL: request.entry.bottleURL) {
            return executable
        }
        if let options = try? LibraryLaunchOptions.load(bottleURL: request.entry.bottleURL) {
            return options.resolvedLastExecutable(for: request.entry)
                ?? options.resolvedExecutables(for: request.entry).first
        }
        return nil
    }

    static func tail(of url: URL, lines count: Int = 6) -> String {
        guard let data = try? Data(contentsOf: url) else { return "" }
        let text = String(bytes: data.suffix(16 * 1_024), encoding: .utf8) ?? ""
        let lines = text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        return lines.suffix(count).joined(separator: " | ")
    }

    private func publish() {
        snapshot.revision &+= 1
        channel.send(.changed(snapshot))
    }
}

extension LinuxWineRuntimeDriver {
    public func poll() async {
        guard !polling else { return }
        polling = true
        defer { polling = false }
        let probe = LinuxWineProcessHost(resolveHost: { [weak self] container in
            guard let self else {
                throw BridgeFailure("runtime_unavailable", "The Wine runtime is unavailable")
            }
            return try self.resolveHost(for: container)
        })
        for container in Set(entries.values.map(\.bottleURL)) {
            if steamClients[container]?.isStartingClient == true { continue }
            let revision = steamSampleRevision[container]
            do {
                let records = try await probe.listProcesses(in: container)
                let ownership = await LinuxSteamProcessOwnership.read(bottleURL: container, processes: records)
                try Task.checkCancellation()
                guard revision == steamSampleRevision[container] else { continue }
                try applySample(in: container, records: records, ownership: ownership)
            } catch is CancellationError {
                return
            } catch {
                guard revision == steamSampleRevision[container] else { continue }
                clocks[container]?.reset()
                snapshot.queryFailures[container] = error.localizedDescription
            }
        }
        publish()
    }

    /// Share the log-triggered Wine snapshot. An older scheduled poll must
    /// not resurrect a game after this observation.
    private func acceptSteamSample(
        in container: URL,
        records: [ProcessRecord],
        ownership: LinuxSteamProcessOwnership
    ) {
        steamSampleRevision[container, default: 0] &+= 1
        do {
            try applySample(in: container, records: records, ownership: ownership)
        } catch {
            snapshot.queryFailures[container] = error.localizedDescription
        }
        publish()
    }

    private func applySample(
        in container: URL,
        records: [ProcessRecord],
        ownership: LinuxSteamProcessOwnership
    ) throws {
        let targets = entries.values.filter { $0.bottleURL == container }
        guard !targets.isEmpty else { return }
        // A Steam-owned PID is not evidence for another entry with the same
        // basename, even when that entry was just selected.
        let runningNames = Set(records.lazy.filter {
            $0.kind == "app" && ownership.owners[$0.pid] == nil
        }.map { $0.name.lowercased() })
        let candidates = Dictionary(uniqueKeysWithValues: targets.map { ($0.id, names[$0.id] ?? []) })
        var matched = GameActivityClock.match(
            executables: candidates,
            runningNames: runningNames,
            preferred: selections[container] ?? [:]
        )
        matched.formUnion(targets.compactMap { entry in
            guard case let .steam(appID) = entry.launch, ownership.owners.values.contains(appID)
            else { return nil }
            return entry.id
        })
        let old = snapshot.observation.runningEntryIDs.intersection(targets.map(\.id))
        let date = Date()
        for id in old.subtracting(matched) {
            completions[id] = date
        }
        snapshot.observation.runningEntryIDs.subtract(old)
        snapshot.observation.runningEntryIDs.formUnion(matched)
        for id in old.subtracting(matched) {
            snapshot.observation.endedEntryIDs.insert(id)
            snapshot.observation.completedAt[id] = date
            selections[container] = selections[container]?.filter { $0.value != id }
        }
        snapshot.observation.endedEntryIDs.subtract(matched)
        snapshot.observation.revision &+= 1
        let samples = clocks[container, default: GameActivityClock()].sample(
            running: matched, at: date, uptime: ProcessInfo.processInfo.systemUptime
        )
        try persist(targets: targets, samples: samples, at: date)
        snapshot.queryFailures[container] = nil
    }

    private func persist(targets: [LibraryEntry], samples: [String: TimeInterval], at date: Date) throws {
        for entry in targets {
            if let ended = completions[entry.id] {
                try activity.sample(entry, seconds: 0, at: ended, completed: true)
                completions[entry.id] = nil
            }
            if let seconds = samples[entry.id] {
                try activity.sample(entry, seconds: seconds, at: date)
            }
        }
    }
}

private struct StartedWineProcess {
    let process: LinuxManagedProcess
    let history: LinuxProgramRunHistory
    let exit: ExitRecorder
}

/// The exit status, written from Foundation's termination thread.
private final class ExitRecorder: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Int32?
    var status: Int32? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }

    func record(_ status: Int32) {
        lock.lock()
        value = status
        lock.unlock()
    }
}
