//
//  InstalledClientRegistration.swift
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
import WhiskyCore

/// Finds and registers the programs an installer produced.
///
/// A client installed from the Launchers page is registered in the bottle's
/// pins, marked as a client. Installers point desktop and Start Menu shortcuts
/// at the program they installed, so those targets are the most precise source.
/// A fallback compares the installed executables before and after the
/// installer, and finally the selected executable itself is registered when the
/// installer produced nothing new (a portable client, for example).
public enum InstalledClientRegistration {
    public struct Snapshot: Sendable {
        let executables: Set<String>
        let shortcutTargets: Set<String>
        let startedAt: Date
    }

    public struct Client: Sendable, Equatable {
        public let path: String
        public let name: String
    }

    public static func snapshot(container: URL) -> Snapshot {
        let executables = Set(
            InstalledPrograms.discoverInstalledExecutables(
                driveC: container.appendingPathComponent("drive_c"),
                blocklist: []
            ).map { $0.standardizedFileURL.path.lowercased() }
        )
        let targets = Set(shortcutFiles(in: container).compactMap {
            ShellLinkTarget.resolve(linkURL: $0, bottleURL: container)
                .map { $0.standardizedFileURL.path.lowercased() }
        })
        return Snapshot(executables: executables, shortcutTargets: targets, startedAt: Date())
    }

    public static func registerClients(
        container: URL, installer: URL, snapshot: Snapshot
    ) async throws -> [Client] {
        var candidates = shortcutCandidates(container: container, installer: installer, snapshot: snapshot)
        if candidates.isEmpty {
            candidates = newExecutableCandidates(container: container, installer: installer, snapshot: snapshot)
        }
        if candidates.isEmpty, installer.pathExtension.lowercased() == "exe" {
            candidates = [Candidate(url: installer, suggestedName: nil)]
        }

        guard !candidates.isEmpty else { return [] }
        let file = ConfigurationFile(
            url: container.appendingPathComponent("Metadata.plist"),
            locking: HostFileLock()
        )
        let existing = await (try? file.pinnedPrograms()) ?? []
        var clients: [Client] = []
        var seen = Set<String>()
        for candidate in candidates {
            let path = candidate.url.standardizedFileURL.path
            let key = path.lowercased()
            guard seen.insert(key).inserted else { continue }
            let pin = existing.first { $0.url.standardizedFileURL.path.lowercased() == key }
            let name = pin?.name ?? preferredName(for: candidate)
            try await file.setPinned(true, executable: candidate.url, name: name, client: true)
            clients.append(Client(path: path, name: name))
        }
        return clients
    }
}

private extension InstalledClientRegistration {
    struct Candidate {
        let url: URL
        let suggestedName: String?
    }

    static func shortcutCandidates(
        container: URL, installer: URL, snapshot: Snapshot
    ) -> [Candidate] {
        var result: [Candidate] = []
        for link in shortcutFiles(in: container) {
            guard let target = ShellLinkTarget.resolve(linkURL: link, bottleURL: container) else { continue }
            let modified = (try? link.resourceValues(forKeys: [.contentModificationDateKey])
                .contentModificationDate) ?? .distantPast
            let key = target.standardizedFileURL.path.lowercased()
            let isNewTarget = !snapshot.shortcutTargets.contains(key)
            guard modified >= snapshot.startedAt.addingTimeInterval(-2) || isNewTarget else { continue }
            guard isLikelyClient(target, installer: installer) else { continue }
            result.append(Candidate(
                url: target,
                suggestedName: link.deletingPathExtension().lastPathComponent
            ))
        }
        return result
    }

    static func newExecutableCandidates(
        container: URL, installer: URL, snapshot: Snapshot
    ) -> [Candidate] {
        let current = InstalledPrograms.discoverInstalledExecutables(
            driveC: container.appendingPathComponent("drive_c"),
            blocklist: []
        )
        return current.compactMap { url in
            let key = url.standardizedFileURL.path.lowercased()
            guard !snapshot.executables.contains(key),
                  isLikelyClient(url, installer: installer)
            else { return nil }
            return Candidate(url: url, suggestedName: nil)
        }
    }

    static func isLikelyClient(_ url: URL, installer: URL) -> Bool {
        guard url.pathExtension.lowercased() == "exe",
              FileManager.default.fileExists(atPath: url.path),
              url.standardizedFileURL.path.lowercased() != installer.standardizedFileURL.path.lowercased()
        else { return false }
        let name = url.lastPathComponent.lowercased()
        if InstalledPrograms.noiseExecutableNames.contains(name) { return false }
        let excluded = [
            "unins",
            "uninstall",
            "setup",
            "installer",
            "updater",
            "update",
            "crash",
            "reporter",
            "helper",
            "elevate"
        ]
        if excluded.contains(where: name.contains) { return false }
        let parent = url.deletingLastPathComponent().path.lowercased()
        return !parent.contains("/resources/") && !parent.contains("/locales/")
    }

    static func preferredName(for candidate: Candidate) -> String {
        if let launcher = LauncherType.detect(from: candidate.url) {
            return launcher.displayName
        }
        if let suggested = candidate.suggestedName, !suggested.isEmpty {
            return suggested
        }
        return candidate.url.deletingPathExtension().lastPathComponent
    }

    static func shortcutFiles(in container: URL) -> [URL] {
        let fileManager = FileManager.default
        let driveC = container.appendingPathComponent("drive_c")
        var roots: [URL] = []
        let users = driveC.appendingPathComponent("users")
        if let children = try? fileManager.contentsOfDirectory(
            at: users, includingPropertiesForKeys: [.isDirectoryKey], options: [.skipsHiddenFiles]
        ) {
            for user in children {
                roots.append(user.appendingPathComponent("Desktop"))
                roots.append(user.appendingPathComponent(
                    "AppData/Roaming/Microsoft/Windows/Start Menu/Programs"
                ))
            }
        }
        roots.append(driveC.appendingPathComponent(
            "ProgramData/Microsoft/Windows/Start Menu/Programs"
        ))
        var links: [URL] = []
        for root in roots {
            guard let enumerator = fileManager.enumerator(
                at: root, includingPropertiesForKeys: [.isRegularFileKey],
                options: [.skipsHiddenFiles]
            )
            else { continue }
            while let url = enumerator.nextObject() as? URL {
                if url.pathExtension.lowercased() == "lnk" {
                    links.append(url)
                }
            }
        }
        return links
    }
}
