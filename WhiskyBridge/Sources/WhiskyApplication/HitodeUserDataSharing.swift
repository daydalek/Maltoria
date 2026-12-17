//
//  HitodeUserDataSharing.swift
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

/// Shares user save/data directories between a bottle's Wine prefix and its
/// Hitode (`adv-run`) prefix (`<bottle>/AdvRun Data/wine/`) using relative
/// symlinks while keeping `windows/`, system DLLs, `dosdevices/`, and Wine
/// registries completely isolated.
///
/// Shared directories:
/// - `AdvRun Data/wine/drive_c/users/Player` → `../../../../drive_c/users/<wineUser>`
/// - `AdvRun Data/wine/drive_c/users/Public` → `../../../../drive_c/users/Public`
/// - `AdvRun Data/wine/drive_c/ProgramData`  → `../../../drive_c/ProgramData`
public enum HitodeUserDataSharing {
    public enum Resolution: String, Equatable, Sendable {
        case keepWine
        case keepHitode
    }

    public struct ConflictSummary: Equatable, Sendable {
        public let wineFileCount: Int
        public let hitodeFileCount: Int
        public let wineLatestModified: Int64?
        public let hitodeLatestModified: Int64?
        public let wineSamples: [String]
        public let hitodeSamples: [String]
        public let wineDocumentsHostLinked: Bool

        public init(
            wineFileCount: Int,
            hitodeFileCount: Int,
            wineLatestModified: Int64?,
            hitodeLatestModified: Int64?,
            wineSamples: [String],
            hitodeSamples: [String],
            wineDocumentsHostLinked: Bool
        ) {
            self.wineFileCount = wineFileCount
            self.hitodeFileCount = hitodeFileCount
            self.wineLatestModified = wineLatestModified
            self.hitodeLatestModified = hitodeLatestModified
            self.wineSamples = wineSamples
            self.hitodeSamples = hitodeSamples
            self.wineDocumentsHostLinked = wineDocumentsHostLinked
        }

        public func jsonValue() -> JSONValue {
            .object([
                "wineFileCount": .integer(Int64(wineFileCount)),
                "hitodeFileCount": .integer(Int64(hitodeFileCount)),
                "wineLatestModified": wineLatestModified.map(JSONValue.integer) ?? .null,
                "hitodeLatestModified": hitodeLatestModified.map(JSONValue.integer) ?? .null,
                "wineSamples": .array(wineSamples.map(JSONValue.string)),
                "hitodeSamples": .array(hitodeSamples.map(JSONValue.string)),
                "wineDocumentsHostLinked": .bool(wineDocumentsHostLinked)
            ])
        }
    }

    public enum EnableOutcome: Equatable, Sendable {
        /// All three user-data slots are already symlinked to the bottle's Wine prefix.
        case alreadyLinked
        /// Both sides contain user data (or Wine's host-linked Documents collides with Hitode files).
        /// Nothing on disk was modified.
        case conflict(ConflictSummary)
        /// Sharing is now active. `backupPath` is non-nil when displaced data was moved to backup.
        case enabled(backupPath: URL?)
    }

    public enum SharingError: LocalizedError, Equatable {
        case invalidBottle(String)
        case operationFailed(String)

        public var errorDescription: String? {
            switch self {
            case let .invalidBottle(detail): detail
            case let .operationFailed(detail): detail
            }
        }
    }

    // MARK: - Internal Layout

    private enum SlotKind: String, CaseIterable {
        case userProfile
        case publicProfile
        case programData
    }

    private struct Slot {
        let kind: SlotKind
        let wineURL: URL
        let hitodeURL: URL
        let relativeLinkTarget: String
        let samplePrefix: String
        let backupName: String
    }

    private enum EntryKind {
        case absent
        case symlink
        case directory
        case regularFile
        case other
    }

    private struct ScanStats {
        var fileCount: Int = 0
        var latestModified: Date?
        var samples: [String] = []
    }

    private static let maxSampleCount = 5
    private static let maxVisitedEntries = 10_000

    private static let noiseFileNames: Set<String> = [
        ".ds_store",
        "desktop.ini",
        "thumbs.db",
        "ntuser.dat",
        "ntuser.dat.log",
        "ntuser.dat.log1",
        "ntuser.dat.log2",
        "ntuser.ini",
        "usrclass.dat",
        "usrclass.dat.log"
    ]

    private static let noiseExtensions: Set<String> = [
        "tmp",
        "temp",
        "log",
        "lock",
        "lck"
    ]

    private static let profileTopLevelNoiseDirs: Set<String> = [
        "temp",
        "recent",
        "sendto",
        "nethood",
        "printhood",
        "templates",
        "cookies",
        "start menu"
    ]

