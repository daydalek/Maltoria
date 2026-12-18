//
//  LinuxSteamSupport.swift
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
#if canImport(Glibc)
import Glibc
#elseif canImport(Darwin)
import Darwin
#endif

public enum LinuxSteamError: LocalizedError, Equatable, Sendable {
    /// `steam.exe` did not appear in the process list within the ready timeout.
    case clientTimeout
    /// The container no longer contains a Steam installation.
    case steamNotInstalled
    /// Steam did not report a ready session within the readiness timeout.
    case clientNotReady
    /// The launch command exited early with a non-zero exit code.
    case launchRequestFailed(code: Int32)
    /// The game process did not appear within the launch grace period.
    case launchTimeout

    public var errorDescription: String? {
        switch self {
        case .clientTimeout:
            "Steam client did not start in time"
        case .steamNotInstalled:
            "Steam is not installed in this bottle"
        case .clientNotReady:
            "Steam client did not become ready in time"
        case let .launchRequestFailed(code):
            "Steam launch request failed with code \(code)"
        case .launchTimeout:
            "Steam game process did not start in time"
        }
    }
}

/// Conservative, container-local readiness evidence. A `steam.exe` process alone is
/// insufficient. Log timestamps are compared with each other, never against the host clock.
public enum LinuxSteamClientReadiness {
    public enum State: Sendable, Equatable {
        case initializing, waitingForLogin, ready, offlineReady

        public var canLaunch: Bool {
            self == .ready || self == .offlineReady
        }
    }

    public struct Snapshot: Sendable, Equatable {
        public let session: String?
        public let state: State
    }

    public static func logsDirectory(steamRoot: URL) -> URL {
        CaseInsensitivePath.resolve(base: steamRoot, components: ["logs"])
    }

    public static func snapshot(steamRoot: URL) -> Snapshot {
        let logs = logsDirectory(steamRoot: steamRoot)
        return parse(
            bootstrap: tail(CaseInsensitivePath.resolve(base: logs, components: ["bootstrap_log.txt"])),
            connection: tail(CaseInsensitivePath.resolve(base: logs, components: ["connection_log.txt"])),
            console: tail(CaseInsensitivePath.resolve(base: logs, components: ["console_log.txt"]))
        )
    }

    static func parse(bootstrap: String, connection: String, console: String) -> Snapshot {
        guard let session = session(in: bootstrap) else {
            return Snapshot(session: nil, state: .initializing)
        }
        func current(_ text: String) -> [Substring] {
            text.split(whereSeparator: \.isNewline).filter {
                guard let date = timestamp($0) else { return false }
                return date >= session
            }
        }
        let consoleLines = current(console)
        // NotifyAppInitialized is often only logged as a slow JS call. Normal
        // startups instead report the elapsed time just before processing IPC.
        let uiReady = consoleLines.contains { line in
            if line.contains("UI.NotifyAppInitialized") { return true }
            let message = line.dropFirst(22)
            let prefix = "System startup time: "
            guard message.hasPrefix(prefix),
                  let seconds = message.dropFirst(prefix.count).split(separator: " ").first,
                  let duration = Double(seconds)
            else { return false }
            return duration.isFinite && duration >= 0
        }
        var loggedOn = false
        var lastOnlineAttempt = ""
        for line in current(connection) {
            if line.contains("[Logged On,") {
                loggedOn = true
            }
            if line.contains("[Logged Off,") || line.contains("[Logging On,")
                || line.contains("[Connecting,") {
                loggedOn = false
            }
            if line.contains("[Logging On,") || line.contains("[Connecting,") {
                lastOnlineAttempt = timestamp(line) ?? lastOnlineAttempt
            }
        }
        if uiReady, loggedOn {
            return Snapshot(session: session, state: .ready)
        }
        // Only explicit offline-mode evidence counts, never a generic network
        // failure or a cached account. The UI must also have initialized.
        let offlineDate = consoleLines.last(where: {
            $0.localizedCaseInsensitiveContains("running in offline mode")
                || $0.localizedCaseInsensitiveContains("entering offline mode")
        }).flatMap(timestamp)
        // These are distinct log streams with only second-level resolution.
        // A tie cannot prove offline mode followed the last reconnect attempt.
        if uiReady, let offlineDate, offlineDate > lastOnlineAttempt {
            return Snapshot(session: session, state: .offlineReady)
        }
        return Snapshot(session: session, state: uiReady ? .waitingForLogin : .initializing)
    }

