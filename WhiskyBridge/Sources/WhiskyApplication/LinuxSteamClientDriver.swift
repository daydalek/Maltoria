//
//  LinuxSteamClientDriver.swift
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

struct LinuxSteamLaunchContext {
    let host: LinuxWineHost
    let engine: LinuxWineEngine?
    let overrides: [String: String]
    let lease: LinuxWineEngineLease?
}

/// Side-effect boundary for ``LinuxSteamClientOrchestrator``.
@MainActor
public protocol LinuxSteamClientDriverProtocol: AnyObject {
    /// The container's current Windows process table.
    func processList() async throws -> [ProcessRecord]

    /// Starts the Steam client silently. Must return promptly: the client runs
    /// for the whole session and the orchestrator watches for it separately.
    func startClient(steamExe: URL)

    /// Cancels unfinished client preparation without killing a started client.
    func cancelClientStartup()

    /// Hands `-applaunch` for the game to the running client.
    /// `onRequest` must be called only after Wine has actually spawned.
    @discardableResult
    func launchGame(
        _ game: SteamGame,
        onRequest: @escaping @MainActor () -> Void
    ) throws -> Task<Int32, any Error>?

    /// Asks one of the container's Windows processes to close.
    func killProcess(winePID: Int32) async

    /// Waits until the container's Steam client reports a usable session.
    func waitUntilReady(
        onState: @escaping @MainActor (LinuxSteamClientReadiness.State) -> Void
    ) async throws

    /// Whether the most recent `-applaunch` for `game` was acknowledged (or continuity lost).
    func launchWasAccepted(_ game: SteamGame) -> Bool

    /// Waits for `steam.exe` (and a fresh bootstrap session on cold start) to appear.
    func waitForClientProcess(timeout: TimeInterval, pollInterval: Duration) async throws -> Bool

    /// Releases any driver-owned resources when the orchestrator stops.
    func shutdown()
}

public extension LinuxSteamClientDriverProtocol {
    func cancelClientStartup() {}

    func shutdown() {}

    /// A failed query is not an empty container. Give a transient helper failure
    /// one more chance, then surface it rather than starting a second client.
    func confirmedProcesses() async throws -> [ProcessRecord] {
        do {
            return try await processList()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            try await Task.sleep(for: .milliseconds(250))
            return try await processList()
        }
    }

    func waitUntilReady(
        onState _: @escaping @MainActor (LinuxSteamClientReadiness.State) -> Void
    ) async throws {}

    func launchWasAccepted(_: SteamGame) -> Bool {
        true
    }

    func waitForClientProcess(timeout: TimeInterval, pollInterval: Duration) async throws -> Bool {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(timeout))
        repeat {
            guard !Task.isCancelled else { return false }
            if try await confirmedProcesses().contains(where: { $0.name.lowercased() == "steam.exe" }) {
                return !Task.isCancelled
            }
            if clock.now >= deadline {
                return false
            }
            do { try await Task.sleep(for: pollInterval) } catch { return false }
        } while true
    }
}

/// Owns a single in-flight `steam.exe -silent` preparation task. Handoff clears
/// the task handle so cancelling a waiting launch preserves a client that started.
@MainActor
final class LinuxSteamClientStartup {
    let previousSession: String?
    private var task: Task<Void, Never>?
    private var id: UUID?
    private var failure: (any Error)?

    init(previousSession: String? = nil) {
        self.previousSession = previousSession
    }

    func start(
        _ makeTask: (
            @escaping @MainActor () -> Void,
            @escaping @MainActor (any Error) -> Void
        ) -> Task<Void, Never>
    ) {
        cancel()
        let id = UUID()
        self.id = id
        task = makeTask({ [weak self] in
            guard self?.id == id else { return }
            self?.task = nil
        }, { [weak self] error in
            guard self?.id == id else { return }
            self?.failure = error
        })
    }

    func checkFailure() throws {
        if let failure { throw failure }
    }

    func cancel() {
        task?.cancel()
        task = nil
        id = nil
        failure = nil
    }
}

/// Production Linux Wine driver for ``LinuxSteamClientOrchestrator``.
@MainActor
open class LinuxWineSteamClientDriver: LinuxSteamClientDriverProtocol {
    typealias ClientStarter = @MainActor (
        URL,
        @escaping @MainActor () -> Void,
        @escaping @MainActor (any Error) -> Void
    ) -> Task<Void, Never>

    public let containerURL: URL
    private let logDirectory: URL
    private let resolveContext: @MainActor () throws -> LinuxSteamLaunchContext
    private let processHost: LinuxWineProcessHost
    private var clientStarter: ClientStarter?
    private var clientStartup: LinuxSteamClientStartup?
    private var receipts: [Int: LinuxSteamLaunchReceipt] = [:]