    private static let profileNestedNoiseDirs: Set<String> = [
        "appdata/local/temp",
        "appdata/local/microsoft",
        "appdata/locallow/microsoft",
        "appdata/roaming/microsoft",
        "appdata/local/wine",
        "appdata/roaming/wine"
    ]

    /// System directories inside `drive_c/ProgramData` that belong to Wine/Windows
    /// rather than user saves and must be preserved when adopting Hitode's data.
    static let programDataSystemDirs: Set<String> = [
        "microsoft",
        "wine",
        "package cache",
        "nvidia",
        "templates"
    ]

    // MARK: - Public API

    /// Resolves the canonical Wine user directory name inside `<bottleURL>/drive_c/users/`.
    ///
    /// Mirrors `WineUserProfile` / `WinePrefixValidation` while preferring real
    /// directories over symlinks so Hitode's symlink points directly to the
    /// backing profile directory.
    public static func detectWineUserName(
        bottleURL: URL,
        unixUserName: String = NSUserName()
    ) -> String {
        let fallbackUser = (!unixUserName.isEmpty && unixUserName.lowercased() != "public")
            ? unixUserName
            : "crossover"
        let usersDir = bottleURL.standardizedFileURL.appendingPathComponent("drive_c/users", isDirectory: true)
        guard classify(usersDir) == .directory else {
            return fallbackUser
        }

        let fileManager = FileManager.default
        let children = (try? fileManager.contentsOfDirectory(
            at: usersDir,
            includingPropertiesForKeys: nil,
            options: [.skipsHiddenFiles]
        )) ?? []

        // Collect real non-Public directories (excluding symlinks).
        let realDirs = children
            .filter { entry in
                entry.lastPathComponent.lowercased() != "public" && classify(entry) == .directory
            }
            .sorted {
                $0.lastPathComponent.localizedCaseInsensitiveCompare($1.lastPathComponent) == .orderedAscending
            }

        let hasUnix = realDirs.first { $0.lastPathComponent == fallbackUser }
        let hasCrossOver = realDirs.first { $0.lastPathComponent == "crossover" }

        switch (hasUnix, hasCrossOver) {
        case let (unix?, crossOver?) where unix.lastPathComponent != crossOver.lastPathComponent:
            let unixPopulated = scanDirectory(unix, kind: .userProfile, samplePrefix: "").fileCount > 0
            let crossOverPopulated = scanDirectory(crossOver, kind: .userProfile, samplePrefix: "").fileCount > 0
            if crossOverPopulated, !unixPopulated {
                return crossOver.lastPathComponent
            }
            return unix.lastPathComponent
        case let (unix?, _):
            return unix.lastPathComponent
        case let (nil, crossOver?):
            return crossOver.lastPathComponent
        case (nil, nil):
            return realDirs.first?.lastPathComponent ?? fallbackUser
        }
    }

    /// Inspects whether enabling sharing on `bottleURL` would hit a two-sided conflict.
    public static func inspect(
        bottleURL: URL,
        unixUserName: String = NSUserName()
    ) throws -> ConflictSummary? {
        let normalizedBottle = try validatedBottleURL(bottleURL)
        let slots = makeSlots(bottleURL: normalizedBottle, unixUserName: unixUserName)
        let unlinked = slots.filter { !isSlotLinked($0) }
        guard !unlinked.isEmpty else { return nil }
        let inspection = inspectUnlinkedSlots(unlinked, bottleURL: normalizedBottle)
        return inspection.requiresResolution ? inspection.summary : nil
    }