    @MainActor
    public static func wait(
        steamRoot: URL,
        previousSession: String? = nil,
        requiresNewSession: Bool = false,
        timeout: TimeInterval = 180,
        pollInterval: Duration = .seconds(2),
        showClientDelay: Duration = .seconds(10),
        onState: (State) -> Void = { _ in },
        showClient: () -> Void = {},
        checkStartup: () throws -> Void = {}
    ) async throws {
        let clock = ContinuousClock()
        let start = clock.now
        let deadline = start.advanced(by: .seconds(timeout))
        var shown = false
        repeat {
            try Task.checkCancellation()
            try checkStartup()
            let snapshot = await Task.detached { Self.snapshot(steamRoot: steamRoot) }.value
            try Task.checkCancellation()
            let current = !requiresNewSession || (snapshot.session != nil && snapshot.session != previousSession)
            let state: State = current ? snapshot.state : .initializing
            onState(state)
            if state.canLaunch {
                return
            }
            if !shown, start.duration(to: clock.now) >= showClientDelay {
                shown = true
                showClient()
            }
            if clock.now >= deadline {
                break
            }
            try await Task.sleep(for: pollInterval)
        } while true
        throw LinuxSteamError.clientNotReady
    }

    static func session(in bootstrap: String) -> String? {
        bootstrap.split(whereSeparator: \.isNewline).last {
            $0.contains("Startup - Steam Client launched with:")
        }.flatMap(timestamp)
    }

    static func timestamp(_ line: Substring) -> String? {
        guard line.first == "[", line.count >= 21 else { return nil }
        let date = String(line.dropFirst().prefix(19))
        guard date.count == 19, date.contains("-"), date.contains(":") else { return nil }
        return date
    }

    static func tail(_ url: URL) -> String {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return "" }
        defer { try? handle.close() }
        do {
            let end = try handle.seekToEnd()
            try handle.seek(toOffset: end > 524_288 ? end - 524_288 : 0)
            guard let data = try handle.readToEnd() else { return "" }
            // A log-tail boundary can split a code point; retain the remaining lines.
            return String(decoding: data, as: UTF8.self)
        } catch { return "" }
    }
}

/// A bounded, handle-verified cursor over `console_log.txt`. Lost continuity disables retries.
public struct LinuxSteamLaunchReceipt: Sendable {
    public enum Status: String, Codable, Sendable, Equatable {
        case waiting, accepted, unavailable
    }

    public let url: URL
    private let offset: UInt64
    private let device: UInt64?
    private let inode: UInt64?
    private let anchor: Data
    private static let maximumRead: UInt64 = 524_288

    public init(steamRoot: URL) {
        let logs = LinuxSteamClientReadiness.logsDirectory(steamRoot: steamRoot)
        url = CaseInsensitivePath.resolve(base: logs, components: ["console_log.txt"])
        var info = stat()
        if let handle = try? FileHandle(forReadingFrom: url) {
            defer { try? handle.close() }
            if fstat(handle.fileDescriptor, &info) == 0, info.st_size >= 0 {
                offset = UInt64(info.st_size)
                device = UInt64(info.st_dev)
                inode = UInt64(info.st_ino)
                try? handle.seek(toOffset: offset > 256 ? offset - 256 : 0)
                anchor = (try? handle.read(upToCount: 256)) ?? Data()
                return
            }
        }
        offset = 0
        device = nil
        inode = nil
        anchor = Data()
    }

    public func wasAccepted(appID: Int) -> Bool {
        status(appID: appID) == .accepted
    }