    var readinessTimeout: TimeInterval = 180
    var readinessPollInterval: Duration = .seconds(2)
    var readinessShowClientDelay: Duration = .seconds(10)

    init(
        containerURL: URL,
        logDirectory: URL,
        resolveHost: @escaping @MainActor (URL) throws -> LinuxWineHost,
        resolveContext: @escaping @MainActor () throws -> LinuxSteamLaunchContext,
        clientStarter: ClientStarter? = nil
    ) {
        self.containerURL = containerURL
        self.logDirectory = logDirectory
        self.resolveContext = resolveContext
        processHost = LinuxWineProcessHost(resolveHost: resolveHost)
        self.clientStarter = clientStarter
    }

    open func processList() async throws -> [ProcessRecord] {
        try await processHost.listProcesses(in: containerURL)
    }

    open func startClient(steamExe: URL) {
        cancelClientStartup()
        let root = steamExe.deletingLastPathComponent()
        let startup = LinuxSteamClientStartup(
            previousSession: LinuxSteamClientReadiness.snapshot(steamRoot: root).session
        )
        clientStartup = startup
        let starter = clientStarter ?? { [weak self] exe, onHandoff, onFailure in
            guard let self else { return Task {} }
            return self.startClientProcess(steamExe: exe, onHandoff: onHandoff, onFailure: onFailure)
        }
        startup.start { onHandoff, onFailure in
            starter(steamExe, onHandoff, onFailure)
        }
    }

    open func cancelClientStartup() {
        clientStartup?.cancel()
        clientStartup = nil
    }

    open func waitUntilReady(
        onState: @escaping @MainActor (LinuxSteamClientReadiness.State) -> Void
    ) async throws {
        guard let root = SteamLibrary.detectInstall(bottleURL: containerURL) else {
            throw LinuxSteamError.steamNotInstalled
        }
        let startup = clientStartup
        defer {
            if let startup, clientStartup === startup { cancelClientStartup() }
        }
        try await LinuxSteamClientReadiness.wait(
            steamRoot: root,
            previousSession: startup?.previousSession,
            requiresNewSession: startup != nil,
            timeout: readinessTimeout,
            pollInterval: readinessPollInterval,
            showClientDelay: readinessShowClientDelay,
            onState: onState,
            showClient: { [weak self] in self?.showClient(steamRoot: root) },
            checkStartup: { try startup?.checkFailure() }
        )
    }

    open func launchWasAccepted(_ game: SteamGame) -> Bool {
        receipts[game.appId]?.status(appID: game.appId) != .waiting
    }

