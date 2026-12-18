//
//  SteamProcessWatch.swift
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
import WhiskyCore

/// Steam records Windows PIDs, not host PIDs. Corroborate each association
/// with a live image in the same bottle; neither log history nor a PID alone
/// can establish that a game is running.
public struct SteamProcessOwnership: Sendable {
    private let evidence: SteamProcessEvidence
    var owners: [Int32: Int] { evidence.owners }

    public static func read(bottleURL: URL, processes: [WineProcess]) async -> Self {
        await Self(evidence: SteamProcessEvidence.read(bottleURL: bottleURL, images: images(processes)))
    }

    static func parse(_ text: String, session: String, processes: [WineProcess]) -> Self {
        Self(evidence: .parse(text, session: session, images: images(processes)))
    }

    private static func images(_ processes: [WineProcess]) -> [Int32: String] {
        Dictionary(processes.map { ($0.winePID, $0.imageName) }, uniquingKeysWith: { first, _ in first })
    }

    func isInstalledChild(_ process: WineProcess, game: SteamGame, bottleURL: URL) -> Bool {
        evidence.isInstalledChild(pid: process.winePID, game: game, bottleURL: bottleURL)
    }

    /// Only fall back to an unambiguous name when Steam has no live owner.
    public func matches(_ process: WineProcess, appID: Int, names: Set<String>) -> Bool {
        evidence.matches(pid: process.winePID, image: process.imageName, appID: appID, names: names)
    }
}

/// The polling half of Steam client orchestration: watches a bottle's process
/// list for executables to appear. The process-list source is injected so the
/// waiting and matching logic is testable without a live Wine bottle.
public struct SteamProcessWatch: Sendable {
    private let pollInterval: Duration
    private let runningImageNames: @Sendable () async -> Set<String>

    /// Creates a watch.
    ///
    /// - Parameters:
    ///   - pollInterval: How long to sleep between polls.
    ///   - runningImageNames: Source of the bottle's current lowercased
    ///     process image names (in production, tasklist.exe output).
    public init(
        pollInterval: Duration = .seconds(3),
        runningImageNames: @escaping @Sendable () async -> Set<String>
    ) {
        self.pollInterval = pollInterval
        self.runningImageNames = runningImageNames
    }

    /// Polls until any of `names` is running, up to `timeout`.
    ///
    /// Always checks at least once, so a zero timeout still observes the
    /// current state. An empty `names` set reports `true` immediately: there
    /// is nothing to wait for. Returns `false` on cancellation rather than
    /// running the timeout out, since `Task.sleep` throwing is swallowed here.
    public func waitForAny(of names: Set<String>, timeout: TimeInterval) async -> Bool {
        guard !Task.isCancelled else { return false }
        guard !names.isEmpty else { return true }

        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(timeout))
        repeat {
            let running = await runningImageNames()
            guard !Task.isCancelled else { return false }
            if !running.isDisjoint(with: names) {
                return true
            }
            try? await Task.sleep(for: pollInterval)
            guard !Task.isCancelled else { return false }
        } while clock.now < deadline
        return false
    }

    /// The keys whose executable-name sets intersect the running processes.
    ///
    /// Used to mark which games are currently running, keyed by App ID.
    public func runningKeys(byExecutables: [Int: Set<String>]) async -> Set<Int> {
        let running = await runningImageNames()
        return Set(byExecutables.filter { !$0.value.isDisjoint(with: running) }.keys)
    }
}
