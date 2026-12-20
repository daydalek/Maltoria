//
//  Service+Folders.swift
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

// MARK: - Folder game library methods

extension ApplicationService {
    func foldersCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        let container = try workspace.resolve(params)
        switch method {
        case "folders.read":
            let library = try FolderGameLibrary.load(bottleURL: container)
            return try Self.encodeFolders(library, container: container)
        case "folders.addRoot":
            let raw = try params.text("path")
            let resolved = try Self.resolveFolderInput(raw, container: container)
            let target = try Self.validatedDirectory(resolved)
            return try addRoots([target], container: container)
        case "folders.addRoots":
            guard case let .array(items)? = params["paths"] else {
                throw BridgeFailure("invalid_params", "Expected path strings: paths")
            }
            let targets = try items.map { item -> URL in
                guard let text = item.string, !text.isEmpty else {
                    throw BridgeFailure("invalid_params", "Expected path strings: paths")
                }
                let resolved = try Self.resolveFolderInput(text, container: container)
                return try Self.validatedDirectory(resolved)
            }
            return try addRoots(targets, container: container)
        case "folders.automaticMetadata":
            let enabled = try params.flag("enabled")
            return try Self.mutateFolders(in: container) { library in
                library.automaticMetadata = enabled
            }
        case "folders.visibility":
            let included = try params.flag("included")
            let lockURL = container.appendingPathComponent("Library Visibility.json.lock")
            try HostFileLock().withExclusiveLock(at: lockURL) {
                var visibility = try LibraryVisibility.load(bottleURL: container)
                visibility.includePinnedAndSteam = included
                try visibility.save(bottleURL: container)
            }
            return try Self.encodeFolders(
                FolderGameLibrary.load(bottleURL: container),
                container: container
            )
        case "folders.removeRoot":
            let key = try FolderGameLibrary.key(for: params.path("path"), bottleURL: container)
            return try Self.mutateFolders(in: container) { library in
                library.roots.removeAll { $0 == key }
                library.initializedRoots.remove(key)
            }
        case "folders.assign":
            return try assignFolder(params, container: container)
        case "folders.exclude":
            let urls: [URL]
            if let batch = params["paths"] {
                guard case let .array(paths) = batch, !paths.isEmpty else {
                    throw BridgeFailure("invalid_params", "Expected folder paths")
                }
                urls = try paths.map { try ["path": $0].path("path") }
            } else {
                urls = [try params.path("path")]
            }
            let keys = Set(urls.map { FolderGameLibrary.key(for: $0, bottleURL: container) })
            let excluded = try params.flag("excluded")
            return try Self.mutateFolders(in: container) { library in
                if excluded {
                    library.excludedFolders.formUnion(keys)
                } else {
                    let paths = Set(urls.map(\.path))
                    library.excludedFolders = library.excludedFolders.filter {
                        !keys.contains($0) && !paths.contains(FolderGameLibrary.url(for: $0, bottleURL: container).standardizedFileURL.path)
                    }
                }
            }
        case "folders.executable":
            return try setFolderExecutable(params, container: container)
        case "folders.installArchive":
            return try registerArchiveInstall(params, container: container)
        case "folders.removeOwnedArchive":
            return try removeOwnedArchive(params, container: container)
        case "folders.candidates":
            return try folderCandidates(params, container: container)
        default:
            return try await nativeCall(method, params: params)
        }
    }

    /// Adding a root mirrors the SwiftUI sheet: it also drops exclusions that
    /// targeted that root's parent and unhides any games discovered under it,
    /// so a freshly added folder is immediately visible.
    private func addRoots(_ targets: [URL], container: URL) throws -> JSONValue {
        var keys: [String] = []
        let updated = try Self.mutateFolders(in: container) { library in
            for target in targets {
                let key = FolderGameLibrary.key(for: target, bottleURL: container)
                keys.append(key)
                if !library.roots.contains(key) {
                    library.roots.append(key)
                }
                // Scanning wins over assignment: a container of games is not
                // itself a game, so the folder stops being a card.
                library.assignedFolders.removeAll {
                    FolderGameLibrary.key(
                        for: FolderGameLibrary.url(for: $0, bottleURL: container),
                        bottleURL: container
                    ) == key
                }
                let rootPath = target.standardizedFileURL.path
                library.excludedFolders = library.excludedFolders.filter { excludedKey in
                    FolderGameLibrary.url(for: excludedKey, bottleURL: container)
                        .deletingLastPathComponent().standardizedFileURL.path != rootPath
                }
            }
        }
        var visibility = try LibraryVisibility.load(bottleURL: container)
        var changed = false
        for key in keys {
            let trimmed = key.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            let prefixes = ["program:" + trimmed + "/", "program:" + key + "/"]
            let before = visibility.hiddenIdentities.count
            visibility.hiddenIdentities = visibility.hiddenIdentities.filter { identity in
                !prefixes.contains { identity.hasPrefix($0) }
            }
            changed = changed || visibility.hiddenIdentities.count != before
        }
        if changed {
            try visibility.save(bottleURL: container)
        }
        return updated
    }

    private func assignFolder(_ params: [String: JSONValue], container: URL) throws -> JSONValue {
        let raw = try params.text("path")
        let folder = try Self.resolveFolderInput(raw, container: container)
        let assigned = params["assigned"] == nil ? true : try params.flag("assigned")
        if assigned {
            _ = try Self.validatedDirectory(folder)
        }
        let key = FolderGameLibrary.key(for: folder, bottleURL: container)
        return try Self.mutateFolders(in: container) { library in
            library.assignedFolders.removeAll { $0 == key }
            if assigned {
                library.assignedFolders.append(key)
                // A path can be a scan root or a single game, never both:
                // assigning one transitions it from container of games into a
                // game itself, so its children stop being scanned.
                library.roots.removeAll {
                    FolderGameLibrary.key(
                        for: FolderGameLibrary.url(for: $0, bottleURL: container),
                        bottleURL: container
                    ) == key
                }
                library.initializedRoots.remove(key)
            }
        }
    }

    private func setFolderExecutable(_ params: [String: JSONValue], container: URL) throws -> JSONValue {
        var folder = try params.path("path")
        if let values = try? folder.resourceValues(forKeys: [.isDirectoryKey]), values.isDirectory != true {
            folder = folder.deletingLastPathComponent()
        }
        _ = try Self.validatedDirectory(folder)
        let folderKey = FolderGameLibrary.key(for: folder, bottleURL: container)
        let executableKey: String?
        switch params["executable"] {
        case .null:
            executableKey = nil
        case .some:
            let executable = try params.path("executable")
            guard executable.pathExtension.lowercased() == "exe",
                  (try? executable.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
            else {
                throw BridgeFailure("invalid_params", "Expected an existing .exe file: executable")
            }
            executableKey = FolderGameLibrary.key(for: executable, bottleURL: container)
        case nil:
            throw BridgeFailure("invalid_params", "Expected path string or null: executable")
        }
        return try Self.mutateFolders(in: container) { library in
            library.executables[folderKey] = executableKey
        }
    }

    /// Acknowledged, idempotent publication after the frontend's exclusive filesystem commit.
    private func registerArchiveInstall(_ params: [String: JSONValue], container: URL) throws -> JSONValue {
        let folder = try params.path("path").standardizedFileURL
        let executable = try params.path("executable").standardizedFileURL
        let prefix = folder.pathComponents
        guard executable.pathComponents.starts(with: prefix), executable.pathComponents.count > prefix.count,
              executable.pathExtension.lowercased() == "exe"
        else { throw BridgeFailure("invalid_params", "Expected an existing executable below the installed game") }
        let destinationPath = folder.deletingLastPathComponent()
        let bottle = try ArchiveRegistrationRoot(container, expected: params["containerNode"])
        let destination = try ArchiveRegistrationRoot(destinationPath, expected: params["libraryNode"])
        let game = try destination.directory(folder.lastPathComponent)
        try game.checkIdentity(expected: params["gameNode"])
        var current = game
        let executableSuffix = executable.pathComponents.dropFirst(prefix.count)
        for segment in executableSuffix.dropLast() { current = try current.directory(segment) }
        let key = FolderGameLibrary.key(for: folder, bottleURL: container)
        let executableKey = FolderGameLibrary.key(for: executable, bottleURL: container)
        let profile = try params["migrationProfile"].map(ArchiveProfile.read)
        let cloud = try params["cloudProvenance"].map { try ArchiveRemoval.provenance($0, node: params["gameNode"]) }
        return try current.withApprovedEntrypoint(
            executable.lastPathComponent, node: params["entryNode"], stamp: params["entryStamp"]
        ) { checkEntrypoint in
            func checkApprovedGame() throws {
                try game.checkVisible(at: folder)
                try current.checkVisible(at: executable.deletingLastPathComponent())
                try checkEntrypoint()
            }
            let updated = try bottle.withLock("Folder Games.json.lock") { () -> FolderGameLibrary in
                var library = try bottle.load("Folder Games.json", fallback: FolderGameLibrary())
                func normalized(_ stored: String) -> String {
                    let url = FolderGameLibrary.url(for: stored, bottleURL: container).standardizedFileURL
                    // Foundation can translate /private/var back to /var. Compare
                    // both sides in the same namespace, including missing old EXEs.
                    let resolved = ApplicationWorkspace.physicalDirectory(url) ?? url
                    let key = FolderGameLibrary.key(for: resolved, bottleURL: container)
                    #if os(macOS)
                    if key.hasPrefix("/private/var/") || key.hasPrefix("/private/tmp/") {
                        return String(key.dropFirst("/private".count))
                    }
                    #endif
                    return key
                }
                let actualEntryID = FolderGameLibrary.entryID(forKey: key, bottleURL: container)
                if let cloud, let old = library.cloudArchiveInstalls[actualEntryID],
                   old != cloud, old.removal == nil, old.work == cloud.work,
                   let prior = params["cloudProvenance"]?.object?["previous"]?.object,
                   prior["install"]?.string.flatMap(UUID.init(uuidString:)) == old.install,
                   prior["proof"]?.string == old.proof,
                   prior["gameNode"] == .array(old.gameNode.map(JSONValue.string)),
                   let oldExecutable = prior["executable"]?.string {
                    try bottle.requireAbsent(".maltoria-archive-removal-pending")
                    try checkApprovedGame()
                    // Only remove the mapping still owned by the exact superseded receipt.
                    library.executables = library.executables.filter {
                        normalized($0.key) != normalized(key) || normalized($0.value) != normalized(oldExecutable)
                    }
                    library.excludedFolders = library.excludedFolders.filter { normalized($0) != normalized(key) }
                    library.cloudArchiveInstalls.removeValue(forKey: actualEntryID)
                }
                let assigned = library.assignedFolders.first { normalized($0) == normalized(key) }
                let existing = library.executables.filter { normalized($0.key) == normalized(key) }
                guard existing.values.allSatisfy({ normalized($0) == normalized(executableKey) }) else {
                    throw BridgeFailure("invalid_params", "An existing entry uses a different executable")
                }
                guard !library.roots.contains(where: { normalized($0) == normalized(key) }),
                      !library.excludedFolders.contains(where: { normalized($0) == normalized(key) }) else {
                    throw BridgeFailure("invalid_params", "The installed folder is already managed separately")
                }
                if assigned == nil { library.assignedFolders.append(key) }
                if let cloud {
                    if let existing = library.cloudArchiveInstalls[actualEntryID], existing.removal == nil, existing != cloud {
                        throw BridgeFailure("invalid_params", "An existing cloud install has a different owner")
                    }
                    library.cloudArchiveInstalls[actualEntryID] = cloud
                }
                // Do not add a duplicate absolute/relative mapping when retrying an old install.
                if existing.isEmpty { library.executables[assigned ?? key] = executableKey }
                try checkApprovedGame()
                try bottle.save(library, as: "Folder Games.json")
                return library
            }
            if profile != nil || cloud != nil {
                let entry = LibraryEntry(
                    id: FolderGameLibrary.entryID(forKey: key, bottleURL: container), name: folder.lastPathComponent, iconURL: executable,
                    bottleURL: container, source: .folder, launch: .program(folder)
                )
                try checkApprovedGame()
                try profile?.restore(for: entry, in: bottle)
                if let cloud { try? bottle.inheritCover(for: entry, from: cloud) }
            }
            // A rename cannot redirect writes. Don't acknowledge the name while
            // it no longer resolves to the original receipt directories.
            try bottle.checkVisible(at: container)
            try destination.checkVisible(at: destinationPath)
            try checkApprovedGame()
            guard case .object(var result) = try Self.encodeFolders(updated, container: container) else {
                throw BridgeFailure("invalid_params", "Missing folder registration acknowledgement")
            }
            if cloud != nil {
                result["registeredEntryID"] = .string(FolderGameLibrary.entryID(forKey: key, bottleURL: container))
            }
            return .object(result)
        }
    }

    /// Every `.exe` under a folder, for a frontend that offers its own picker
    /// instead of a platform file dialog.
    private func folderCandidates(_ params: [String: JSONValue], container: URL) throws -> JSONValue {
        var folder = try params.path("path")
        if let values = try? folder.resourceValues(forKeys: [.isDirectoryKey]), values.isDirectory != true {
            folder = folder.deletingLastPathComponent()
        }
        folder = try Self.validatedDirectory(folder)
        let found = ExecutableCandidateFinder.candidates(in: folder)
        return .object([
            "folder": .string(folder.path),
            "candidates": .array(found.map {
                .object(["path": .string($0.path), "name": .string($0.lastPathComponent)])
            })
        ])
    }

    private static func resolveFolderInput(_ raw: String, container: URL) throws -> URL {
        guard let resolved = BottleLibraryRoots.resolveInputPath(raw, bottleURL: container) else {
            throw BridgeFailure(
                "invalid_params",
                "Expected an absolute path, ~/path, C:\\path, or drive_c/path"
            )
        }
        return resolved
    }

    private static func validatedDirectory(_ url: URL) throws -> URL {
        guard let values = try? url.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
              values.isDirectory == true,
              values.isSymbolicLink != true
        else {
            throw BridgeFailure("invalid_params", "Expected a non-symlink directory path")
        }
        return url
    }

    private static func mutateFolders(
        in container: URL,
        operation: (inout FolderGameLibrary) throws -> Void
    ) throws -> JSONValue {
        let lockURL = container.appendingPathComponent("Folder Games.json.lock")
        let updated = try HostFileLock().withExclusiveLock(at: lockURL) {
            var library = try FolderGameLibrary.load(bottleURL: container)
            try operation(&library)
            try library.save(bottleURL: container)
            return library
        }
        return try encodeFolders(updated, container: container)
    }

    private static func encodeFolders(_ library: FolderGameLibrary, container: URL) throws -> JSONValue {
        let resolve = { (key: String) in FolderGameLibrary.url(for: key, bottleURL: container).path }
        var executables: [String: JSONValue] = [:]
        for (key, value) in library.executables {
            let path = resolve(key)
            let choice = JSONValue.string(resolve(value))
            if let current = executables[path], current != choice {
                throw BridgeFailure("invalid_params", "Conflicting executable selections for a folder")
            }
            executables[path] = choice
        }
        let visibility = try LibraryVisibility.load(bottleURL: container)
        // Scan treats a path that is both root and assigned as a container
        // only; the sheet shows the same thing rather than a ghost game row.
        let rootKeys = Set(library.roots.map {
            FolderGameLibrary.key(
                for: FolderGameLibrary.url(for: $0, bottleURL: container),
                bottleURL: container
            )
        })
        let assigned = library.assignedFolders.filter { key in
            !rootKeys.contains(FolderGameLibrary.key(
                for: FolderGameLibrary.url(for: key, bottleURL: container),
                bottleURL: container
            ))
        }
        let suggestedRoots = BottleLibraryRoots.suggestedRoots(
            inBottleAt: container,
            existingRoots: library.roots
        ).map { suggestion in
            JSONValue.object([
                "path": .string(suggestion.path),
                "displayPath": .string(suggestion.displayPath),
                "label": .string(suggestion.label),
                "automatic": .bool(suggestion.automatic)
            ])
        }
        return .object([
            "roots": .array(library.roots.map { .string(resolve($0)) }),
            "assignedFolders": .array(assigned.map { .string(resolve($0)) }),
            "excludedFolders": .array(library.excludedFolders.sorted().map { .string(resolve($0)) }),
            "executables": .object(executables),
            "knownFolders": .array(library.knownFolders.map { .string(resolve($0)) }),
            "automaticMetadata": .bool(library.automaticMetadata),
            "includePinnedAndSteam": .bool(visibility.includePinnedAndSteam),
            "suggestedRoots": .array(suggestedRoots)
        ])
    }
}