    public func status(appID: Int) -> Status {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return .unavailable }
        defer { try? handle.close() }
        do {
            var info = stat()
            guard fstat(handle.fileDescriptor, &info) == 0,
                  device == UInt64(info.st_dev), inode == UInt64(info.st_ino),
                  inode != nil, info.st_size >= 0
            else { return .unavailable }
            let end = UInt64(info.st_size)
            guard end >= offset, end - offset <= Self.maximumRead else { return .unavailable }
            try handle.seek(toOffset: offset - UInt64(anchor.count))
            if !anchor.isEmpty {
                guard try handle.read(upToCount: anchor.count) == anchor else { return .unavailable }
            }
            try handle.seek(toOffset: offset)
            let data = try handle.read(upToCount: Int(end - offset)) ?? Data()
            let text = String(decoding: data, as: UTF8.self)
            let accepted = text.contains("GameAction [AppID \(appID),")
                || text.contains("Game process added : AppID \(appID) ")
            return accepted ? .accepted : .waiting
        } catch { return .unavailable }
    }
}

/// Shared by the incremental log watcher and the current-session ownership lookup.
struct LinuxSteamGameLogEvent: Equatable, Sendable {
    enum Change: Equatable, Sendable {
        case added(Int32, String)
        case untracked(Int32)
        case removed
    }

    let appID: Int
    let change: Change

    init?(_ line: Substring) {
        let message = line.dropFirst(22)
        if message.hasPrefix("Remove ") {
            let rest = message.dropFirst("Remove ".count)
            let digits = rest.prefix(while: Self.isASCIIDigit)
            guard !digits.isEmpty,
                  rest.dropFirst(digits.count).hasPrefix(" from running list"),
                  let id = Int(digits)
            else { return nil }
            appID = id
            change = .removed
        } else if message.hasPrefix("AppID ") {
            let rest = message.dropFirst("AppID ".count)
            let idDigits = rest.prefix(while: Self.isASCIIDigit)
            guard !idDigits.isEmpty, let id = Int(idDigits) else { return nil }
            let afterID = rest.dropFirst(idDigits.count)
            if afterID.hasPrefix(" no longer tracking PID ") {
                let pidRest = afterID.dropFirst(" no longer tracking PID ".count)
                let pidDigits = pidRest.prefix(while: Self.isASCIIDigit)
                guard !pidDigits.isEmpty, let pid = Int32(pidDigits) else { return nil }
                appID = id
                change = .untracked(pid)
            } else if afterID.hasPrefix(" adding PID ") {
                let pidRest = afterID.dropFirst(" adding PID ".count)
                let pidDigits = pidRest.prefix(while: Self.isASCIIDigit)
                let afterPID = pidRest.dropFirst(pidDigits.count)
                guard !pidDigits.isEmpty,
                      let pid = Int32(pidDigits),
                      afterPID.hasPrefix(" as a tracked process ")
                else { return nil }
                let tail = afterPID.dropFirst(" as a tracked process ".count)
                let path = tail.drop(while: { $0 == "\"" }).prefix { $0 != "\"" }
                appID = id
                change = .added(pid, String(path))
            } else {
                return nil
            }
        } else {
            return nil
        }
    }

    private static func isASCIIDigit(_ character: Character) -> Bool {
        guard let scalar = character.unicodeScalars.first, character.unicodeScalars.count == 1 else {
            return false
        }
        return scalar.value >= 48 && scalar.value <= 57
    }
}

/// Steam records Windows PIDs, not host PIDs. Corroborate each association
/// with a live image in the same container; neither log history nor a PID alone
/// can establish that a game is running.
public struct LinuxSteamProcessOwnership: Sendable {
    public let owners: [Int32: Int]
    private let paths: [Int32: String]

    public init(owners: [Int32: Int] = [:], paths: [Int32: String] = [:]) {
        self.owners = owners
        self.paths = paths
    }

