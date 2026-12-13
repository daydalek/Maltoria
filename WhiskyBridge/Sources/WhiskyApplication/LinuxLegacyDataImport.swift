//
//  LinuxLegacyDataImport.swift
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

/// Copies Linux user data from the `whisky` XDG directories used through 0.9.0
/// into the `maltoria` directories. The original directories are not modified.
///
/// A destination path that already exists is left in place. Bottle directories
/// and `runtime/wine` are copied as a whole only when that destination is
/// absent, so an existing Wine prefix is never merged file by file. Preferences,
/// `BottleVM.plist` and `Wine Engines.json` keep every value already stored and
/// only gain keys or bottle registrations that the destination does not have.
public enum LinuxLegacyDataImport {
    public struct Roots: Equatable, Sendable {
        public var config: URL
        public var data: URL
        public var state: URL

        public init(config: URL, data: URL, state: URL) {
            self.config = config
            self.data = data
            self.state = state
        }
    }

    public struct Report: Equatable, Sendable {
        public var sourcePresent: Bool
        public var copied: Int
        public var skipped: Int

        public init(sourcePresent: Bool = false, copied: Int = 0, skipped: Int = 0) {
            self.sourcePresent = sourcePresent
            self.copied = copied
            self.skipped = skipped
        }
    }

    private enum RootKind {
        case config, data, state
    }

    private struct DestinationExists: Error {}

    public static func roots(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> (legacy: Roots, current: Roots) {
        (
            legacy: Roots(
                config: HostPaths.configDirectory(
                    home: home, environment: environment, directoryName: HostPaths.legacyLinuxDirectoryName
                ),
                data: HostPaths.dataDirectory(
                    home: home, environment: environment, directoryName: HostPaths.legacyLinuxDirectoryName
                ),
                state: HostPaths.stateDirectory(
                    home: home, environment: environment, directoryName: HostPaths.legacyLinuxDirectoryName
                )
            ),
            current: Roots(
                config: HostPaths.configDirectory(home: home, environment: environment),
                data: HostPaths.dataDirectory(home: home, environment: environment),
                state: HostPaths.stateDirectory(home: home, environment: environment)
            )
        )
    }

    /// Import between the default XDG directories. Overrides such as
    /// `WHISKY_REGISTRY` are left untouched; the copied registry is the
    /// `BottleVM.plist` inside the Maltoria config directory.
    public static func importFromEnvironment(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        fileManager: FileManager = .default
    ) throws -> Report {
        let pair = roots(home: home, environment: environment)
        return try importData(legacy: pair.legacy, current: pair.current, fileManager: fileManager)
    }

    public static func importData(legacy: Roots, current: Roots, fileManager: FileManager = .default) throws -> Report {
        for pair in [(legacy.config, current.config), (legacy.data, current.data), (legacy.state, current.state)] {
            try assertDisjoint(pair.0, pair.1)
        }
        var report = Report()
        // Data is copied before config so BottleVM paths can point at bottles
        // that now exist under the Maltoria data directory.
        try importRoot(
            legacy.data, to: current.data, kind: .data, legacy: legacy, current: current,
            fileManager: fileManager, report: &report
        )
        try importRoot(
            legacy.state, to: current.state, kind: .state, legacy: legacy, current: current,
            fileManager: fileManager, report: &report
        )
        try importRoot(
            legacy.config, to: current.config, kind: .config, legacy: legacy, current: current,
            fileManager: fileManager, report: &report
        )
        return report
    }
}

extension LinuxLegacyDataImport {
    private static func importRoot(
        _ legacyRoot: URL,
        to currentRoot: URL,
        kind: RootKind,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        report: inout Report
    ) throws {
        guard isDirectory(legacyRoot, fileManager: fileManager) else { return }
        report.sourcePresent = true
        try fileManager.createDirectory(at: currentRoot, withIntermediateDirectories: true)
        removeStaging(under: currentRoot, fileManager: fileManager)
        let children = try fileManager.contentsOfDirectory(
            at: legacyRoot, includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey], options: []
        )
        for child in children where !child.lastPathComponent.hasPrefix(".maltoria-import-") {
            try transfer(
                child,
                to: currentRoot.appendingPathComponent(child.lastPathComponent),
                relative: child.lastPathComponent,
                legacy: legacy,
                current: current,
                kind: kind,
                fileManager: fileManager,
                report: &report
            )
        }
    }

