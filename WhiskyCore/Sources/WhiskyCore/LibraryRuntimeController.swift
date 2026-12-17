//
//  LibraryRuntimeController.swift
//  WhiskyCore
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

import Dispatch
import Foundation

/// Shared launch state machine, independent of UI observation and host APIs.
@MainActor
public final class LibraryRuntimeController: LibraryRuntime {
    public private(set) var state = LibraryRuntimeState()
    private let driver: any LibraryRuntimeDriver
    private let channel = RuntimeEventChannel<LibraryRuntimeEvent>()
    private var observationTask: Task<Void, Never>?
    private var requests: [String: UUID] = [:]
    private var entries: [String: LibraryEntry] = [:]
    private var preparations: [String: Task<Void, Never>] = [:]
    private struct Deadline: Sendable {
        let generation: UUID
        let cancel: @Sendable () -> Void
    }

    private var deadlines: [String: Deadline] = [:]
    private var driverRevision: UInt64?
    private let launchTimeout: Duration
    private let sleepOverride: (@Sendable (Duration) async throws -> Void)?

    public convenience init(driver: any LibraryRuntimeDriver, launchTimeout: Duration = .seconds(120)) {
        self.init(driver: driver, launchTimeout: launchTimeout, sleepOverride: nil)
    }

    public convenience init(
        driver: any LibraryRuntimeDriver, launchTimeout: Duration = .seconds(120),
        sleep: @escaping @Sendable (Duration) async throws -> Void
    ) {
        self.init(driver: driver, launchTimeout: launchTimeout, sleepOverride: sleep)
    }

    private init(
        driver: any LibraryRuntimeDriver, launchTimeout: Duration,
        sleepOverride: (@Sendable (Duration) async throws -> Void)?
    ) {
        self.driver = driver
        self.launchTimeout = launchTimeout
        self.sleepOverride = sleepOverride
        apply(driver.snapshot)
        let events = driver.events()
        observationTask = Task { [weak self] in
            for await event in events {
                guard !Task.isCancelled else { return }
                switch event {
                case let .changed(snapshot): self?.apply(snapshot)
                case let .failure(message): self?.channel.send(.failure(.driver(message)))
                }
            }
        }
    }

    public func events() -> AsyncStream<LibraryRuntimeEvent> {
        channel.stream(replaying: [.state(state)])
    }

    public func capabilities(for entry: LibraryEntry) -> LibraryRuntimeCapabilities {
        driver.capabilities(for: entry)
    }

    public func retainContainers(_ urls: Set<URL>) {
        let previous = state
        for entry in entries.values where !urls.contains(entry.bottleURL) {
            clear(entry.id, cancel: true)
        }
        if previous != state {
            publish()
        }
        driver.retainContainers(urls)
        apply(driver.snapshot)
    }

    public func configure(entries: [LibraryEntry], containerURL: URL) async {
        await driver.configure(entries: entries, containerURL: containerURL)
    }

    public func launch(_ request: LibraryLaunchRequest) {
        apply(driver.snapshot)
        let entry = request.entry
        guard capabilities(for: entry).contains(.launch),
              request.mode != .terminal || capabilities(for: entry).contains(.terminal)
        else {
            channel.send(.failure(.unavailable(entryID: entry.id)))
            return
        }
        let current = state.launch.state(for: entry)
        guard current == .idle else { return }
        switch entry.launch {
        case .steam: driver.launchSteam(entry)
        case .program: launchProgram(request)
        }
    }

    public func cancelLaunch(for entry: LibraryEntry) {
        switch entry.launch {
        case .steam: driver.cancelSteamLaunch(entry)
        case .program:
            guard state.launch.programPreparing.contains(entry.id) || state.launch.programLaunching.contains(entry.id)
            else { return }
            clear(entry.id, cancel: true)
            publish()
        }
    }

    public func stop(_ entry: LibraryEntry) async {
        guard capabilities(for: entry).contains(.stop) else { return }
        await driver.stop(entry)
    }

    /// UI polling can end while application-scoped game activity tracking continues.
    public func stopTracking() {
        driver.stopTracking()
        apply(driver.snapshot)
    }

    private func launchProgram(_ request: LibraryLaunchRequest) {
        let entry = request.entry
        let id = entry.id
        let token = UUID()
        requests[id] = token
        entries[id] = entry
        state.launch.programPreparing.insert(id)
        publish()
        setDeadline(for: entry, token: token)
        preparations[id] = Task { [weak self, driver] in
            guard !Task.isCancelled else { return }
            let result = await driver.launchProgram(request) { [weak self] in
                guard let self, self.requests[id] == token,
                      self.state.launch.programPreparing.contains(id)
                else { return }
                self.state.launch.programPreparing.remove(id)
                self.state.launch.programLaunching.insert(id)
                self.publish()
                self.setDeadline(for: entry, token: token)
                driver.programDidStart(request)
            }
            guard let self, requests[id] == token else { return }
            preparations[id] = nil
            if result.errorDescription != nil, !state.launch.runningEntryIDs.contains(id) {
                clear(id, cancel: false)
                publish()
            }
            channel.send(.launchResult(entryID: id, result: result))
        }
    }

