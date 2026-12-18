//
//  SteamSessionLog.swift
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

import Foundation

/// Evidence from the Windows Steam client inside one Bottle, independent of its Wine host.
public enum SteamSessionLog {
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

    public static func parse(bootstrap: String, connection: String, console: String) -> Snapshot {
        guard let session = session(in: bootstrap) else { return Snapshot(session: nil, state: .initializing) }
        let consoleLines = currentLines(console, since: session)
        let uiReady = consoleLines.contains(where: startupCompleted)
        var loggedOn = false
        var lastOnlineAttempt = ""
        for line in currentLines(connection, since: session) {
            if line.contains("[Logged On,") { loggedOn = true }
            if line.contains("[Logged Off,") { loggedOn = false }
            if line.contains("[Logging On,") || line.contains("[Connecting,") {
                loggedOn = false
                lastOnlineAttempt = timestamp(line) ?? lastOnlineAttempt
            }
        }
        guard uiReady else { return Snapshot(session: session, state: .initializing) }
        if loggedOn { return Snapshot(session: session, state: .ready) }

        // A generic network failure or a cached account is not explicit offline mode.
        let offlineDate = consoleLines.last(where: {
            $0.localizedCaseInsensitiveContains("running in offline mode")
                || $0.localizedCaseInsensitiveContains("entering offline mode")
        }).flatMap(timestamp)
        // These are distinct log streams with only second-level resolution.
        // A tie cannot prove offline mode followed the last reconnect attempt.
        let offlineReady = offlineDate.map { $0 > lastOnlineAttempt } ?? false
        return Snapshot(session: session, state: offlineReady ? .offlineReady : .waitingForLogin)
    }

    private static func startupCompleted(_ line: Substring) -> Bool {
        // Fast clients need not emit the slow-JS warning.
        if line.contains("UI.NotifyAppInitialized") { return true }
        let message = line.dropFirst(22)
        let prefix = "System startup time: "
        guard message.hasPrefix(prefix),
              let seconds = message.dropFirst(prefix.count).split(separator: " ").first,
              let duration = Double(seconds)
        else { return false }
        return duration.isFinite && duration >= 0
    }

    private static func currentLines(_ text: String, since session: String) -> [Substring] {
        text.split(whereSeparator: \.isNewline).filter { line in
            // Compare Steam log stamps, not the host clock or time zone.
            timestamp(line).map { $0 >= session } ?? false
        }
    }

    public static func session(in bootstrap: String) -> String? {
        bootstrap.split(whereSeparator: \.isNewline).last {
            $0.contains("Startup - Steam Client launched with:")
        }.flatMap(timestamp)
    }

    public static func timestamp(_ line: Substring) -> String? {
        guard line.first == "[", line.count >= 21 else { return nil }
        let date = String(line.dropFirst().prefix(19))
        guard date.count == 19, date.contains("-"), date.contains(":") else { return nil }
        return date
    }

    public static func tail(_ url: URL) -> String {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return "" }
        defer { try? handle.close() }
        do {
            let end = try handle.seekToEnd()
            let size = min(end, 524_288)
            try handle.seek(toOffset: end - size)
            let data = try handle.read(upToCount: Int(size)) ?? Data()
            // A log-tail boundary can split a code point; retain subsequent lines.
            // swiftlint:disable:next optional_data_string_conversion
            return String(decoding: data, as: UTF8.self)
        } catch { return "" }
    }
}

/// Shared by each platform's incremental watcher and process ownership lookup.
public struct SteamGameLogEvent: Equatable, Sendable {
    public enum Change: Equatable, Sendable {
        case added(Int32, String)
        case untracked(Int32)
        case removed
    }

    public let appID: Int
    public let change: Change

    /// Both platform watchers use the same framing. Preserve partial bytes (including
    /// split UTF-8 and a trailing CR) until LF arrives; never trim a Windows path.
    public static func consumeCompleteLines(from pending: inout Data) -> [Self] {
        var events = [Self]()
        while let newline = pending.firstIndex(of: 10) {
            var bytes = pending[..<newline]
            if bytes.last == 13 { bytes = bytes.dropLast() }
            if let line = String(bytes: bytes, encoding: .utf8), let event = Self(line[...]) {
                events.append(event)
            }
            pending.removeSubrange(...newline)
        }
        return events
    }