    private static func transfer(
        _ source: URL,
        to destination: URL,
        relative: String,
        legacy: Roots,
        current: Roots,
        kind: RootKind,
        fileManager: FileManager,
        report: inout Report
    ) throws {
        guard exists(source, fileManager: fileManager) else { return }
        if kind == .config, isConfigDocument(relative), !isSymlink(source), !isRealDirectory(
            source,
            fileManager: fileManager
        ) {
            try mergeConfigDocument(
                source, to: destination, name: relative, legacy: legacy, current: current,
                fileManager: fileManager, report: &report
            )
            return
        }
        let atomic = kind == .data && isAtomicDataPath(relative)
        if exists(destination, fileManager: fileManager) {
            if atomic || isSymlink(source) || !isRealDirectory(source, fileManager: fileManager)
                || !isRealDirectory(destination, fileManager: fileManager) {
                report.skipped += nodeCount(source, fileManager: fileManager)
                return
            }
            let children = try fileManager.contentsOfDirectory(
                at: source, includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey], options: []
            )
            for child in children where !child.lastPathComponent.hasPrefix(".maltoria-import-") {
                try transfer(
                    child,
                    to: destination.appendingPathComponent(child.lastPathComponent),
                    relative: relative + "/" + child.lastPathComponent,
                    legacy: legacy,
                    current: current,
                    kind: kind,
                    fileManager: fileManager,
                    report: &report
                )
            }
            return
        }
        do {
            try copyAtomically(source, to: destination, fileManager: fileManager)
            report.copied += nodeCount(source, fileManager: fileManager)
        } catch is DestinationExists {
            report.skipped += nodeCount(source, fileManager: fileManager)
        }
    }

    private static func isConfigDocument(_ relative: String) -> Bool {
        relative == "preferences.plist" || relative == "BottleVM.plist" || relative == "Wine Engines.json"
    }

    private static func isAtomicDataPath(_ relative: String) -> Bool {
        if relative == "runtime/wine" { return true }
        guard relative.hasPrefix("Bottles/") else { return false }
        return !relative.dropFirst("Bottles/".count).contains("/")
    }
}

extension LinuxLegacyDataImport {
    private static func mergeConfigDocument(
        _ source: URL,
        to destination: URL,
        name: String,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        report: inout Report
    ) throws {
        // Same process-shared lock the live writers use, so a concurrent
        // preference, registry, or engine update is not overwritten.
        try HostFileLock().withExclusiveLock(at: destination.appendingPathExtension("lock")) {
            try mergeLockedConfigDocument(
                source, to: destination, name: name, legacy: legacy, current: current,
                fileManager: fileManager, report: &report
            )
        }
    }

    private static func mergeLockedConfigDocument(
        _ source: URL,
        to destination: URL,
        name: String,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        report: inout Report
    ) throws {
        let sourceData = try Data(contentsOf: source)
        switch name {
        case "Wine Engines.json":
            try mergeEngines(
                sourceData, destination: destination, legacy: legacy, current: current,
                fileManager: fileManager, report: &report
            )
        case "BottleVM.plist":
            try mergePropertyList(
                sourceData, destination: destination, legacy: legacy, current: current,
                fileManager: fileManager, report: &report, merge: mergeBottleRegistry
            )
        default:
            try mergePropertyList(
                sourceData, destination: destination, legacy: legacy, current: current,
                fileManager: fileManager, report: &report, merge: mergePreferences
            )
        }
    }

    private static func mergePropertyList(
        _ sourceData: Data,
        destination: URL,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        report: inout Report,
        merge: ([String: Any], [String: Any], Roots, Roots, FileManager) -> [String: Any]?
    ) throws {
        var sourceFormat = PropertyListSerialization.PropertyListFormat.xml
        guard let sourceObject = try? PropertyListSerialization.propertyList(
            from: sourceData, options: [], format: &sourceFormat
        ) as? [String: Any]
        else {
            try copyUnparsed(sourceData, to: destination, fileManager: fileManager, report: &report)
            return
        }
        let destinationObject: [String: Any]
        var format = sourceFormat
        if exists(destination, fileManager: fileManager), !isSymlink(destination),
           let data = try? Data(contentsOf: destination),
           let object = try? PropertyListSerialization
           .propertyList(from: data, options: [], format: &format) as? [String: Any] {
            destinationObject = object
        } else if exists(destination, fileManager: fileManager) {
            report.skipped += 1
            return
        } else {
            destinationObject = [:]
        }
        guard let merged = merge(destinationObject, sourceObject, legacy, current, fileManager) else {
            report.skipped += 1
            return
        }
        let data = try PropertyListSerialization.data(fromPropertyList: merged, format: format, options: 0)
        try writeAtomically(data, to: destination, fileManager: fileManager)
        report.copied += 1
    }

