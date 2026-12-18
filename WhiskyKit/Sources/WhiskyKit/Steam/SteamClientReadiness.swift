//
//  SteamClientReadiness.swift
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

import Foundation
import os.log
import WhiskyCore

/// Conservative, bottle-local readiness evidence. A steam.exe process alone is
/// insufficient. Log timestamps are compared with each other, not the host's
/// clock (Wine and macOS may use different time zones).
public enum SteamClientReadiness {
    public typealias State = SteamSessionLog.State
    public typealias Snapshot = SteamSessionLog.Snapshot

    public static func snapshot(steamRoot: URL) -> Snapshot {
        SteamSessionLog.snapshot(steamRoot: steamRoot)
    }

    static func parse(bootstrap: String, connection: String, console: String) -> Snapshot {
        SteamSessionLog.parse(bootstrap: bootstrap, connection: connection, console: console)
    }

    @MainActor
    public static func wait(
        steamRoot: URL, previousSession: String? = nil, requiresNewSession: Bool = false,
        timeout: TimeInterval = 180, pollInterval: Duration = .seconds(2),
        onState: (State) -> Void = { _ in }, showClient: () -> Void = {},
        checkStartup: () throws -> Void = {}
    ) async throws {
        let clock = ContinuousClock()
        let start = clock.now
        let deadline = start.advanced(by: .seconds(timeout))
        var shown = false
        var previousState: State?
        repeat {
            try Task.checkCancellation()
            try checkStartup()
            let snapshot = await Task.detached { Self.snapshot(steamRoot: steamRoot) }.value
            try Task.checkCancellation()
            let current = !requiresNewSession || (snapshot.session != nil && snapshot.session != previousSession)
            let state: State = current ? snapshot.state : .initializing
            if state != previousState {
                Logger.wineKit.info("Steam readiness: \(String(describing: state), privacy: .public)")
                previousState = state
            }
            onState(state)
            if state.canLaunch {
                return
            }
            if !shown, start.duration(to: clock.now) >= .seconds(10) {
                shown = true
                showClient()
            }
            if clock.now >= deadline {
                break
            }
            try await Task.sleep(for: pollInterval)
        } while true
        throw SteamOrchestratorError.clientNotReady
    }

    static func tail(_ url: URL) -> String {
        SteamSessionLog.tail(url)
    }
}

/// Shared GUI/CLI confirmation and conservative one-retry policy.
public enum SteamGameLaunchMonitor {
    private enum Event: Sendable {
        case poll
        case confirmed
        case requestFinished(Result<Wine.ProgramRunResult, any Error>)

        func isPoll() throws -> Bool {
            guard case let .requestFinished(result) = self else { return true }
            let runResult = try result.get()
            if runResult.exitCode != 0 {
                throw SteamOrchestratorError.launchRequestFailed(code: runResult.exitCode)
            }
            return false
        }
    }

    @MainActor
    private final class EventSource {
        let stream: AsyncStream<Event>
        private let continuation: AsyncStream<Event>.Continuation
        private var polling: Task<Void, Never>?
        private var observers: [Task<Void, Never>] = []

        init() {
            let (stream, continuation) = AsyncStream<Event>.makeStream()
            self.stream = stream
            self.continuation = continuation
        }

        func poll(after delay: Duration = .zero) {
            let continuation = continuation
            polling = Task {
                if delay > .zero {
                    do { try await Task.sleep(for: delay) } catch { return }
                }
                continuation.yield(.poll)
            }
        }

        func observe(_ task: Task<Wine.ProgramRunResult, any Error>?) {
            guard let task else { return }
            let continuation = continuation
            // Observers wait independently; stopping confirmation releases its
            // event stream immediately while the Steam request can keep running.
            observers.append(Task { _ = await continuation.yield(.requestFinished(task.result)) })
        }

        func observe(_ confirmed: AsyncStream<Void>?) {
            guard let confirmed else { return }
            let continuation = continuation
            observers.append(Task {
                for await _ in confirmed {
                    continuation.yield(.confirmed)
                    return
                }
            })
        }

        func stop() {
            polling?.cancel()
            observers.forEach { $0.cancel() }
            continuation.finish()
        }
    }

    @MainActor
    public static func wait(
        names: Set<String>, timeout: TimeInterval = 120, retryDelay: TimeInterval = 10,
        pollInterval: Duration = .seconds(2),
        runningImages: () async throws -> Set<String>, accepted: () -> Bool,
        prepareRetry: () async throws -> Void, retry: () async throws -> Void,
        launchTask: Task<Wine.ProgramRunResult, any Error>? = nil,
        retryLaunch: (() async throws -> Task<Wine.ProgramRunResult, any Error>?)? = nil
    ) async throws -> Bool {
        try Task.checkCancellation()
        guard !names.isEmpty else { return false }
        return try await wait(
            timeout: timeout, retryDelay: retryDelay, pollInterval: pollInterval,
            launch: { isRetry, submitted in
                submitted()
                if !isRetry { return launchTask }
                if let retryLaunch { return try await retryLaunch() }
                try await retry()
                return nil
            },
            isRunning: { try await !runningImages().isDisjoint(with: names) },
            accepted: accepted, prepareRetry: prepareRetry
        )
    }

    /// The launch callback must signal submission only once Wine has spawned.
    /// Cancel unfinished preparation, never a request already handed to Steam.
    @MainActor
    public static func wait(
        timeout: TimeInterval = 120, retryDelay: TimeInterval = 10, pollInterval: Duration = .seconds(2),
        confirmed: AsyncStream<Void>? = nil,
        launch: (_ retry: Bool, _ submitted: @escaping @MainActor () -> Void) async throws
            -> Task<Wine.ProgramRunResult, any Error>?,
        isRunning: () async throws -> Bool, accepted: () -> Bool, prepareRetry: () async throws -> Void
    ) async throws -> Bool {
        try Task.checkCancellation()
        let events = EventSource()
        defer { events.stop() }
        var submittedAt: ContinuousClock.Instant?
        var pending = true
        var request = try await launch(false) {
            submittedAt = .now
            pending = false
            events.poll()
        }
        defer { if pending { request?.cancel() } }
        let clock = ContinuousClock()
        var retried = false
        var received = false
        events.observe(request)
        events.observe(confirmed)

        for await event in events.stream {
            try Task.checkCancellation()
            if case .confirmed = event { return true }
            guard try event.isPoll(), let start = submittedAt else { continue }
            let deadline = start.advanced(by: .seconds(timeout))
            let running = try await isRunning()
            try Task.checkCancellation()
            if running { return true }
            received = received || accepted()
            if clock.now >= deadline { return false }
            if !retried, !received, start.duration(to: clock.now) >= .seconds(retryDelay) {
                retried = true
                try await prepareRetry()
                try Task.checkCancellation()
                let afterWait = try await isRunning()
                try Task.checkCancellation()
                if afterWait { return true }
                if clock.now >= deadline { return false }
                if !accepted() {
                    Logger.wineKit.info("Steam did not acknowledge the launch; retrying once")
                    pending = true
                    request = try await launch(true) { pending = false }
                    events.observe(request)
                }
            }
            events.poll(after: min(max(pollInterval, .milliseconds(1)), clock.now.duration(to: deadline)))
        }
        try Task.checkCancellation()
        return false
    }
}