    public init?(_ line: Substring) {
        guard SteamSessionLog.timestamp(line) != nil else { return nil }
        let message = line.dropFirst(22)
        if let match = message.prefixMatch(of: #/^Remove ([0-9]+) from running list/#), let id = Int(match.1) {
            appID = id
            change = .removed
        } else if let match = message.prefixMatch(of: #/^AppID ([0-9]+) no longer tracking PID ([0-9]+)/#),
                  let id = Int(match.1), let pid = Int32(match.2) {
            appID = id
            change = .untracked(pid)
        } else if let match = message.prefixMatch(of: #/^AppID ([0-9]+) adding PID ([0-9]+) as a tracked process /#),
                  let id = Int(match.1), let pid = Int32(match.2) {
            let path = message[match.range.upperBound...].drop(while: { $0 == "\"" }).prefix { $0 != "\"" }
            appID = id
            change = .added(pid, String(path))
        } else {
            return nil
        }
    }
}

/// Corroborates Steam's AppID/PID associations with the Bottle's live Windows processes.
public struct SteamProcessEvidence: Sendable {
    public let owners: [Int32: Int]
    private let paths: [Int32: String]
    private let runningAppIDs: Set<Int>

    public init(owners: [Int32: Int] = [:], paths: [Int32: String] = [:]) {
        self.owners = owners
        self.paths = paths
        runningAppIDs = Set(owners.values)
    }

    public static func read(bottleURL: URL, images: [Int32: String]) async -> Self {
        guard images.values.contains(where: { $0.lowercased() == "steam.exe" }) else { return Self() }
        return await Task.detached {
            guard let root = SteamLibrary.detectInstall(bottleURL: bottleURL) else { return Self() }
            let logs = SteamSessionLog.logsDirectory(steamRoot: root)
            let bootstrap = SteamSessionLog.tail(CaseInsensitivePath.resolve(
                base: logs,
                components: ["bootstrap_log.txt"]
            ))
            guard let session = SteamSessionLog.session(in: bootstrap) else { return Self() }
            let text = SteamSessionLog.tail(CaseInsensitivePath.resolve(
                base: logs,
                components: ["gameprocess_log.txt"]
            ))
            return parse(text, session: session, images: images)
        }.value
    }

    public static func parse(_ text: String, session: String, images: [Int32: String]) -> Self {
        var owners: [Int32: Int] = [:]
        var paths: [Int32: String] = [:]
        for line in text.split(whereSeparator: \.isNewline) {
            guard let date = SteamSessionLog.timestamp(line), date >= session,
                  let event = SteamGameLogEvent(line)
            else { continue }
            switch event.change {
            case .removed:
                owners = owners.filter { $0.value != event.appID }
            case let .untracked(pid):
                if owners[pid] == event.appID { owners[pid] = nil }
            case let .added(pid, path):
                guard let image = images[pid]?.lowercased() else { continue }
                let name = path.split(whereSeparator: { $0 == "\\" || $0 == "/" }).last?.lowercased()
                owners[pid] = name == image && image != "steam.exe" ? event.appID : nil
                paths[pid] = path
            }
        }
        return Self(owners: owners, paths: paths)
    }

    public func isInstalledChild(pid: Int32, game: SteamGame, bottleURL: URL) -> Bool {
        guard owners[pid] == game.appId, let path = paths[pid],
              let url = SteamLibrary.mapWindowsPath(path, bottleURL: bottleURL),
              url.pathExtension.lowercased() == "exe", FileManager.default.fileExists(atPath: url.path)
        else { return false }
        let root = game.installURL.resolvingSymlinksInPath().pathComponents
        return url.resolvingSymlinksInPath().pathComponents.starts(with: root)
    }

    public func matches(pid: Int32, image: String, appID: Int, names: Set<String>) -> Bool {
        if let owner = owners[pid] { return owner == appID }
        return !runningAppIDs.contains(appID) && names.contains(image.lowercased())
    }
}