    private static func mergePreferences(
        _ destination: [String: Any], _ source: [String: Any], legacy: Roots, current: Roots, fileManager: FileManager
    ) -> [String: Any]? {
        var merged = destination
        var changed = destination.isEmpty && !source.isEmpty
        for (key, value) in source where merged[key] == nil {
            if key == "defaultBottleLocation", let path = stringPath(value) {
                let relocated = relocate(
                    path,
                    legacy: legacy,
                    current: current,
                    fileManager: fileManager,
                    requireDestination: false
                ) ?? path
                merged[key] = storedPath(relocated, like: value)
            } else {
                merged[key] = value
            }
            changed = true
        }
        return changed ? merged : nil
    }

    private static func mergeBottleRegistry(
        _ destination: [String: Any], _ source: [String: Any], legacy: Roots, current: Roots, fileManager: FileManager
    ) -> [String: Any]? {
        var merged = destination
        var changed = destination.isEmpty && !source.isEmpty
        for (key, value) in source where key != "paths" && merged[key] == nil {
            merged[key] = value
            changed = true
        }
        let existing = pathList(merged["paths"])
        var seen = Set(existing.map { normalize($0) })
        var paths = existing
        for path in pathList(source["paths"]) {
            let relocated = relocate(
                path,
                legacy: legacy,
                current: current,
                fileManager: fileManager,
                requireDestination: true
            ) ?? path
            if seen.insert(normalize(relocated)).inserted {
                paths.append(relocated)
                changed = true
            }
        }
        if changed {
            merged["paths"] = paths.map { URL(fileURLWithPath: $0).absoluteString }
            return merged
        }
        return nil
    }