    private func setDeadline(for entry: LibraryEntry, token: UUID) {
        let id = entry.id
        deadlines.removeValue(forKey: id)?.cancel()
        let generation = UUID()
        let bottleURL = entry.bottleURL
        let timeout = launchTimeout
        let expire: @MainActor @Sendable () -> Void = { [weak self] in
            guard let self, deadlines[id]?.generation == generation, requests[id] == token,
                  state.launch.programPreparing.contains(id) || state.launch.programLaunching.contains(id)
            else { return }
            let queryError = state.queryFailures[bottleURL]
            clear(id, cancel: true)
            publish()
            channel.send(.failure(.launchTimedOut(entryID: id, queryError: queryError)))
        }

        let cancel: @Sendable () -> Void
        if let sleepOverride {
            let task = Task {
                do { try await sleepOverride(timeout) } catch { return }
                guard !Task.isCancelled else { return }
                expire()
            }
            cancel = { task.cancel() }
        } else {
            // Avoid an indirect throwing async sleep for every production launch.
            // This path does not allocate or resume a Swift task just for a deadline.
            let timer = LibraryLaunchDeadlineTimer(after: timeout, fire: expire)
            cancel = { timer.cancel() }
        }
        deadlines[id] = Deadline(generation: generation, cancel: cancel)
    }

    private func clear(_ id: String, cancel: Bool) {
        requests[id] = nil
        entries[id] = nil
        if cancel {
            preparations[id]?.cancel()
        }
        preparations[id] = nil
        deadlines.removeValue(forKey: id)?.cancel()
        state.launch.programPreparing.remove(id)
        state.launch.programLaunching.remove(id)
    }

    private func apply(_ snapshot: LibraryRuntimeDriverSnapshot) {
        if let driverRevision, snapshot.revision <= driverRevision {
            return
        }
        driverRevision = snapshot.revision
        let previous = state
        let observationChanged = previous.observation != snapshot.observation
        state.queryFailures = snapshot.queryFailures
        state.observation = snapshot.observation
        state.launch.runningEntryIDs = snapshot.observation.runningEntryIDs
        state.launch.queryFailureBottles = Set(snapshot.queryFailures.keys)
        state.launch.steamPhases = snapshot.steamPhases
        state.launch.steamLaunching = snapshot.steamPhases.mapValues { Set($0.keys) }
        state.launch.steamRunning = snapshot.steamRunning
        let ended = observationChanged ? snapshot.observation.endedEntryIDs : []
        for id in snapshot.observation.runningEntryIDs.union(ended) {
            // A confirmed process can precede the launch command's return value.
            deadlines.removeValue(forKey: id)?.cancel()
            state.launch.programPreparing.remove(id)
            state.launch.programLaunching.remove(id)
            if ended.contains(id) {
                clear(id, cancel: false)
            }
        }
        if previous != state {
            publish()
        }
    }

    private func publish() {
        channel.send(.state(state))
    }

    deinit {
        observationTask?.cancel()
        for task in preparations.values {
            task.cancel()
        }
        for deadline in deadlines.values {
            deadline.cancel()
        }
    }
}

/// Owns one activated Dispatch source. Dispatch source cancellation is thread
/// safe; the source itself is immutable and delivers only to the main queue.
final class LibraryLaunchDeadlineTimer: @unchecked Sendable {
    private let source: any DispatchSourceTimer

    init(after duration: Duration, fire: @escaping @MainActor @Sendable () -> Void) {
        let source = DispatchSource.makeTimerSource(queue: .main)
        self.source = source
        source.schedule(deadline: Self.deadline(after: duration, now: .now()))
        source.setEventHandler {
            MainActor.assumeIsolated { fire() }
        }
        source.activate()
    }

    /// Scheduling uses monotonic uptime rather than the wall clock.
    static func deadline(after duration: Duration, now: DispatchTime) -> DispatchTime {
        guard let nanoseconds = normalizedNanoseconds(for: duration) else { return .distantFuture }
        guard nanoseconds > 0, now < .distantFuture else { return now }

        var interval = nanoseconds
        while true {
            let deadline = now + .nanoseconds(interval)
            if deadline > now { return deadline }
            // Darwin may round a positive interval down to zero Mach ticks.
            // Ask dispatch for a wider interval until time actually advances.
            let (next, overflow) = interval.multipliedReportingOverflow(by: 2)
            guard !overflow else { return .distantFuture }
            interval = next
        }
    }

    /// Round positive fractions of a nanosecond up. Nil means the delay is
    /// unrepresentable; the caller schedules it at distant future.
    static func normalizedNanoseconds(for duration: Duration) -> Int? {
        guard duration > .zero else { return 0 }
        let (seconds, attoseconds) = duration.components
        let (whole, wholeOverflow) = seconds.multipliedReportingOverflow(by: 1_000_000_000)
        guard !wholeOverflow else { return nil }
        let fraction = attoseconds / 1_000_000_000 + (attoseconds % 1_000_000_000 == 0 ? 0 : 1)
        let (total, overflow) = whole.addingReportingOverflow(fraction)
        guard !overflow else { return nil }
        return Int(exactly: total)
    }

    func cancel() {
        source.cancel()
    }
}