    /// Enables Hitode user-data sharing for `bottleURL`.
    ///
    /// - When all slots are already linked, returns `.alreadyLinked`.
    /// - When both sides have user data (or Wine's host-linked `Documents`
    ///   collides with files in Hitode's `Documents`) and `resolution == nil`,
    ///   returns `.conflict(...)` without modifying anything on disk.
    /// - Otherwise backs up any displaced user data to
    ///   `<bottleURL>/AdvRun Data/.share-backups/<timestamp>-<strategy>/` and
    ///   replaces Hitode's slots with relative symlinks to the bottle's Wine prefix.
    public static func enable(
        bottleURL: URL,
        resolution: Resolution? = nil,
        unixUserName: String = NSUserName()
    ) throws -> EnableOutcome {
        let normalizedBottle = try validatedBottleURL(bottleURL)
        let slots = makeSlots(bottleURL: normalizedBottle, unixUserName: unixUserName)
        let unlinked = slots.filter { !isSlotLinked($0) }
        if unlinked.isEmpty {
            return .alreadyLinked
        }

        let inspection = inspectUnlinkedSlots(unlinked, bottleURL: normalizedBottle)
        if inspection.requiresResolution, resolution == nil {
            return .conflict(inspection.summary)
        }

        let effectiveResolution: Resolution
        let shouldBackup: Bool
        if let explicit = resolution {
            effectiveResolution = explicit
            switch explicit {
            case .keepWine:
                shouldBackup = inspection.hasHitodeData
            case .keepHitode:
                shouldBackup = inspection.hasWineData || inspection.wineDocumentsHostLinked
            }
        } else if inspection.hasHitodeData, !inspection.hasWineData {
            effectiveResolution = .keepHitode
            shouldBackup = false
        } else {
            effectiveResolution = .keepWine
            shouldBackup = false
        }

        let backupDir: URL?
        if shouldBackup {
            backupDir = try makeBackupDirectory(bottleURL: normalizedBottle, resolution: effectiveResolution)
        } else {
            backupDir = nil
        }

        for slot in unlinked {
            switch effectiveResolution {
            case .keepWine:
                try applyKeepWine(slot: slot, backupDir: backupDir)
            case .keepHitode:
                try applyKeepHitode(slot: slot, bottleURL: normalizedBottle, backupDir: backupDir)
            }
        }

        return .enabled(backupPath: backupDir)
    }

    /// Disables Hitode user-data sharing for `bottleURL`.
    ///
    /// Every linked Hitode slot is replaced by an independent real directory
    /// copied from the Wine side via copy-on-write regular file copies. Symlinks
    /// pointing outside `bottleURL` (e.g., `Documents -> ~/Documents`) are NEVER
    /// followed or copied — an empty real directory is created in their place.
    public static func disable(
        bottleURL: URL,
        unixUserName: String = NSUserName()
    ) throws {
        let normalizedBottle = try validatedBottleURL(bottleURL)
        let slots = makeSlots(bottleURL: normalizedBottle, unixUserName: unixUserName)
        let fileManager = FileManager.default

        for slot in slots {
            guard classify(slot.hitodeURL) == .symlink else { continue }
            guard symlinkPointsInsideBottle(slot.hitodeURL, bottleURL: normalizedBottle) else { continue }

            if classify(slot.wineURL) == .directory {
                let parent = slot.hitodeURL.deletingLastPathComponent()
                let staging = parent.appendingPathComponent(
                    ".unshare-\(slot.kind.rawValue)-\(UUID().uuidString)",
                    isDirectory: true
                )
                defer { try? fileManager.removeItem(at: staging) }
                try fileManager.createDirectory(at: staging, withIntermediateDirectories: true)
                try safeCopyTree(from: slot.wineURL, to: staging, bottleURL: normalizedBottle)
                try fileManager.removeItem(at: slot.hitodeURL)
                try fileManager.moveItem(at: staging, to: slot.hitodeURL)
            } else {
                try fileManager.removeItem(at: slot.hitodeURL)
            }
        }
    }

    /// Idempotent pre-launch self-healing hook invoked before starting Hitode
    /// when `wineConfig.shareHitodeUserData == true`.
    ///
    /// Recreates missing or empty-skeleton links (e.g., if `AdvRun Data/wine`
    /// was deleted or recreated), while refusing to overwrite any Hitode slot
    /// that unexpectedly contains user files.
    @discardableResult
    public static func ensureLinkedBeforeLaunch(
        bottleURL: URL,
        unixUserName: String = NSUserName()
    ) -> Bool {
        guard let normalizedBottle = try? validatedBottleURL(bottleURL) else {
            return false
        }
        let slots = makeSlots(bottleURL: normalizedBottle, unixUserName: unixUserName)
        let fileManager = FileManager.default
        var allLinked = true

        for slot in slots {
            if isSlotLinked(slot) {
                continue
            }
            let hitodeKind = classify(slot.hitodeURL)
            switch hitodeKind {
            case .absent:
                do {
                    try ensureWineSlotDirectory(slot)
                    try fileManager.createDirectory(
                        at: slot.hitodeURL.deletingLastPathComponent(),
                        withIntermediateDirectories: true
                    )
                    try fileManager.createSymbolicLink(
                        atPath: slot.hitodeURL.path,
                        withDestinationPath: slot.relativeLinkTarget
                    )
                } catch {
                    allLinked = false
                }
            case .symlink:
                // Dangling or stale internal symlink — refresh it.
                if symlinkPointsInsideBottle(slot.hitodeURL, bottleURL: normalizedBottle) {
                    do {
                        try ensureWineSlotDirectory(slot)
                        try fileManager.removeItem(at: slot.hitodeURL)
                        try fileManager.createSymbolicLink(
                            atPath: slot.hitodeURL.path,
                            withDestinationPath: slot.relativeLinkTarget
                        )
                    } catch {
                        allLinked = false
                    }
                } else {
                    allLinked = false
                }
            case .directory:
                // Only replace an empty skeleton; never destroy unexpected user data.
                let stats = scanDirectory(slot.hitodeURL, kind: slot.kind, samplePrefix: slot.samplePrefix)
                if stats.fileCount == 0 {
                    do {
                        try ensureWineSlotDirectory(slot)
                        try fileManager.removeItem(at: slot.hitodeURL)
                        try fileManager.createSymbolicLink(
                            atPath: slot.hitodeURL.path,
                            withDestinationPath: slot.relativeLinkTarget
                        )
                    } catch {
                        allLinked = false
                    }
                } else {
                    allLinked = false
                }
            case .regularFile, .other:
                allLinked = false
            }
        }
        return allLinked
    }

