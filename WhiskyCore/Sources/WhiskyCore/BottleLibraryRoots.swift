//
//  BottleLibraryRoots.swift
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

/// A bottle-internal directory that either is automatically scanned for client
/// downloads (such as Hikari Field Client) or can be added as a scan root with
/// one click.
public struct BottleLibraryRootSuggestion: Codable, Equatable, Sendable {
    public let path: String
    public let displayPath: String
    public let label: String
    public let automatic: Bool

    public init(path: String, displayPath: String, label: String, automatic: Bool) {
        self.path = path
        self.displayPath = displayPath
        self.label = label
        self.automatic = automatic
    }
}

/// Resolves bottle-internal paths (Windows `C:\...` and `drive_c/...`) and
/// discovers known client download directories inside a Wine bottle.
public enum BottleLibraryRoots: Sendable {
    private struct HikariFieldInstall: Decodable {
        let root: String?
    }

    private struct HikariFieldSettings: Decodable {
        let install: HikariFieldInstall?
    }

    /// Resolves a user-entered scan root path against `bottleURL`.
    ///
    /// Supported forms:
    /// - Absolute native POSIX paths (`/Users/...`)
    /// - Home-relative paths (`~` or `~/...`)
    /// - Windows C-drive paths (`C:\...`, `c:/...`, `C:`)
    /// - Bottle-relative paths (`drive_c/...`, `drive_c\...`, `drive_c`)
    ///
    /// Symlinks inside the bottle (such as `drive_c/users/<macuser> -> crossover`)
    /// are canonicalized to their target inside the bottle when present on disk.
    public static func resolveInputPath(
        _ raw: String,
        bottleURL: URL,
        homeDirectory: URL = FileManager.default.homeDirectoryForCurrentUser
    ) -> URL? {
        var trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.count >= 2,
           (trimmed.hasPrefix("\"") && trimmed.hasSuffix("\""))
           || (trimmed.hasPrefix("'") && trimmed.hasSuffix("'")) {
            trimmed = String(trimmed.dropFirst().dropLast()).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        guard !trimmed.isEmpty, !trimmed.contains("\0") else { return nil }

        let bottle = bottleURL.standardizedFileURL
        let driveC = bottle.appendingPathComponent("drive_c").standardizedFileURL
        let candidate: URL

        if trimmed.hasPrefix("/") {
            candidate = URL(fileURLWithPath: trimmed).standardizedFileURL
        } else if trimmed == "~" {
            candidate = homeDirectory.standardizedFileURL
        } else if trimmed.hasPrefix("~/") {
            let rest = String(trimmed.dropFirst(2))
            candidate = homeDirectory.appendingPathComponent(rest).standardizedFileURL
        } else if let relative = windowsDriveCRelativePath(from: trimmed) {
            let resolved = relative.isEmpty
                ? driveC
                : driveC.appendingPathComponent(relative).standardizedFileURL
            guard isWithin(resolved, parent: driveC) else { return nil }
            candidate = resolved
        } else if let relative = bottleDriveCRelativePath(from: trimmed) {
            let resolved = relative.isEmpty
                ? driveC
                : driveC.appendingPathComponent(relative).standardizedFileURL
            guard isWithin(resolved, parent: driveC) else { return nil }
            candidate = resolved
        } else {
            return nil
        }

        return canonicalizeIfInsideBottle(candidate, bottleURL: bottle)
    }

    /// Formats a URL inside `bottleURL/drive_c` as a Windows `C:\...` path.
    public static func windowsDisplayPath(for url: URL, bottleURL: URL) -> String? {
        let driveC = bottleURL.appendingPathComponent("drive_c").standardizedFileURL
        let driveCPath = driveC.path
        let driveCCanonical = driveC.resolvingSymlinksInPath().standardizedFileURL.path

        for candidatePath in [
            url.standardizedFileURL.path,
            url.resolvingSymlinksInPath().standardizedFileURL.path
        ] {
            for prefix in [driveCPath, driveCCanonical] {
                if candidatePath == prefix {
                    return "C:\\"
                }
                if candidatePath.hasPrefix(prefix + "/") {
                    let relative = String(candidatePath.dropFirst(prefix.count + 1))
                    return "C:\\" + relative.replacingOccurrences(of: "/", with: "\\")
                }
            }
        }
        return nil
    }

    /// Returns bottle-internal client download directories that should be scanned
    /// automatically alongside user-configured roots.
    public static func automaticRoots(inBottleAt bottleURL: URL) -> [URL] {
        hikariFieldDownloadRoots(inBottleAt: bottleURL)
    }

    /// Returns detected bottle-internal directories for the Scan Settings UI.
    ///
    /// Automatic client roots are surfaced with `automatic = true` (unless the
    /// user already added the exact same directory to `existingRoots`), followed
    /// by common existing bottle-internal game directories with `automatic = false`.
    public static func suggestedRoots(
        inBottleAt bottleURL: URL,
        existingRoots: [String]
    ) -> [BottleLibraryRootSuggestion] {
        let bottle = bottleURL.standardizedFileURL
        var existingCanonical = Set<String>()
        for key in existingRoots {
            let url = FolderGameLibrary.url(for: key, bottleURL: bottle)
            existingCanonical.insert(url.resolvingSymlinksInPath().standardizedFileURL.path)
        }

        var seen = Set<String>()
        var suggestions: [BottleLibraryRootSuggestion] = []

        func appendSuggestion(url: URL, label: String, automatic: Bool) {
            let canonical = url.resolvingSymlinksInPath().standardizedFileURL.path
            guard !existingCanonical.contains(canonical), seen.insert(canonical).inserted else {
                return
            }
            let anchored = canonicalizeIfInsideBottle(url, bottleURL: bottle)
            let display = windowsDisplayPath(for: anchored, bottleURL: bottle) ?? anchored.path
            suggestions.append(BottleLibraryRootSuggestion(
                path: anchored.path,
                displayPath: display,
                label: label,
                automatic: automatic
            ))
        }

        for root in hikariFieldDownloadRoots(inBottleAt: bottle) {
            appendSuggestion(url: root, label: "Hikari Field Client", automatic: true)
        }

        let fileManager = FileManager.default
        let driveC = bottle.appendingPathComponent("drive_c")
        let commonGames = driveC.appendingPathComponent("Games")
        if isExistingDirectory(commonGames, fileManager: fileManager) {
            appendSuggestion(url: commonGames, label: "C:\\Games", automatic: false)
        }

        for userDir in uniqueBottleUserDirectories(inBottleAt: bottle, fileManager: fileManager) {
            for subpath in ["Games", "Documents/Games"] {
                let candidate = userDir.appendingPathComponent(subpath)
                if isExistingDirectory(candidate, fileManager: fileManager) {
                    let display = windowsDisplayPath(for: candidate, bottleURL: bottle) ?? candidate.path
                    appendSuggestion(url: candidate, label: display, automatic: false)
                }
            }
        }

        return suggestions
    }

    /// Discovers Hikari Field Client's configured download root from its
    /// `settings.json` (`install.root`), with fallback to the default
    /// `Downloads/HikariFieldGames` folder.
    public static func hikariFieldDownloadRoots(inBottleAt bottleURL: URL) -> [URL] {
        let bottle = bottleURL.standardizedFileURL
        let fileManager = FileManager.default
        var seen = Set<String>()
        var roots: [URL] = []

        func record(_ url: URL) {
            let anchored = canonicalizeIfInsideBottle(url, bottleURL: bottle)
            guard isExistingDirectory(anchored, fileManager: fileManager) else { return }
            let canonical = anchored.resolvingSymlinksInPath().standardizedFileURL.path
            if seen.insert(canonical).inserted {
                roots.append(anchored)
            }
        }

        for userDir in uniqueBottleUserDirectories(inBottleAt: bottle, fileManager: fileManager) {
            let settingsURL = userDir
                .appendingPathComponent("AppData/Roaming/hikari-field-client/settings.json")
            if let data = try? Data(contentsOf: settingsURL),
               let settings = try? JSONDecoder().decode(HikariFieldSettings.self, from: data),
               let rawRoot = settings.install?.root,
               let resolved = resolveInputPath(rawRoot, bottleURL: bottle) {
                record(resolved)
            }

            let defaultDownloads = userDir.appendingPathComponent("Downloads/HikariFieldGames")
            record(defaultDownloads)
        }

        return roots
    }

    private static func uniqueBottleUserDirectories(
        inBottleAt bottleURL: URL,
        fileManager: FileManager
    ) -> [URL] {
        let usersDir = bottleURL.appendingPathComponent("drive_c/users")
        guard let children = try? fileManager.contentsOfDirectory(
            at: usersDir,
            includingPropertiesForKeys: [.isDirectoryKey, .isSymbolicLinkKey],
            options: [.skipsHiddenFiles]
        )
        else {
            return []
        }

        var seen = Set<String>()
        var directories: [URL] = []
        for child in children {
            let name = child.lastPathComponent.lowercased()
            if name == "public" || name == "default" { continue }
            let anchored = canonicalizeIfInsideBottle(child, bottleURL: bottleURL)
            guard isExistingDirectory(anchored, fileManager: fileManager) else { continue }
            let canonical = anchored.resolvingSymlinksInPath().standardizedFileURL.path
            if seen.insert(canonical).inserted {
                directories.append(anchored)
            }
        }
        return directories.sorted { $0.lastPathComponent < $1.lastPathComponent }
    }

    private static func windowsDriveCRelativePath(from raw: String) -> String? {
        guard raw.count >= 2 else { return nil }
        let first = raw[raw.startIndex]
        let second = raw[raw.index(after: raw.startIndex)]
        guard first == "C" || first == "c", second == ":" else { return nil }
        let remainder = raw.dropFirst(2)
        if remainder.isEmpty {
            return ""
        }
        guard remainder.first == "\\" || remainder.first == "/" else { return nil }
        let normalized = remainder
            .replacingOccurrences(of: "\\", with: "/")
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return normalized
    }

    private static func bottleDriveCRelativePath(from raw: String) -> String? {
        let normalized = raw.replacingOccurrences(of: "\\", with: "/")
        let lower = normalized.lowercased()
        if lower == "drive_c" {
            return ""
        }
        guard lower.hasPrefix("drive_c/") else { return nil }
        return String(normalized.dropFirst("drive_c/".count))
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
    }

    private static func isWithin(_ url: URL, parent: URL) -> Bool {
        let path = url.standardizedFileURL.path
        let parentPath = parent.standardizedFileURL.path
        return path == parentPath || path.hasPrefix(parentPath + "/")
    }

    private static func canonicalizeIfInsideBottle(_ url: URL, bottleURL: URL) -> URL {
        let fileManager = FileManager.default
        guard fileManager.fileExists(atPath: url.path) else { return url }

        let bottle = bottleURL.standardizedFileURL
        let bottleCanonical = bottle.resolvingSymlinksInPath().standardizedFileURL.path
        let resolved = url.resolvingSymlinksInPath().standardizedFileURL
        let resolvedPath = resolved.path

        if resolvedPath == bottleCanonical {
            return bottle
        }
        if resolvedPath.hasPrefix(bottleCanonical + "/") {
            let relative = String(resolvedPath.dropFirst(bottleCanonical.count + 1))
            return bottle.appendingPathComponent(relative).standardizedFileURL
        }
        // Only canonicalize symlinks that originated inside the bottle (e.g. a
        // Wine user folder linked to a host directory); leave external paths alone.
        if isWithin(url, parent: bottle) {
            return resolved
        }
        return url
    }

    private static func isExistingDirectory(_ url: URL, fileManager: FileManager) -> Bool {
        var isDir: ObjCBool = false
        return fileManager.fileExists(atPath: url.path, isDirectory: &isDir) && isDir.boolValue
    }
}