    /// Confirms the Windows Steam process and the container's new log session.
    /// Process queries are gated by bootstrap session rollover so cold prefix
    /// boot is never disturbed by `tasklist.exe`.
    open func waitForClientProcess(timeout: TimeInterval, pollInterval: Duration) async throws -> Bool {
        guard let root = SteamLibrary.detectInstall(bottleURL: containerURL) else { return false }
        let startup = clientStartup
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(timeout))
        repeat {
            guard !Task.isCancelled else { return false }
            try startup?.checkFailure()
            let session = LinuxSteamClientReadiness.snapshot(steamRoot: root).session
            if session != nil, session != startup?.previousSession {
                let names = try await Set(confirmedProcesses().map { $0.name.lowercased() })
                if names.contains("steam.exe") {
                    return true
                }
            }
            if clock.now >= deadline {
                return false
            }
            do { try await Task.sleep(for: pollInterval) } catch { return false }
        } while true
    }

    @discardableResult
    open func launchGame(
        _ game: SteamGame,
        onRequest: @escaping @MainActor () -> Void
    ) throws -> Task<Int32, any Error>? {
        guard let steamRoot = SteamLibrary.detectInstall(bottleURL: containerURL) else {
            throw LinuxSteamError.steamNotInstalled
        }
        let steamExe = CaseInsensitivePath.resolve(base: steamRoot, components: ["steam.exe"])
        return Task {
            var heldLease: LinuxWineEngineLease?
            do {
                try Task.checkCancellation()
                let context = try resolveContext()
                heldLease = context.lease
                guard context.host.canExecute else {
                    throw BridgeFailure(
                        "runtime_unavailable",
                        context.host.unavailableReason ?? "The Wine runtime cannot run on this host"
                    )
                }
                let configuration = try await LinuxLaunchConfiguration.load(
                    container: containerURL,
                    executable: steamExe,
                    engine: context.engine,
                    featureOverrides: context.overrides
                )
                try await LinuxWineConfiguration.prepare(container: containerURL, host: context.host)
                try Task.checkCancellation()
                receipts[game.appId] = LinuxSteamLaunchReceipt(steamRoot: steamRoot)
                let process = context.host.process(
                    context.host.loader,
                    arguments: [steamExe.path, "-applaunch", String(game.appId)],
                    prefix: containerURL,
                    environment: configuration.environment
                )
                process.currentDirectoryURL = steamRoot
                let logHandle = Self.openSteamLog(in: logDirectory, name: "steam-applaunch-\(game.appId)")
                defer { try? logHandle?.close() }
                process.standardOutput = logHandle ?? FileHandle.nullDevice
                process.standardError = logHandle ?? FileHandle.nullDevice
                let lease = heldLease
                heldLease = nil
                return try await withCheckedThrowingContinuation { continuation in
                    process.terminationHandler = { finished in
                        lease?.release()
                        continuation.resume(returning: finished.terminationStatus)
                    }
                    do {
                        try process.run()
                    } catch {
                        process.terminationHandler = nil
                        lease?.release()
                        continuation.resume(throwing: error)
                        return
                    }
                    onRequest()
                }
            } catch {
                heldLease?.release()
                throw error
            }
        }
    }

    open func killProcess(winePID: Int32) async {
        try? await processHost.terminateProcess(in: containerURL, pid: winePID, force: true)
    }

    open func shutdown() {
        cancelClientStartup()
        receipts.removeAll()
    }

    private func startClientProcess(
        steamExe: URL,
        onHandoff: @escaping @MainActor () -> Void,
        onFailure: @escaping @MainActor (any Error) -> Void
    ) -> Task<Void, Never> {
        Task {
            var heldLease: LinuxWineEngineLease?
            do {
                try Task.checkCancellation()
                let context = try resolveContext()
                heldLease = context.lease
                guard context.host.canExecute else {
                    throw BridgeFailure(
                        "runtime_unavailable",
                        context.host.unavailableReason ?? "The Wine runtime cannot run on this host"
                    )
                }
                let configuration = try await LinuxLaunchConfiguration.load(
                    container: containerURL,
                    executable: steamExe,
                    engine: context.engine,
                    featureOverrides: context.overrides
                )
                try await LinuxWineConfiguration.prepare(container: containerURL, host: context.host)
                try Task.checkCancellation()
                onHandoff()
                let process = context.host.process(
                    context.host.loader,
                    arguments: [steamExe.path, "-silent"],
                    prefix: containerURL,
                    environment: configuration.environment
                )
                process.currentDirectoryURL = steamExe.deletingLastPathComponent()
                let logHandle = Self.openSteamLog(in: logDirectory, name: "steam-client")
                defer { try? logHandle?.close() }
                process.standardOutput = logHandle ?? FileHandle.nullDevice
                process.standardError = logHandle ?? FileHandle.nullDevice
                let lease = heldLease
                heldLease = nil
                process.terminationHandler = { finished in
                    lease?.release()
                    let status = finished.terminationStatus
                    if status != 0 {
                        Task { @MainActor in
                            onFailure(LinuxSteamError.launchRequestFailed(code: status))
                        }
                    }
                }
                do {
                    try process.run()
                } catch {
                    process.terminationHandler = nil
                    lease?.release()
                    throw error
                }
            } catch is CancellationError {
                heldLease?.release()
            } catch {
                heldLease?.release()
                onFailure(error)
            }
        }
    }

    /// Bring up this container's Windows Steam window, never a host Steam installation.
    private func showClient(steamRoot: URL) {
        let steamExe = CaseInsensitivePath.resolve(base: steamRoot, components: ["steam.exe"])
        Task { @MainActor in
            guard let context = try? resolveContext(), context.host.canExecute else { return }
            let configuration = await (try? LinuxLaunchConfiguration.load(
                container: containerURL,
                executable: steamExe,
                engine: context.engine,
                featureOverrides: context.overrides
            )) ?? LinuxLaunchConfiguration()
            let process = context.host.process(
                context.host.loader,
                arguments: [steamExe.path, "steam://open/main"],
                prefix: containerURL,
                environment: configuration.environment
            )
            process.currentDirectoryURL = steamRoot
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            let lease = context.lease
            process.terminationHandler = { _ in lease?.release() }
            do {
                try process.run()
            } catch {
                lease?.release()
            }
        }
    }

    private static func openSteamLog(in directory: URL, name: String) -> FileHandle? {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent("\(name)-\(UUID().uuidString).log")
        guard FileManager.default.createFile(atPath: url.path, contents: nil) else { return nil }
        return try? FileHandle(forWritingTo: url)
    }
}