    // MARK: - Slot Construction & Validation

    private static func validatedBottleURL(_ bottleURL: URL) throws -> URL {
        let normalized = bottleURL.standardizedFileURL
        guard classify(normalized) == .directory else {
            throw SharingError.invalidBottle("Bottle directory does not exist: \(normalized.path)")
        }
        return normalized
    }

    private static func makeSlots(bottleURL: URL, unixUserName: String) -> [Slot] {
        let wineUser = detectWineUserName(bottleURL: bottleURL, unixUserName: unixUserName)
        let wineDriveC = bottleURL.appendingPathComponent("drive_c", isDirectory: true)
        let hitodeDriveC = bottleURL
            .appendingPathComponent("AdvRun Data", isDirectory: true)
            .appendingPathComponent("wine", isDirectory: true)
            .appendingPathComponent("drive_c", isDirectory: true)

        return [
            Slot(
                kind: .userProfile,
                wineURL: wineDriveC.appendingPathComponent("users/\(wineUser)", isDirectory: true),
                hitodeURL: hitodeDriveC.appendingPathComponent("users/Player", isDirectory: true),
                relativeLinkTarget: "../../../../drive_c/users/\(wineUser)",
                samplePrefix: "",
                backupName: "users/\(wineUser)"
            ),
            Slot(
                kind: .publicProfile,
                wineURL: wineDriveC.appendingPathComponent("users/Public", isDirectory: true),
                hitodeURL: hitodeDriveC.appendingPathComponent("users/Public", isDirectory: true),
                relativeLinkTarget: "../../../../drive_c/users/Public",
                samplePrefix: "Public/",
                backupName: "users/Public"
            ),
            Slot(
                kind: .programData,
                wineURL: wineDriveC.appendingPathComponent("ProgramData", isDirectory: true),
                hitodeURL: hitodeDriveC.appendingPathComponent("ProgramData", isDirectory: true),
                relativeLinkTarget: "../../../drive_c/ProgramData",
                samplePrefix: "ProgramData/",
                backupName: "ProgramData"
            )
        ]
    }

    private static func isSlotLinked(_ slot: Slot) -> Bool {
        guard classify(slot.hitodeURL) == .symlink,
              classify(slot.wineURL) == .directory,
              let dest = try? FileManager.default.destinationOfSymbolicLink(atPath: slot.hitodeURL.path)
        else { return false }
        if dest == slot.relativeLinkTarget {
            return true
        }
        let resolvedDest = resolveSymlinkDestination(dest, relativeTo: slot.hitodeURL.deletingLastPathComponent())
        return canonicalPath(resolvedDest) == canonicalPath(slot.wineURL)
    }

    // MARK: - Inspection

    private struct InspectionResult {
        let summary: ConflictSummary
        var hasWineData: Bool { summary.wineFileCount > 0 }
        var hasHitodeData: Bool { summary.hitodeFileCount > 0 }
        var wineDocumentsHostLinked: Bool { summary.wineDocumentsHostLinked }
        var requiresResolution: Bool {
            (hasWineData && hasHitodeData) || wineDocumentsHostLinked
        }
    }

