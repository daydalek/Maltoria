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

    private struct MeasuredRoot {
        let source: URL
        let destination: URL
        let kind: RootKind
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
        fileManager: FileManager = .default,
        progress: (@Sendable (Progress) -> Void)? = nil
    ) throws -> Report {
        let pair = roots(home: home, environment: environment)
        return try importData(
            legacy: pair.legacy, current: pair.current, fileManager: fileManager, progress: progress
        )
    }

    public static func importData(
        legacy: Roots,
        current: Roots,
        fileManager: FileManager = .default,
        progress: (@Sendable (Progress) -> Void)? = nil
    ) throws -> Report {
        for pair in [(legacy.config, current.config), (legacy.data, current.data), (legacy.state, current.state)] {
            try assertDisjoint(pair.0, pair.1)
        }
        let state = ImportState(progress: progress)
        try measure(legacy: legacy, current: current, fileManager: fileManager, state: state)
        state.beginCopying()
        // Data is copied before config so BottleVM paths can point at bottles
        // that now exist under the Maltoria data directory.
        try importRoot(
            legacy.data, to: current.data, kind: .data, legacy: legacy, current: current,
            fileManager: fileManager, state: state
        )
        try importRoot(
            legacy.state, to: current.state, kind: .state, legacy: legacy, current: current,
            fileManager: fileManager, state: state
        )
        try importRoot(
            legacy.config, to: current.config, kind: .config, legacy: legacy, current: current,
            fileManager: fileManager, state: state
        )
        state.finish()
        return state.report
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
        state: ImportState
    ) throws {
        guard isDirectory(legacyRoot, fileManager: fileManager) else { return }
        state.report.sourcePresent = true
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
                state: state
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
        state: ImportState
    ) throws {
        guard exists(source, fileManager: fileManager) else { return }
        if kind == .config, isConfigDocument(relative), !isSymlink(source), !isRealDirectory(
            source,
            fileManager: fileManager
        ) {
            try mergeConfigDocument(
                source, to: destination, name: relative, legacy: legacy, current: current,
                fileManager: fileManager, state: state
            )
            return
        }
        let atomic = kind == .data && isAtomicDataPath(relative)
        if exists(destination, fileManager: fileManager) {
            if atomic || isSymlink(source) || !isRealDirectory(source, fileManager: fileManager)
                || !isRealDirectory(destination, fileManager: fileManager) {
                state.report.skipped += nodeCount(source, fileManager: fileManager)
                state.publish()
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
                    state: state
                )
            }
            return
        }
        do {
            try copyAtomically(
                source, to: destination, relative: relative, fileManager: fileManager, state: state
            )
            state.report.copied += nodeCount(source, fileManager: fileManager)
            state.publish()
        } catch is DestinationExists {
            state.report.skipped += nodeCount(source, fileManager: fileManager)
            state.publish()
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
        state: ImportState
    ) throws {
        // Same process-shared lock the live writers use, so a concurrent
        // preference, registry, or engine update is not overwritten.
        try HostFileLock().withExclusiveLock(at: destination.appendingPathExtension("lock")) {
            try mergeLockedConfigDocument(
                source, to: destination, name: name, legacy: legacy, current: current,
                fileManager: fileManager, state: state
            )
        }
        state.addBytes(fileSize(source))
        state.publish()
    }

    private static func mergeLockedConfigDocument(
        _ source: URL,
        to destination: URL,
        name: String,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        state: ImportState
    ) throws {
        let sourceData = try Data(contentsOf: source)
        switch name {
        case "Wine Engines.json":
            try mergeEngines(
                sourceData, destination: destination, legacy: legacy, current: current,
                fileManager: fileManager, state: state
            )
        case "BottleVM.plist":
            try mergePropertyList(
                sourceData, destination: destination, legacy: legacy, current: current,
                fileManager: fileManager, state: state, merge: mergeBottleRegistry
            )
        default:
            try mergePropertyList(
                sourceData, destination: destination, legacy: legacy, current: current,
                fileManager: fileManager, state: state, merge: mergePreferences
            )
        }
    }

    private static func mergePropertyList(
        _ sourceData: Data,
        destination: URL,
        legacy: Roots,
        current: Roots,
        fileManager: FileManager,
        state: ImportState,
        merge: ([String: Any], [String: Any], Roots, Roots, FileManager) -> [String: Any]?
    ) throws {
        var sourceFormat = PropertyListSerialization.PropertyListFormat.xml
        guard let sourceObject = try? PropertyListSerialization.propertyList(
            from: sourceData, options: [], format: &sourceFormat
        ) as? [String: Any]
        else {
            try copyUnparsed(sourceData, to: destination, fileManager: fileManager, state: state)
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
            state.report.skipped += 1
            return
        } else {
            destinationObject = [:]
        }
        guard let merged = merge(destinationObject, sourceObject, legacy, current, fileManager) else {
            state.report.skipped += 1
            return
        }
        let data = try PropertyListSerialization.data(fromPropertyList: merged, format: format, options: 0)
        try writeAtomically(data, to: destination, fileManager: fileManager)
        state.report.copied += 1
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
        state: ImportState
    ) throws {
        guard var sourceObject = (try? JSONSerialization.jsonObject(with: sourceData)) as? [String: Any] else {
            try copyUnparsed(sourceData, to: destination, fileManager: fileManager, state: state)
            return
        }
        var destinationObject: [String: Any] = [:]
        if exists(destination, fileManager: fileManager), !isSymlink(destination),
           let data = try? Data(contentsOf: destination),
           let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
            destinationObject = object
        } else if exists(destination, fileManager: fileManager) {
            state.report.skipped += 1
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
            state.report.skipped += 1
            return
        }
        destinationObject["engines"] = engines
        sourceObject = destinationObject
        let data = try JSONSerialization.data(withJSONObject: sourceObject, options: [.prettyPrinted, .sortedKeys])
        try writeAtomically(data, to: destination, fileManager: fileManager)
        state.report.copied += 1
    }

    private static func copyUnparsed(
        _ data: Data, to destination: URL, fileManager: FileManager, state: ImportState
    ) throws {
        if exists(destination, fileManager: fileManager) {
            state.report.skipped += 1
            return
        }
        try writeAtomically(data, to: destination, fileManager: fileManager)
        state.report.copied += 1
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

    private static func copyAtomically(
        _ source: URL,
        to destination: URL,
        relative: String,
        fileManager: FileManager,
        state: ImportState
    ) throws {
        let parent = destination.deletingLastPathComponent()
        try fileManager.createDirectory(at: parent, withIntermediateDirectories: true)
        let staging = parent.appendingPathComponent(".maltoria-import-\(UUID().uuidString)")
        do {
            try copyTree(source, to: staging, relative: relative, fileManager: fileManager, state: state)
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

extension LinuxLegacyDataImport {
    /// Byte progress for one import. `phase` is `scanning` while the copy size
    /// is measured, then `copying`.
    public struct Progress: Equatable, Sendable {
        public var phase: String
        public var copied: Int
        public var skipped: Int
        public var bytesDone: Int64
        public var bytesTotal: Int64
        public var current: String

        public init(
            phase: String = "scanning",
            copied: Int = 0,
            skipped: Int = 0,
            bytesDone: Int64 = 0,
            bytesTotal: Int64 = 0,
            current: String = ""
        ) {
            self.phase = phase
            self.copied = copied
            self.skipped = skipped
            self.bytesDone = bytesDone
            self.bytesTotal = bytesTotal
            self.current = current
        }
    }

    /// Remembers a yes/no answer so the first-launch question is not repeated.
    public static let offerFileName = "legacy-import-offer"

    public static func shouldAsk(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        fileManager: FileManager = .default
    ) -> Bool {
        if fileManager.fileExists(atPath: offerURL(home: home, environment: environment).path) {
            return false
        }
        let legacy = roots(home: home, environment: environment).legacy
        return isDirectory(legacy.config, fileManager: fileManager)
            || isDirectory(legacy.data, fileManager: fileManager)
            || isDirectory(legacy.state, fileManager: fileManager)
    }

    public static func recordOffer(
        declined: Bool,
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        fileManager: FileManager = .default
    ) throws {
        let url = offerURL(home: home, environment: environment)
        try fileManager.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let text = declined ? "declined\n" : "done\n"
        try Data(text.utf8).write(to: url, options: .atomic)
    }

    private static func offerURL(home: URL, environment: [String: String]) -> URL {
        HostPaths.configDirectory(home: home, environment: environment).appendingPathComponent(offerFileName)
    }
}

extension LinuxLegacyDataImport {
    final class ImportState {
        var report = Report()
        let sink: ProgressSink

        init(progress: (@Sendable (Progress) -> Void)?) {
            sink = ProgressSink(progress)
        }

        func beginCopying() {
            sink.update { $0.phase = "copying" }
        }

        func note(current: String) {
            publish(current: current)
        }

        func publish(current: String? = nil) {
            let copied = report.copied
            let skipped = report.skipped
            sink.update { snap in
                if let current { snap.current = current }
                snap.copied = copied
                snap.skipped = skipped
            }
        }

        func addTotal(_ count: Int64) {
            guard count > 0 else { return }
            sink.update { $0.bytesTotal += count }
        }

        func addBytes(_ count: Int64) {
            guard count > 0 else { return }
            sink.update { $0.bytesDone += count }
        }

        func finish() {
            let copied = report.copied
            let skipped = report.skipped
            sink.update { snap in
                snap.phase = "copying"
                snap.copied = copied
                snap.skipped = skipped
                if snap.bytesDone < snap.bytesTotal { snap.bytesDone = snap.bytesTotal }
                snap.current = ""
            }
        }
    }

    final class ProgressSink: @unchecked Sendable {
        private let lock = NSLock()
        private var value = Progress()
        private let notify: (@Sendable (Progress) -> Void)?

        init(_ notify: (@Sendable (Progress) -> Void)?) {
            self.notify = notify
        }

        func update(_ body: (inout Progress) -> Void) {
            lock.lock()
            body(&value)
            let snapshot = value
            lock.unlock()
            notify?(snapshot)
        }

        func latest() -> Progress {
            lock.lock()
            defer { lock.unlock() }
            return value
        }
    }

    private static func measure(
        legacy: Roots, current: Roots, fileManager: FileManager, state: ImportState
    ) throws {
        let pairs = [
            MeasuredRoot(source: legacy.data, destination: current.data, kind: .data),
            MeasuredRoot(source: legacy.state, destination: current.state, kind: .state),
            MeasuredRoot(source: legacy.config, destination: current.config, kind: .config)
        ]
        for pair in pairs {
            guard isDirectory(pair.source, fileManager: fileManager) else { continue }
            try measureChildren(
                of: pair.source, to: pair.destination, relative: "", kind: pair.kind,
                fileManager: fileManager, state: state
            )
        }
    }

    private static func measureChildren(
        of source: URL,
        to destination: URL,
        relative: String,
        kind: RootKind,
        fileManager: FileManager,
        state: ImportState
    ) throws {
        let children = try fileManager.contentsOfDirectory(
            at: source, includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey], options: []
        )
        for child in children where !child.lastPathComponent.hasPrefix(".maltoria-import-") {
            let name = child.lastPathComponent
            let childRelative = relative.isEmpty ? name : relative + "/" + name
            try measureNode(
                child,
                to: destination.appendingPathComponent(name),
                relative: childRelative,
                kind: kind,
                fileManager: fileManager,
                state: state
            )
        }
    }

    private static func measureNode(
        _ source: URL,
        to destination: URL,
        relative: String,
        kind: RootKind,
        fileManager: FileManager,
        state: ImportState
    ) throws {
        guard exists(source, fileManager: fileManager) else { return }
        state.note(current: relative)
        if kind == .config, isConfigDocument(relative), !isSymlink(source),
           !isRealDirectory(source, fileManager: fileManager) {
            state.addTotal(fileSize(source))
            return
        }
        let atomic = kind == .data && isAtomicDataPath(relative)
        if exists(destination, fileManager: fileManager) {
            if atomic || isSymlink(source) || !isRealDirectory(source, fileManager: fileManager)
                || !isRealDirectory(destination, fileManager: fileManager) {
                return
            }
            try measureChildren(
                of: source, to: destination, relative: relative, kind: kind,
                fileManager: fileManager, state: state
            )
            return
        }
        state.addTotal(payloadBytes(source, fileManager: fileManager))
    }

    private static func payloadBytes(_ url: URL, fileManager: FileManager) -> Int64 {
        if isSymlink(url) { return 0 }
        if isRealDirectory(url, fileManager: fileManager) {
            let children = (try? fileManager.contentsOfDirectory(
                at: url, includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey], options: []
            )) ?? []
            return children.reduce(Int64(0)) { total, child in
                child.lastPathComponent.hasPrefix(".maltoria-import-")
                    ? total : total + payloadBytes(child, fileManager: fileManager)
            }
        }
        return fileSize(url)
    }

    private static func fileSize(_ url: URL) -> Int64 {
        guard !isSymlink(url), isRegularFile(url) else { return 0 }
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
        return Int64(size)
    }

    private static func isRegularFile(_ url: URL) -> Bool {
        (try? url.resourceValues(forKeys: [.isRegularFileKey]))?.isRegularFile == true
    }

    private static func copyTree(
        _ source: URL,
        to destination: URL,
        relative: String,
        fileManager: FileManager,
        state: ImportState
    ) throws {
        state.note(current: relative)
        if isSymlink(source) {
            let target = try fileManager.destinationOfSymbolicLink(atPath: source.path)
            try fileManager.createSymbolicLink(atPath: destination.path, withDestinationPath: target)
            return
        }
        if isRealDirectory(source, fileManager: fileManager) {
            try fileManager.createDirectory(at: destination, withIntermediateDirectories: true)
            applyPermissions(from: source, to: destination, fileManager: fileManager)
            let children = try fileManager.contentsOfDirectory(
                at: source, includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey], options: []
            )
            for child in children where !child.lastPathComponent.hasPrefix(".maltoria-import-") {
                try copyTree(
                    child,
                    to: destination.appendingPathComponent(child.lastPathComponent),
                    relative: relative + "/" + child.lastPathComponent,
                    fileManager: fileManager,
                    state: state
                )
            }
            return
        }
        try streamFile(source, to: destination, state: state)
        applyPermissions(from: source, to: destination, fileManager: fileManager)
    }

    private static func streamFile(_ source: URL, to destination: URL, state: ImportState) throws {
        if !isRegularFile(source) {
            try FileManager.default.copyItem(at: source, to: destination)
            state.addBytes(fileSize(source))
            return
        }
        guard let input = InputStream(url: source) else { throw CocoaError(.fileReadUnknown) }
        guard let output = OutputStream(url: destination, append: false) else {
            throw CocoaError(.fileWriteUnknown)
        }
        input.open()
        output.open()
        defer {
            input.close()
            output.close()
        }
        let length = 256 * 1_024
        var buffer = [UInt8](repeating: 0, count: length)
        while true {
            let count = input.read(&buffer, maxLength: length)
            if count < 0 { throw input.streamError ?? CocoaError(.fileReadUnknown) }
            if count == 0 { break }
            try writeStream(output, buffer: &buffer, count: count)
            state.addBytes(Int64(count))
        }
    }

    private static func writeStream(_ output: OutputStream, buffer: inout [UInt8], count: Int) throws {
        var sent = 0
        while sent < count {
            let wrote = buffer.withUnsafeBytes { raw -> Int in
                guard let base = raw.bindMemory(to: UInt8.self).baseAddress else { return -1 }
                return output.write(base.advanced(by: sent), maxLength: count - sent)
            }
            if wrote < 0 { throw output.streamError ?? CocoaError(.fileWriteUnknown) }
            if wrote == 0 { throw CocoaError(.fileWriteUnknown) }
            sent += wrote
        }
    }

    private static func applyPermissions(from source: URL, to destination: URL, fileManager: FileManager) {
        guard let mode = try? fileManager.attributesOfItem(atPath: source.path)[.posixPermissions] else { return }
        try? fileManager.setAttributes([.posixPermissions: mode], ofItemAtPath: destination.path)
    }
}