    public static func read(bottleURL: URL, processes: [ProcessRecord]) async -> Self {
        guard processes.contains(where: { $0.name.lowercased() == "steam.exe" }) else {
            return Self()
        }
        return await Task.detached {
            guard let root = SteamLibrary.detectInstall(bottleURL: bottleURL) else { return Self() }
            let logs = LinuxSteamClientReadiness.logsDirectory(steamRoot: root)
            let bootstrap = LinuxSteamClientReadiness.tail(
                CaseInsensitivePath.resolve(base: logs, components: ["bootstrap_log.txt"])
            )
            guard let session = LinuxSteamClientReadiness.session(in: bootstrap) else { return Self() }
            let text = LinuxSteamClientReadiness.tail(
                CaseInsensitivePath.resolve(base: logs, components: ["gameprocess_log.txt"])
            )
            return parse(text, session: session, processes: processes)
        }.value
    }

    static func parse(_ text: String, session: String, processes: [ProcessRecord]) -> Self {
        var owners: [Int32: Int] = [:]
        var paths: [Int32: String] = [:]
        let live = Dictionary(
            processes.map { ($0.pid, $0.name.lowercased()) },
            uniquingKeysWith: { first, _ in first }
        )
        for line in text.split(whereSeparator: \.isNewline) {
            guard let date = LinuxSteamClientReadiness.timestamp(line), date >= session else { continue }
            guard let event = LinuxSteamGameLogEvent(line) else { continue }
            switch event.change {
            case .removed:
                owners = owners.filter { $0.value != event.appID }
            case let .untracked(pid):
                if owners[pid] == event.appID { owners[pid] = nil }
            case let .added(pid, path):
                guard let image = live[pid] else { continue }
                let name = path.split(whereSeparator: { $0 == "\\" || $0 == "/" }).last?.lowercased()
                owners[pid] = name == image && image != "steam.exe" ? event.appID : nil
                paths[pid] = path
            }
        }
        return Self(owners: owners, paths: paths)
    }

    /// A multi-stage launcher can start a binary below the shallow library scan.
    /// Before stopping it, independently verify that the file belongs to this game.
    func isInstalledChild(_ process: ProcessRecord, game: SteamGame, bottleURL: URL) -> Bool {
        guard owners[process.pid] == game.appId, let path = paths[process.pid],
              let url = SteamLibrary.mapWindowsPath(path, bottleURL: bottleURL),
              url.pathExtension.lowercased() == "exe", FileManager.default.fileExists(atPath: url.path)
        else { return false }
        let root = game.installURL.resolvingSymlinksInPath().pathComponents
        return url.resolvingSymlinksInPath().pathComponents.starts(with: root)
    }

    /// Only fall back to an unambiguous name when Steam has no live owner.
    public func matches(_ process: ProcessRecord, appID: Int, names: Set<String>) -> Bool {
        if let owner = owners[process.pid] { return owner == appID }
        return !owners.values.contains(appID) && names.contains(process.name.lowercased())
    }
}

/// Reads the optional explicit executable association for a Steam library entry.
enum LinuxSteamGameProgram {
    private struct Selection: Codable { let relativePath: String }

    static func selectedURL(appID: Int, installURL: URL, bottleURL: URL) throws -> URL? {
        let file = bottleURL.appendingPathComponent("Steam Game Settings", isDirectory: true)
            .appendingPathComponent("\(appID).plist")
        guard FileManager.default.fileExists(atPath: file.path) else { return nil }
        let path = try PropertyListDecoder().decode(Selection.self, from: Data(contentsOf: file)).relativePath
        let url = installURL.appendingPathComponent(path).standardizedFileURL
        guard isContainedExecutable(url, in: installURL),
              FileManager.default.fileExists(atPath: url.path)
        else { return nil }
        return url
    }

    private static func isContainedExecutable(_ url: URL, in root: URL) -> Bool {
        url.standardizedFileURL.path.hasPrefix(root.standardizedFileURL.path + "/")
            && url.resolvingSymlinksInPath().path.hasPrefix(root.resolvingSymlinksInPath().path + "/")
            && url.pathExtension.lowercased() == "exe"
    }
}

/// Shared launch confirmation and conservative one-retry policy.
public enum LinuxSteamGameLaunchMonitor {
    struct Timing<C: Clock> where C.Duration == Duration {
        let timeout: TimeInterval
        let retryDelay: TimeInterval
        let pollInterval: Duration
        let clock: C
    }