    private static func inspectUnlinkedSlots(_ slots: [Slot], bottleURL: URL) -> InspectionResult {
        var wineStats = ScanStats()
        var hitodeStats = ScanStats()
        var hostLinkedCollision = false

        for slot in slots {
            if classify(slot.wineURL) == .directory {
                mergeStats(
                    into: &wineStats,
                    from: scanDirectory(slot.wineURL, kind: slot.kind, samplePrefix: slot.samplePrefix)
                )
            }
            if classify(slot.hitodeURL) == .directory {
                mergeStats(
                    into: &hitodeStats,
                    from: scanDirectory(slot.hitodeURL, kind: slot.kind, samplePrefix: slot.samplePrefix)
                )
            }
            if slot.kind == .userProfile,
               classify(slot.wineURL) == .directory,
               classify(slot.hitodeURL) == .directory,
               hasHostLinkedFolderCollision(
                   wineProfile: slot.wineURL,
                   hitodeProfile: slot.hitodeURL,
                   bottleURL: bottleURL
               ) {
                hostLinkedCollision = true
            }
        }

        let summary = ConflictSummary(
            wineFileCount: wineStats.fileCount,
            hitodeFileCount: hitodeStats.fileCount,
            wineLatestModified: wineStats.latestModified.map { Int64($0.timeIntervalSince1970) },
            hitodeLatestModified: hitodeStats.latestModified.map { Int64($0.timeIntervalSince1970) },
            wineSamples: wineStats.samples,
            hitodeSamples: hitodeStats.samples,
            wineDocumentsHostLinked: hostLinkedCollision
        )
        return InspectionResult(summary: summary)
    }

    private static func hasHostLinkedFolderCollision(
        wineProfile: URL,
        hitodeProfile: URL,
        bottleURL: URL
    ) -> Bool {
        let fileManager = FileManager.default
        let wineChildren = (try? fileManager.contentsOfDirectory(
            at: wineProfile,
            includingPropertiesForKeys: nil,
            options: []
        )) ?? []

        for child in wineChildren {
            guard classify(child) == .symlink,
                  symlinkPointsOutsideBottle(child, bottleURL: bottleURL)
            else { continue }
            let hitodeCounterpart = hitodeProfile.appendingPathComponent(child.lastPathComponent, isDirectory: true)
            guard classify(hitodeCounterpart) == .directory else { continue }
            let counterpartStats = scanDirectory(
                hitodeCounterpart,
                kind: .userProfile,
                samplePrefix: "\(child.lastPathComponent)/",
                topLevelSubpath: child.lastPathComponent
            )
            if counterpartStats.fileCount > 0 {
                return true
            }
        }
        return false
    }

    private static func mergeStats(into target: inout ScanStats, from addition: ScanStats) {
        target.fileCount += addition.fileCount
        if let candidate = addition.latestModified {
            if let existing = target.latestModified {
                if candidate > existing {
                    target.latestModified = candidate
                }
            } else {
                target.latestModified = candidate
            }
        }
        for sample in addition.samples where target.samples.count < maxSampleCount {
            target.samples.append(sample)
        }
    }

    /// Scans `root` for user files using explicit iterative DFS with `lstat`
    /// (`FileManager.attributesOfItem`) so symlinks are NEVER followed.
    private static func scanDirectory(
        _ root: URL,
        kind: SlotKind,
        samplePrefix: String,
        topLevelSubpath: String? = nil
    ) -> ScanStats {
        let fileManager = FileManager.default
        var stats = ScanStats()
        var visited = 0
        var stack: [(url: URL, relPath: String)] = [(root, topLevelSubpath ?? "")]

        while let current = stack.popLast() {
            guard visited < maxVisitedEntries else { break }
            let entries = (try? fileManager.contentsOfDirectory(
                at: current.url,
                includingPropertiesForKeys: nil,
                options: []
            )) ?? []
            let sorted = entries.sorted {
                $0.lastPathComponent.localizedStandardCompare($1.lastPathComponent) == .orderedAscending
            }

            // Push in reverse so popLast() visits in sorted order for deterministic samples.
            var childDirs: [(url: URL, relPath: String)] = []
            for entry in sorted {
                guard visited < maxVisitedEntries else { break }
                visited += 1

                let name = entry.lastPathComponent
                let loweredName = name.lowercased()
                let relPath = current.relPath.isEmpty ? name : "\(current.relPath)/\(name)"

                guard let attrs = try? fileManager.attributesOfItem(atPath: entry.path),
                      let type = attrs[.type] as? FileAttributeType
                else { continue }

                // CRITICAL: Never descend into symlinks (protects host ~/Documents, etc.).
                if type == .typeSymbolicLink {
                    continue
                }

                if type == .typeDirectory {
                    if isNoiseDirectory(relPath: relPath, loweredName: loweredName, kind: kind) {
                        continue
                    }
                    childDirs.append((entry, relPath))
                } else if type == .typeRegular {
                    if isNoiseFile(loweredName: loweredName) {
                        continue
                    }
                    stats.fileCount += 1
                    if let modDate = attrs[.modificationDate] as? Date {
                        if let existing = stats.latestModified {
                            if modDate > existing {
                                stats.latestModified = modDate
                            }
                        } else {
                            stats.latestModified = modDate
                        }
                    }
                    if stats.samples.count < maxSampleCount {
                        let sample = topLevelSubpath == nil ? "\(samplePrefix)\(relPath)" : relPath
                        stats.samples.append(sample)
                    }
                }
            }

            for dir in childDirs.reversed() {
                stack.append(dir)
            }
        }

        return stats
    }