    private static func mergeEngines(
        _ sourceData: Data,
        destination: URL,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        report: inout Report
    ) throws {
        guard var sourceObject = (try? JSONSerialization.jsonObject(with: sourceData)) as? [String: Any] else {
            try copyUnparsed(sourceData, to: destination, fileManager: fileManager, report: &report)
            return
        }
        var destinationObject: [String: Any] = [:]
        if exists(destination, fileManager: fileManager), !isSymlink(destination),
           let data = try? Data(contentsOf: destination),
           let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
            destinationObject = object
        } else if exists(destination, fileManager: fileManager) {
            report.skipped += 1
            return
        }
        var changed = destinationObject.isEmpty && !sourceObject.isEmpty
        for (key, value) in sourceObject where key != "engines" && destinationObject[key] == nil {
            destinationObject[key] = value
            changed = true
        }
        var engines = destinationObject["engines"] as? [[String: Any]] ?? []
        let sourceEngines = sourceObject["engines"] as? [[String: Any]] ?? []
        var seen = Set(engines.compactMap { $0["id"] as? String })
        for var engine in sourceEngines {
            guard let id = engine["id"] as? String, seen.insert(id).inserted else { continue }
            if let path = engine["path"] as? String {
                engine["path"] = relocate(
                    path,
                    legacy: legacy,
                    current: current,
                    fileManager: fileManager,
                    requireDestination: true
                ) ?? path
            }
            engines.append(engine)
            changed = true
        }
        guard changed else {
            report.skipped += 1
            return
        }
        destinationObject["engines"] = engines
        sourceObject = destinationObject
        let data = try JSONSerialization.data(withJSONObject: sourceObject, options: [.prettyPrinted, .sortedKeys])
        try writeAtomically(data, to: destination, fileManager: fileManager)
        report.copied += 1
    }

    private static func copyUnparsed(
        _ data: Data, to destination: URL, fileManager: FileManager, report: inout Report
    ) throws {
        if exists(destination, fileManager: fileManager) {
            report.skipped += 1
            return
        }
        try writeAtomically(data, to: destination, fileManager: fileManager)
        report.copied += 1
    }

    /// Map a path that lives under a legacy XDG root onto the matching Maltoria root.
    /// Bottle and engine paths move only when the destination already exists,
    /// so a registry entry is not pointed at a copy that was not made.
    /// `defaultBottleLocation` uses `requireDestination: false`.
    private static func relocate(
        _ path: String, legacy: Roots, current: Roots, fileManager: FileManager, requireDestination: Bool
    ) -> String? {
        let pairs = [
            (legacy.data, current.data), (legacy.config, current.config), (legacy.state, current.state)
        ]
        for (legacyRoot, currentRoot) in pairs {
            if let mapped = relocate(
                path,
                from: legacyRoot,
                to: currentRoot,
                fileManager: fileManager,
                requireDestination: requireDestination
            ) {
                return mapped
            }
        }
        return nil
    }

    private static func relocate(
        _ path: String, from legacyRoot: URL, to currentRoot: URL, fileManager: FileManager, requireDestination: Bool
    ) -> String? {
        guard let rest = relative(path, under: legacyRoot) else { return nil }
        let mapped = rest.isEmpty ? normalize(currentRoot.path) : normalize(currentRoot.path) + "/" + rest
        if requireDestination, !exists(URL(fileURLWithPath: mapped), fileManager: fileManager) {
            return nil
        }
        return mapped
    }

    private static func relative(_ path: String, under root: URL) -> String? {
        let path = normalize(path)
        let root = normalize(root.path)
        if path == root { return "" }
        let prefix = root + "/"
        guard path.hasPrefix(prefix) else { return nil }
        return String(path.dropFirst(prefix.count))
    }

    private static func pathList(_ value: Any?) -> [String] {
        guard let values = value as? [Any] else { return [] }
        return values.compactMap(stringPath)
    }

    private static func stringPath(_ value: Any) -> String? {
        if let path = value as? String { return decodedPath(path) }
        if let data = value as? Data, let path = String(data: data, encoding: .utf8) { return decodedPath(path) }
        if let dictionary = value as? [String: Any], let relative = dictionary["relative"] as? String {
            return decodedPath(relative)
        }
        return nil
    }

    private static func storedPath(_ path: String, like original: Any) -> Any {
        if let raw = original as? String, raw.hasPrefix("file:") {
            return URL(fileURLWithPath: path).absoluteString
        }
        if var dictionary = original as? [String: Any], let relative = dictionary["relative"] as? String {
            dictionary["relative"] = relative.hasPrefix("file:") ? URL(fileURLWithPath: path).absoluteString : path
            return dictionary
        }
        return path
    }

    private static func decodedPath(_ raw: String) -> String {
        if raw.hasPrefix("file:"), let url = URL(string: raw), url.isFileURL {
            return url.path
        }
        return raw
    }

    private static func copyAtomically(_ source: URL, to destination: URL, fileManager: FileManager) throws {
        let parent = destination.deletingLastPathComponent()
        try fileManager.createDirectory(at: parent, withIntermediateDirectories: true)
        let staging = parent.appendingPathComponent(".maltoria-import-\(UUID().uuidString)")
        do {
            try fileManager.copyItem(at: source, to: staging)
            if exists(destination, fileManager: fileManager) {
                try? fileManager.removeItem(at: staging)
                throw DestinationExists()
            }
            try fileManager.moveItem(at: staging, to: destination)
        } catch {
            try? fileManager.removeItem(at: staging)
            throw error
        }
    }

    private static func writeAtomically(_ data: Data, to destination: URL, fileManager: FileManager) throws {
        try fileManager.createDirectory(
            at: destination.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try data.write(to: destination, options: .atomic)
    }

    private static func removeStaging(under root: URL, fileManager: FileManager) {
        guard let enumerator = fileManager.enumerator(
            at: root, includingPropertiesForKeys: [.isSymbolicLinkKey], options: []
        )
        else { return }
        var staging: [URL] = []
        while let item = enumerator.nextObject() as? URL {
            if item.lastPathComponent.hasPrefix(".maltoria-import-") {
                staging.append(item)
                enumerator.skipDescendants()
                continue
            }
            if isSymlink(item) { enumerator.skipDescendants() }
        }
        for url in staging {
            try? fileManager.removeItem(at: url)
        }
    }

    private static func nodeCount(_ url: URL, fileManager: FileManager) -> Int {
        if isSymlink(url) { return 1 }
        guard isRealDirectory(url, fileManager: fileManager),
              let children = try? fileManager.contentsOfDirectory(
                  at: url, includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey], options: []
              )
        else { return 1 }
        return 1 + children.reduce(0) { $0 + nodeCount($1, fileManager: fileManager) }
    }

    private static func exists(_ url: URL, fileManager: FileManager) -> Bool {
        if fileManager.fileExists(atPath: url.path) { return true }
        return isSymlink(url)
    }

    private static func isDirectory(_ url: URL, fileManager: FileManager) -> Bool {
        var directory: ObjCBool = false
        return fileManager.fileExists(atPath: url.path, isDirectory: &directory) && directory.boolValue
    }

    private static func isRealDirectory(_ url: URL, fileManager: FileManager) -> Bool {
        isDirectory(url, fileManager: fileManager) && !isSymlink(url)
    }

    private static func isSymlink(_ url: URL) -> Bool {
        (try? url.resourceValues(forKeys: [.isSymbolicLinkKey]))?.isSymbolicLink == true
    }

    private static func normalize(_ path: String) -> String {
        var path = URL(fileURLWithPath: path).standardizedFileURL.path
        while path.count > 1, path.hasSuffix("/") {
            path.removeLast()
        }
        return path
    }

    private static func assertDisjoint(_ legacy: URL, _ current: URL) throws {
        let source = normalize(legacy.path)
        let destination = normalize(current.path)
        if source == destination || source.hasPrefix(destination + "/") || destination.hasPrefix(source + "/") {
            throw CocoaError(.fileWriteInvalidFileName)
        }
    }
}