    private enum Event: Sendable {
        case poll
        case confirmed
        case requestFinished(Result<Int32, any Error>)

        func isPoll() throws -> Bool {
            guard case let .requestFinished(result) = self else { return true }
            let exitCode = try result.get()
            if exitCode != 0 {
                throw LinuxSteamError.launchRequestFailed(code: exitCode)
            }
            return false
        }
    }

    @MainActor
    private final class EventSource<C: Clock> where C.Duration == Duration {
        let stream: AsyncStream<Event>
        private let continuation: AsyncStream<Event>.Continuation
        private let clock: C
        private var polling: Task<Void, Never>?
        private var observers: [Task<Void, Never>] = []

        init(clock: C) {
            self.clock = clock
            let (stream, continuation) = AsyncStream<Event>.makeStream()
            self.stream = stream
            self.continuation = continuation
        }

        func poll(after delay: Duration = .zero) {
            let continuation = continuation
            let clock = clock
            polling = Task {
                if delay > .zero {
                    do { try await clock.sleep(for: delay) } catch { return }
                }
                continuation.yield(.poll)
            }
        }

        func observe(_ task: Task<Int32, any Error>?) {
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

    /// The launch callback must signal submission only once Wine has spawned.
    /// Cancel unfinished preparation, never a request already handed to Steam.
    @MainActor
    public static func wait(
        timeout: TimeInterval = 120,
        retryDelay: TimeInterval = 10,
        pollInterval: Duration = .seconds(2),
        confirmed: AsyncStream<Void>? = nil,
        launch: (_ retry: Bool, _ submitted: @escaping @MainActor () -> Void) async throws -> Task<Int32, any Error>?,
        isRunning: () async throws -> Bool,
        accepted: () -> Bool,
        prepareRetry: () async throws -> Void
    ) async throws -> Bool {
        try await wait(
            timing: Timing(
                timeout: timeout, retryDelay: retryDelay, pollInterval: pollInterval, clock: ContinuousClock()
            ),
            confirmed: confirmed, launch: launch,
            isRunning: isRunning, accepted: accepted, prepareRetry: prepareRetry
        )
    }

    @MainActor
    static func wait<C: Clock>(
        timing: Timing<C>,
        confirmed: AsyncStream<Void>? = nil,
        launch: (_ retry: Bool, _ submitted: @escaping @MainActor () -> Void) async throws -> Task<Int32, any Error>?,
        isRunning: () async throws -> Bool,
        accepted: () -> Bool,
        prepareRetry: () async throws -> Void
    ) async throws -> Bool where C.Duration == Duration {
        try Task.checkCancellation()
        let clock = timing.clock
        let events = EventSource(clock: clock)
        defer { events.stop() }
        var submittedAt: C.Instant?
        var pending = true
        var request = try await launch(false) {
            submittedAt = clock.now
            pending = false
            events.poll()
        }
        defer { if pending { request?.cancel() } }
        var retried = false
        var received = false
        events.observe(request)
        events.observe(confirmed)

        for await event in events.stream {
            try Task.checkCancellation()
            if case .confirmed = event { return true }
            guard try event.isPoll(), let start = submittedAt else { continue }
            let deadline = start.advanced(by: .seconds(timing.timeout))
            let running = try await isRunning()
            try Task.checkCancellation()
            if running { return true }
            received = received || accepted()
            if clock.now >= deadline { return false }
            if !retried, !received, start.duration(to: clock.now) >= .seconds(timing.retryDelay) {
                retried = true
                try await prepareRetry()
                try Task.checkCancellation()
                let afterWait = try await isRunning()
                try Task.checkCancellation()
                if afterWait { return true }
                if clock.now >= deadline { return false }
                if !accepted() {
                    pending = true
                    request = try await launch(true) { pending = false }
                    events.observe(request)
                }
            }
            events.poll(after: min(max(timing.pollInterval, .milliseconds(1)), clock.now.duration(to: deadline)))
        }
        try Task.checkCancellation()
        return false
    }
}