    private static func isNoiseDirectory(relPath: String, loweredName: String, kind: SlotKind) -> Bool {
        let loweredRel = relPath.lowercased()
        switch kind {
        case .userProfile, .publicProfile:
            if !loweredRel.contains("/"), profileTopLevelNoiseDirs.contains(loweredName) {
                return true
            }
            if profileNestedNoiseDirs.contains(loweredRel) {
                return true
            }
            return false
        case .programData:
            if !loweredRel.contains("/"), programDataSystemDirs.contains(loweredName) {
                return true
            }
            return false
        }
    }

    private static func isNoiseFile(loweredName: String) -> Bool {
        if noiseFileNames.contains(loweredName) || loweredName.hasPrefix("._") {
            return true
        }
        let ext = (loweredName as NSString).pathExtension
        if !ext.isEmpty, noiseExtensions.contains(ext) {
            return true
        }
        return false
    }

    // MARK: - Enable Transitions

    private static func makeBackupDirectory(bottleURL: URL, resolution: Resolution) throws -> URL {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        let stamp = formatter.string(from: Date())
        let root = bottleURL
            .appendingPathComponent("AdvRun Data", isDirectory: true)
            .appendingPathComponent(".share-backups", isDirectory: true)
        let suffix = resolution.rawValue
        var candidate = root.appendingPathComponent("\(stamp)-\(suffix)", isDirectory: true)
        var counter = 1
        while classify(candidate) != .absent {
            candidate = root.appendingPathComponent("\(stamp)-\(suffix)-\(counter)", isDirectory: true)
            counter += 1
        }
        try FileManager.default.createDirectory(at: candidate, withIntermediateDirectories: true)
        return candidate
    }

    private static func ensureWineSlotDirectory(_ slot: Slot) throws {
        let fileManager = FileManager.default
        let existed = classify(slot.wineURL) == .directory
        try fileManager.createDirectory(at: slot.wineURL, withIntermediateDirectories: true)
        if slot.kind == .userProfile, !existed {
            // Ensure standard AppData roots exist for games writing directly to %APPDATA%
            // without pre-creating Documents (so Wine can still initialize host symlinks).
            for sub in ["AppData/Roaming", "AppData/Local", "AppData/LocalLow"] {
                try fileManager.createDirectory(
                    at: slot.wineURL.appendingPathComponent(sub, isDirectory: true),
                    withIntermediateDirectories: true
                )
            }
        }
    }

    private static func applyKeepWine(slot: Slot, backupDir: URL?) throws {
        let fileManager = FileManager.default
        try ensureWineSlotDirectory(slot)
        try fileManager.createDirectory(
            at: slot.hitodeURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        switch classify(slot.hitodeURL) {
        case .absent:
            break
        case .symlink:
            try fileManager.removeItem(at: slot.hitodeURL)
        case .directory, .regularFile, .other:
            if let backupDir {
                let target = backupDir
                    .appendingPathComponent("hitode", isDirectory: true)
                    .appendingPathComponent(slot.backupName)
                try fileManager.createDirectory(
                    at: target.deletingLastPathComponent(),
                    withIntermediateDirectories: true
                )
                try fileManager.moveItem(at: slot.hitodeURL, to: target)
            } else {
                try fileManager.removeItem(at: slot.hitodeURL)
            }
        }

        try fileManager.createSymbolicLink(
            atPath: slot.hitodeURL.path,
            withDestinationPath: slot.relativeLinkTarget
        )
    }

    private static func applyKeepHitode(slot: Slot, bottleURL: URL, backupDir: URL?) throws {
        let fileManager = FileManager.default
        try fileManager.createDirectory(
            at: slot.hitodeURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        guard classify(slot.hitodeURL) == .directory else {
            // Nothing on the Hitode side to migrate — fall back to linking Wine's slot.
            try applyKeepWine(slot: slot, backupDir: nil)
            return
        }

        if slot.kind == .programData {
            try applyKeepHitodeProgramData(slot: slot, bottleURL: bottleURL, backupDir: backupDir)
            return
        }

        try fileManager.createDirectory(
            at: slot.wineURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        // Record Wine's top-level symlinks (e.g. Documents -> ~/Documents, My Documents -> Documents)
        // before displacing Wine's directory so we can restore any that Hitode didn't populate.
        let wineTopLevelSymlinks = topLevelSymlinks(in: slot.wineURL)

        var temporaryDisplacedWine: URL?
        let wineExisted = classify(slot.wineURL) != .absent
        if wineExisted {
            if let backupDir {
                let target = backupDir
                    .appendingPathComponent("wine", isDirectory: true)
                    .appendingPathComponent(slot.backupName)
                try fileManager.createDirectory(
                    at: target.deletingLastPathComponent(),
                    withIntermediateDirectories: true
                )
                // moveItem moves symlink entries directly without touching host targets.
                try fileManager.moveItem(at: slot.wineURL, to: target)
            } else {
                let parked = slot.wineURL.deletingLastPathComponent()
                    .appendingPathComponent(".displaced-\(slot.kind.rawValue)-\(UUID().uuidString)")
                try fileManager.moveItem(at: slot.wineURL, to: parked)
                temporaryDisplacedWine = parked
            }
        }

        do {
            try fileManager.moveItem(at: slot.hitodeURL, to: slot.wineURL)
        } catch {
            if let parked = temporaryDisplacedWine, classify(slot.wineURL) == .absent {
                try? fileManager.moveItem(at: parked, to: slot.wineURL)
            }
            throw error
        }

        if let parked = temporaryDisplacedWine {
            try? fileManager.removeItem(at: parked)
        }

        // Restore recorded Wine symlinks where Hitode's counterpart has no user files.
        for (name, destination) in wineTopLevelSymlinks {
            let candidate = slot.wineURL.appendingPathComponent(name)
            switch classify(candidate) {
            case .absent:
                try? fileManager.createSymbolicLink(atPath: candidate.path, withDestinationPath: destination)
            case .directory:
                let subStats = scanDirectory(
                    candidate,
                    kind: slot.kind,
                    samplePrefix: "\(name)/",
                    topLevelSubpath: name
                )
                if subStats.fileCount == 0 {
                    try? fileManager.removeItem(at: candidate)
                    try? fileManager.createSymbolicLink(atPath: candidate.path, withDestinationPath: destination)
                }
            case .symlink, .regularFile, .other:
                break
            }
        }

        try fileManager.createSymbolicLink(
            atPath: slot.hitodeURL.path,
            withDestinationPath: slot.relativeLinkTarget
        )
    }

    /// Replaces non-system entries in Wine's `ProgramData` with Hitode's non-system
    /// entries while preserving Wine's own `Microsoft`, `Wine`, `Package Cache`,
    /// `NVIDIA`, and `Templates` directories.
    private static func applyKeepHitodeProgramData(
        slot: Slot,
        bottleURL: URL,
        backupDir: URL?
    ) throws {
        let fileManager = FileManager.default
        try fileManager.createDirectory(at: slot.wineURL, withIntermediateDirectories: true)

        if let backupDir {
            let target = backupDir
                .appendingPathComponent("wine", isDirectory: true)
                .appendingPathComponent(slot.backupName, isDirectory: true)
            try fileManager.createDirectory(at: target, withIntermediateDirectories: true)
            try safeCopyTree(from: slot.wineURL, to: target, bottleURL: bottleURL)
        }

        // Remove non-system entries in Wine's ProgramData.
        let wineEntries = (try? fileManager.contentsOfDirectory(
            at: slot.wineURL,
            includingPropertiesForKeys: nil,
            options: []
        )) ?? []
        for entry in wineEntries {
            if programDataSystemDirs.contains(entry.lastPathComponent.lowercased()) {
                continue
            }
            try fileManager.removeItem(at: entry)
        }

        // Move Hitode's non-system entries (and any missing system dirs) into Wine's ProgramData.
        let hitodeEntries = (try? fileManager.contentsOfDirectory(
            at: slot.hitodeURL,
            includingPropertiesForKeys: nil,
            options: []
        )) ?? []
        for entry in hitodeEntries {
            let lowered = entry.lastPathComponent.lowercased()
            let destination = slot.wineURL.appendingPathComponent(entry.lastPathComponent)
            if programDataSystemDirs.contains(lowered) {
                if classify(destination) == .absent {
                    try fileManager.moveItem(at: entry, to: destination)
                }
                continue
            }
            if classify(destination) != .absent {
                try fileManager.removeItem(at: destination)
            }
            try fileManager.moveItem(at: entry, to: destination)
        }

        // Remove remaining system skeleton from Hitode's ProgramData and replace with symlink.
        try fileManager.removeItem(at: slot.hitodeURL)
        try fileManager.createSymbolicLink(
            atPath: slot.hitodeURL.path,
            withDestinationPath: slot.relativeLinkTarget
        )
    }

    // MARK: - Filesystem Helpers

    private static func topLevelSymlinks(in directory: URL) -> [(name: String, destination: String)] {
        guard classify(directory) == .directory else { return [] }
        let fileManager = FileManager.default
        let children = (try? fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: nil,
            options: []
        )) ?? []
        var result: [(name: String, destination: String)] = []
        for child in children where classify(child) == .symlink {
            if let dest = try? fileManager.destinationOfSymbolicLink(atPath: child.path) {
                result.append((child.lastPathComponent, dest))
            }
        }
        return result
    }

    /// Recursively copies `source` into `destination` without ever following
    /// symlinks that point outside `bottleURL`.
    private static func safeCopyTree(from source: URL, to destination: URL, bottleURL: URL) throws {
        let fileManager = FileManager.default
        try fileManager.createDirectory(at: destination, withIntermediateDirectories: true)

        let entries = try fileManager.contentsOfDirectory(
            at: source,
            includingPropertiesForKeys: nil,
            options: []
        )

        for entry in entries {
            let target = destination.appendingPathComponent(entry.lastPathComponent)
            switch classify(entry) {
            case .directory:
                try safeCopyTree(from: entry, to: target, bottleURL: bottleURL)
            case .regularFile:
                try fileManager.copyItem(at: entry, to: target)
            case .symlink:
                if let dest = try? fileManager.destinationOfSymbolicLink(atPath: entry.path),
                   !dest.hasPrefix("/"),
                   !symlinkDestinationEscapesBottle(entry, bottleURL: bottleURL) {
                    try fileManager.createSymbolicLink(atPath: target.path, withDestinationPath: dest)
                } else {
                    var isDir: ObjCBool = false
                    if fileManager.fileExists(atPath: entry.path, isDirectory: &isDir), isDir.boolValue {
                        try fileManager.createDirectory(at: target, withIntermediateDirectories: true)
                    }
                }
            case .absent, .other:
                break
            }
        }
    }

    private static func classify(_ url: URL) -> EntryKind {
        guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
              let type = attrs[.type] as? FileAttributeType
        else { return .absent }
        switch type {
        case .typeSymbolicLink: return .symlink
        case .typeDirectory: return .directory
        case .typeRegular: return .regularFile
        default: return .other
        }
    }

    private static func resolveSymlinkDestination(_ destination: String, relativeTo parent: URL) -> URL {
        if destination.hasPrefix("/") {
            return URL(fileURLWithPath: destination).standardizedFileURL
        }
        return URL(fileURLWithPath: destination, relativeTo: parent).standardizedFileURL
    }

    private static func canonicalPath(_ url: URL) -> String {
        url.standardizedFileURL.resolvingSymlinksInPath().path
    }

    private static func isPath(_ candidate: String, insideRoot root: String) -> Bool {
        let prefix = root.hasSuffix("/") ? root : root + "/"
        return candidate == root || candidate.hasPrefix(prefix)
    }

    /// Checks whether a symlink's *immediate* destination lexically escapes `bottleURL`,
    /// without chasing intermediate symlinks inside the bottle.
    private static func symlinkDestinationEscapesBottle(_ linkURL: URL, bottleURL: URL) -> Bool {
        guard let dest = try? FileManager.default.destinationOfSymbolicLink(atPath: linkURL.path) else {
            return false
        }
        let parentCanonical = linkURL.deletingLastPathComponent().standardizedFileURL.resolvingSymlinksInPath()
        let lexicalTarget = resolveSymlinkDestination(dest, relativeTo: parentCanonical).path
        let bottleCanonical = canonicalPath(bottleURL)
        let bottleStandardized = bottleURL.standardizedFileURL.path
        return !isPath(lexicalTarget, insideRoot: bottleCanonical)
            && !isPath(lexicalTarget, insideRoot: bottleStandardized)
    }

    private static func symlinkPointsOutsideBottle(_ linkURL: URL, bottleURL: URL) -> Bool {
        guard let dest = try? FileManager.default.destinationOfSymbolicLink(atPath: linkURL.path) else {
            return false
        }
        let target = resolveSymlinkDestination(dest, relativeTo: linkURL.deletingLastPathComponent())
        let targetPath = canonicalPath(target)
        let bottlePath = canonicalPath(bottleURL)
        return !isPath(targetPath, insideRoot: bottlePath)
    }

    private static func symlinkPointsInsideBottle(_ linkURL: URL, bottleURL: URL) -> Bool {
        guard classify(linkURL) == .symlink else { return false }
        return !symlinkPointsOutsideBottle(linkURL, bottleURL: bottleURL)
    }
}
