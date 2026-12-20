//
//  Workspace.swift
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
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyMetadata
#if os(macOS)
import Darwin
#elseif os(Linux)
import Glibc
#endif

public struct HostFileLock: ActivityFileLocking {
    public init() {}
    public func withExclusiveLock<T>(at url: URL, operation: () throws -> T) throws -> T {
        #if os(macOS) || os(Linux)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let descriptor = open(url.path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, mode_t(0o600))
        guard descriptor >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        defer { close(descriptor) }
        while flock(descriptor, LOCK_EX) != 0 {
            if errno != EINTR {
                throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
            }
        }
        defer { _ = flock(descriptor, LOCK_UN) }
        return try operation()
        #else
        throw BridgeFailure("unsupported_platform", "Host file locking requires a platform adapter")
        #endif
    }
}

public enum LinuxProcStatParser {
    /// Kernel comm is a byte-truncated name; only fields after its closing delimiter are ASCII.
    public static func startTime(from statContents: Data) -> UInt64? {
        guard let close = statContents.lastIndex(of: 41),
              let fields = String(bytes: statContents[statContents.index(after: close)...], encoding: .ascii)
        else { return nil }
        return startTime(from: ")" + fields)
    }

    /// Parses field 22 (`starttime`) from `/proc/<pid>/stat` after the closing `)` of `comm`.
    public static func startTime(from statContents: String) -> UInt64? {
        guard let closeParen = statContents.lastIndex(of: ")") else { return nil }
        let remainder = statContents[statContents.index(after: closeParen)...]
        let fields = remainder.split(whereSeparator: \.isWhitespace)
        guard fields.count > 19 else { return nil }
        return UInt64(fields[19])
    }
}

public struct HostProcessIdentityProvider: ProcessIdentityProviding {
    public init() {}

    public var currentProcess: HostProcessIdentity {
        let pid = getpid()
        return HostProcessIdentity(pid: pid, birth: Self.processBirth(for: pid))
    }

    public func isAlive(_ process: HostProcessIdentity) -> Bool {
        let pid = process.pid
        guard pid > 0 else { return false }
        if kill(pid, 0) != 0 {
            return errno == EPERM
        }
        guard process.birth > 0 else { return true }
        let actual = Self.processBirth(for: pid)
        return actual > 0 && actual == process.birth
    }

    public static func processBirth(for pid: Int32) -> UInt64 {
        guard pid > 0 else { return 0 }
        #if os(macOS)
        var info = proc_bsdinfo()
        let size = proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, Int32(MemoryLayout<proc_bsdinfo>.size))
        guard size == MemoryLayout<proc_bsdinfo>.size else { return 0 }
        return UInt64(info.pbi_start_tvsec) * 1_000_000 + UInt64(info.pbi_start_tvusec)
        #elseif os(Linux)
        guard let stat = try? Data(contentsOf: URL(fileURLWithPath: "/proc/\(pid)/stat")) else { return 0 }
        return LinuxProcStatParser.startTime(from: stat) ?? 0
        #else
        return 0
        #endif
    }
}

public enum HostPaths {
    /// Linux directory under the XDG config, data and state roots.
    /// Published builds through 0.9.0 used ``legacyLinuxDirectoryName``.
    public static let linuxDirectoryName = "maltoria"
    public static let legacyLinuxDirectoryName = "whisky"

    public static func configDirectory(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        directoryName: String = linuxDirectoryName
    ) -> URL {
        xdgBase(environment, key: "XDG_CONFIG_HOME", home: home, fallback: ".config")
            .appendingPathComponent(directoryName, isDirectory: true)
    }

    public static func dataDirectory(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        directoryName: String = linuxDirectoryName
    ) -> URL {
        xdgBase(environment, key: "XDG_DATA_HOME", home: home, fallback: ".local/share")
            .appendingPathComponent(directoryName, isDirectory: true)
    }

    public static func stateDirectory(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        directoryName: String = linuxDirectoryName
    ) -> URL {
        xdgBase(environment, key: "XDG_STATE_HOME", home: home, fallback: ".local/state")
            .appendingPathComponent(directoryName, isDirectory: true)
    }

    public static func preferences(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> URL {
        configDirectory(home: home, environment: environment).appendingPathComponent("preferences.plist")
    }

    public static func registry(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> URL {
        if let override = environment["WHISKY_REGISTRY"], !override.isEmpty {
            return URL(fileURLWithPath: override)
        }
        #if os(macOS)
        return home.appendingPathComponent("Library/Containers/com.daydalek.Maltoria/BottleVM.plist")
        #else
        return configDirectory(home: home, environment: environment).appendingPathComponent("BottleVM.plist")
        #endif
    }

    /// Wine program logs written by the Linux runtime driver.
    public static func logs(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> URL {
        stateDirectory(home: home, environment: environment).appendingPathComponent("logs", isDirectory: true)
    }

    public static func wineEnginesRegistry(
        home: URL = FileManager.default.homeDirectoryForCurrentUser,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> URL {
        if let override = environment["WHISKY_WINE_ENGINES_REGISTRY"], !override.isEmpty {
            return URL(fileURLWithPath: override)
        }
        return configDirectory(home: home, environment: environment).appendingPathComponent("Wine Engines.json")
    }

    private static func xdgBase(
        _ environment: [String: String], key: String, home: URL, fallback: String
    ) -> URL {
        environment[key].flatMap { $0.hasPrefix("/") ? URL(fileURLWithPath: $0) : nil }
            ?? home.appendingPathComponent(fallback)
    }
}

public struct ContainerRecord: Codable, Sendable {
    public let path: String
    public let name: String
    public let available: Bool
}

/// Only the bottle name is read from a container's metadata during catalogue reads.
private struct ContainerMetadata: Decodable {
    struct Info: Decodable { let name: String }
    let info: Info
}

public struct EntryRecord: Codable, Sendable {
    public let id: String
    /// `LibraryEntry.metadataIdentity`: the stable, bottle-relative key used by
    /// hidden and launcher auto-start preferences. It survives rescans and
    /// container moves that an `id` carrying the full bottle path would not.
    public let identity: String
    public let name: String
    public let container: String
    public let source: String
    public let executable: String?
    public let folder: String?
    public let gameDirectory: String?
    public let steamAppID: Int?
    /// A folder entry that has no executable chosen yet. Launching one asks the
    /// frontend for a file before anything can run.
    public let needsExecutable: Bool
    public let icon: String?
    public let hidden: Bool
    /// A storefront client (Steam etc.) rather than a game; frontends sort
    /// these below the games they launch (`LibraryEntry.isLauncher`).
    public let isLauncher: Bool
    public let tags: [String]
    public let multiExecutable: Bool
    public let launchExecutables: [String]
    public let lastExecutable: String?
    public let metadata: GameMetadata?
    /// Bound Bangumi subject ID from metadata record bindings (even when another source is active).
    public let bangumiSubjectID: String?
    /// Cached portraits, keyed by provider character ID. Remote URLs stay in metadata.
    public let characterImages: [String: String]?
    public let activity: GameActivity
    public let cover: String?
    public let coverAspectRatio: Double?
    public var displayName: String {
        if let title = metadata?.title, !title.isEmpty {
            return title
        }
        return name
    }

    public init(
        _ entry: LibraryEntry,
        visibility: LibraryVisibility,
        libraryTags: LibraryTags? = nil,
        launchOptions: LibraryLaunchOptions? = nil
    ) throws {
        let presentation = try LibraryPresentation.load(for: entry)
        let resolvedTags = try (libraryTags ?? LibraryTags.load(bottleURL: entry.bottleURL)).tags(for: entry)
        let resolvedLaunchOptions = try launchOptions ?? LibraryLaunchOptions.load(bottleURL: entry.bottleURL)
        let entryLaunch = resolvedLaunchOptions.options(for: entry)
        let resolvedExes = resolvedLaunchOptions.resolvedExecutables(for: entry)
        let resolvedLast = resolvedLaunchOptions.resolvedLastExecutable(for: entry)
        id = entry.id
        identity = entry.metadataIdentity
        name = entry.name
        container = entry.bottleURL.path
        source = entry.source.rawValue
        gameDirectory = entry.gameDirectoryURL?.path
        switch entry.launch {
        case let .program(url):
            if entry.source == .folder {
                folder = url.path
                let chosen = Self.chosenExecutable(for: url, bottleURL: entry.bottleURL)
                let fallback = chosen ?? resolvedLast ?? resolvedExes.first
                executable = fallback?.path ?? url.path
                needsExecutable = fallback == nil
            } else {
                folder = nil
                executable = url.path
                needsExecutable = false
            }
            steamAppID = nil
        case let .steam(appID):
            folder = nil
            executable = nil
            steamAppID = appID
            needsExecutable = false
        }
        icon = entry.iconURL?.path
        hidden = !visibility.includes(entry)
        isLauncher = entry.isLauncher
        tags = resolvedTags
        if case .steam = entry.launch {
            multiExecutable = false
            launchExecutables = []
            lastExecutable = nil
        } else {
            multiExecutable = entryLaunch.multiExecutable
            launchExecutables = resolvedExes.map(\.path)
            lastExecutable = resolvedLast?.path
        }
        metadata = presentation.metadata
        bangumiSubjectID = presentation.bangumiSubjectID
        let store = GameMetadataStore(directory: entry.metadataDirectory, networkAccess: {})
        characterImages = Dictionary(
            (metadata?.characters ?? []).compactMap { character in
                guard let url = character.imageURL,
                      let cached = store.cachedCoverURL(for: url)
                else { return nil }
                return (character.id, cached.path)
            },
            uniquingKeysWith: { first, _ in first }
        )
        activity = presentation.activity
        cover = presentation.coverURL?.path
        coverAspectRatio = presentation.coverAspectRatio
    }

    /// The executable a folder entry runs, when the user has picked one.
    private static func chosenExecutable(for folder: URL, bottleURL: URL) -> URL? {
        guard let library = try? FolderGameLibrary.load(bottleURL: bottleURL),
              let executable = library.executable(for: folder, bottleURL: bottleURL),
              FileManager.default.fileExists(atPath: executable.path)
        else { return nil }
        return executable
    }
}

public final class ApplicationWorkspace: Sendable {
    public let registry: URL
    public let explicitContainers: [URL]
    public init(registry: URL = HostPaths.registry(), containers: [URL] = []) {
        self.registry = registry
        explicitContainers = containers
    }

    public static func read(_ url: URL) throws -> Data {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        let data = try handle.read(upToCount: 16 * 1_024 * 1_024 + 1) ?? Data()
        guard data.count <= 16 * 1_024 * 1_024 else { throw CocoaError(.fileReadTooLarge) }
        return data
    }

    public func containers() throws -> [URL] {
        struct Registry: Decodable { let paths: [URL] }
        let roots: [URL] = if !explicitContainers.isEmpty {
            explicitContainers
        } else if FileManager.default.fileExists(atPath: registry.path) {
            try PropertyListDecoder().decode(Registry.self, from: Self.read(registry)).paths
        } else {
            []
        }
        var seen = Set<String>()
        return roots.filter(\.isFileURL).map(\.standardizedFileURL)
            .filter { seen.insert($0.resolvingSymlinksInPath().standardizedFileURL.path).inserted }
    }

    // Foundation may preserve /var even after resolving symlinks. Match the
    // physical names used by Rust's canonicalize and by the registration journal.
    static func physicalDirectory(_ url: URL) -> URL? {
        guard let raw = realpath(url.path, nil) else { return nil }
        defer { free(raw) }
        guard let path = String(validatingCString: raw) else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    public func resolve(_ params: [String: JSONValue]) throws -> URL {
        let supplied = try params.path("container")
        let target = Self.physicalDirectory(supplied) ?? supplied.standardizedFileURL
        guard try containers().contains(where: {
            (Self.physicalDirectory($0) ?? $0.standardizedFileURL).path == target.path
        })
        else {
            throw BridgeFailure("unknown_container", "Container is outside this workspace")
        }
        guard try target.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
            throw BridgeFailure("container_unavailable", "Container directory is unavailable", retryable: true)
        }
        // Older callers persist folder IDs under the system's /var spelling.
        // Only preserve that spelling when explicitly requested. New catalogue
        // rows and custom ancestor aliases always use the physical directory.
        #if os(macOS)
        if params["container"]?.string?.hasPrefix("/var/") == true && target.path == "/private" + supplied.path {
            return supplied
        }
        #endif
        return target
    }

    public func catalogue() throws -> [ContainerRecord] {
        try containers().map { url in
            let available = (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
            let metadata = url.appendingPathComponent("Metadata.plist")
            let name: String = if available, FileManager.default.fileExists(atPath: metadata.path) {
                try PropertyListDecoder().decode(ContainerMetadata.self, from: Self.read(metadata)).info.name
            } else {
                url.lastPathComponent
            }
            return ContainerRecord(path: Self.physicalDirectory(url)?.path ?? url.path, name: name, available: available)
        }
    }

    public func entries(in container: URL) async throws -> [LibraryEntry] {
        let configuration = ConfigurationFile(
            url: container.appendingPathComponent("Metadata.plist"),
            locking: HostFileLock()
        )
        let pins = try await configuration.pinnedPrograms().map { $0.entry(in: container) }
        let steam = SteamLibrarySource.entries(inBottleAt: container)
        let excluded = SteamLibrary.enumerate(bottleURL: container).map(\.installURL)
            + [SteamLibrary.detectInstall(bottleURL: container)].compactMap { $0 }
        let folders = try FolderGameLibrary.load(bottleURL: container)
        let entries = LibraryDiscovery.scan(
            in: container,
            folders: folders,
            additionalEntries: pins + steam,
            excluding: excluded
        ).entries
        // A provider reply may arrive after registration, or while the app is
        // shutting down. Backfill only an existing local image for a live receipt.
        if !folders.cloudArchiveInstalls.isEmpty,
           let bottle = try? ArchiveRegistrationRoot.existingCatalogue(at: container) {
            for entry in entries {
                guard let cloud = folders.cloudArchiveInstalls[entry.id], cloud.removal == nil,
                      case let .program(folder) = entry.launch,
                      entry.id == FolderGameLibrary.entryID(
                        forKey: FolderGameLibrary.key(for: folder, bottleURL: container), bottleURL: container
                      ),
                      !FileManager.default.fileExists(atPath: LibraryStorageLayout.metadata(for: entry)
                        .appendingPathExtension("cover-settings").path),
                      let game = try? ArchiveRegistrationRoot(folder, expected: .array(cloud.gameNode.map(JSONValue.string)))
                else { continue }
                try? bottle.withLock("Folder Games.json.lock") {
                    let current = try bottle.load("Folder Games.json", fallback: FolderGameLibrary())
                    guard current.cloudArchiveInstalls[entry.id] == cloud else { return }
                    try game.checkVisible(at: folder)
                    try bottle.inheritCover(for: entry, from: cloud)
                }
            }
        }
        return entries
    }

    public func entry(_ params: [String: JSONValue]) async throws -> LibraryEntry {
        let container = try resolve(params)
        let id = try params.text("entryID")
        guard let entry = try await entries(in: container).first(where: { $0.id == id }) else {
            throw BridgeFailure("unknown_entry", "Library entry is unavailable", retryable: true)
        }
        return entry
    }

    public func mutateActivity(
        for entry: LibraryEntry,
        _ transform: (inout GameActivity) throws -> Void
    ) throws -> GameActivity {
        let url = LibraryStorageLayout.activity(for: entry)
        return try HostFileLock().withExclusiveLock(at: url.deletingPathExtension().appendingPathExtension("lock")) {
            var activity = FileManager.default.fileExists(atPath: url.path)
                ? try JSONDecoder().decode(GameActivity.self, from: Self.read(url)) : GameActivity()
            try transform(&activity)
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
            try JSONEncoder().encode(activity).write(to: url, options: .atomic)
            return activity
        }
    }

    public func setRating(_ rating: Int?, entry: LibraryEntry) throws -> GameActivity {
        try mutateActivity(for: entry) { activity in
            try activity.setRating(rating)
        }
    }

    public func setPlayStatus(_ status: GamePlayStatus?, entry: LibraryEntry) throws -> GameActivity {
        try mutateActivity(for: entry) { activity in
            activity.setPlayStatus(status)
        }
    }

    public func setHidden(_ hidden: Bool, entry: LibraryEntry) throws -> LibraryVisibility {
        try HostFileLock()
            .withExclusiveLock(at: entry.bottleURL.appendingPathComponent("Library Visibility.json.lock")) {
                var visibility = try LibraryVisibility.load(bottleURL: entry.bottleURL)
                visibility.setHidden(hidden, for: entry)
                try visibility.save(bottleURL: entry.bottleURL)
                return visibility
            }
    }

    @discardableResult
    public func setTags(_ rawTags: [String], entry: LibraryEntry) throws -> [String] {
        try HostFileLock()
            .withExclusiveLock(at: entry.bottleURL.appendingPathComponent("Library Tags.json.lock")) {
                var storage = try LibraryTags.load(bottleURL: entry.bottleURL)
                let updated = storage.setTags(rawTags, for: entry)
                try storage.save(bottleURL: entry.bottleURL)
                return updated
            }
    }

    public func renameTag(from oldName: String, to newName: String, in container: URL) throws -> Bool {
        try HostFileLock()
            .withExclusiveLock(at: container.appendingPathComponent("Library Tags.json.lock")) {
                var storage = try LibraryTags.load(bottleURL: container)
                let changed = storage.renameTag(from: oldName, to: newName)
                if changed {
                    try storage.save(bottleURL: container)
                }
                return changed
            }
    }

    public func deleteTag(_ name: String, in container: URL) throws -> Bool {
        try HostFileLock()
            .withExclusiveLock(at: container.appendingPathComponent("Library Tags.json.lock")) {
                var storage = try LibraryTags.load(bottleURL: container)
                let changed = storage.deleteTag(name)
                if changed {
                    try storage.save(bottleURL: container)
                }
                return changed
            }
    }

    public enum LastExecutablePatch: Sendable {
        case preserveIfValid
        case clear
        case set(URL)
    }

    public struct LaunchOptionsResult: Sendable {
        public let options: EntryLaunchOptions
        public let executables: [String]
        public let lastExecutable: String?
    }

    @discardableResult
    public func setLaunchOptions(
        multiExecutable: Bool,
        executables: [URL],
        lastExecutable: LastExecutablePatch = .preserveIfValid,
        entry: LibraryEntry
    ) throws -> LaunchOptionsResult {
        guard case let .program(entryURL) = entry.launch else {
            throw BridgeFailure("invalid_params", "Launch entry options are not available for Steam games")
        }
        var seenPaths = Set<String>()
        var validURLs: [URL] = []
        var keys: [String] = []
        for exe in executables {
            let standardized = exe.standardizedFileURL
            guard standardized.pathExtension.lowercased() == "exe",
                  (try? standardized.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
            else {
                throw BridgeFailure("invalid_params", "Expected existing .exe files: executables")
            }
            guard seenPaths.insert(standardized.path).inserted else { continue }
            validURLs.append(standardized)
            keys.append(FolderGameLibrary.key(for: standardized, bottleURL: entry.bottleURL))
        }

        let explicitLastKey: String? = switch lastExecutable {
        case .preserveIfValid:
            nil
        case .clear:
            nil
        case let .set(url):
            try {
                let std = url.standardizedFileURL
                guard std.pathExtension.lowercased() == "exe",
                      (try? std.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
                else {
                    throw BridgeFailure("invalid_params", "Expected an existing .exe file: lastExecutable")
                }
                return FolderGameLibrary.key(for: std, bottleURL: entry.bottleURL)
            }()
        }

        let result: LaunchOptionsResult = try HostFileLock()
            .withExclusiveLock(at: entry.bottleURL.appendingPathComponent("Library Launch Options.json.lock")) {
                var storage = try LibraryLaunchOptions.load(bottleURL: entry.bottleURL)
                let current = storage.options(for: entry)
                var nextLastKey: String? = switch lastExecutable {
                case .preserveIfValid: current.lastExecutable
                case .clear: nil
                case .set: explicitLastKey
                }
                if let candidateKey = nextLastKey {
                    let candidateURL = FolderGameLibrary.url(for: candidateKey, bottleURL: entry.bottleURL)
                        .standardizedFileURL
                    let exists = candidateURL.pathExtension.lowercased() == "exe"
                        && (try? candidateURL.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
                    if !exists || (!validURLs.isEmpty && !seenPaths.contains(candidateURL.path)) {
                        nextLastKey = nil
                    }
                }
                let updated = EntryLaunchOptions(
                    multiExecutable: multiExecutable,
                    executables: keys,
                    lastExecutable: nextLastKey
                )
                storage.setOptions(updated, for: entry)
                try storage.save(bottleURL: entry.bottleURL)
                return LaunchOptionsResult(
                    options: updated,
                    executables: storage.resolvedExecutables(for: entry).map(\.path),
                    lastExecutable: storage.resolvedLastExecutable(for: entry)?.path
                )
            }

        if entry.source == .folder, !validURLs.isEmpty {
            try HostFileLock()
                .withExclusiveLock(at: entry.bottleURL.appendingPathComponent("Folder Games.json.lock")) {
                    var library = try FolderGameLibrary.load(bottleURL: entry.bottleURL)
                    let folderKey = FolderGameLibrary.key(for: entryURL, bottleURL: entry.bottleURL)
                    let currentExec = library.executable(for: entryURL, bottleURL: entry.bottleURL)?
                        .standardizedFileURL
                    if currentExec == nil || !seenPaths.contains(currentExec?.path ?? "") {
                        let fallbackURL = result.lastExecutable.map { URL(fileURLWithPath: $0) } ?? validURLs[0]
                        library.executables[folderKey] = FolderGameLibrary.key(
                            for: fallbackURL,
                            bottleURL: entry.bottleURL
                        )
                        try library.save(bottleURL: entry.bottleURL)
                    }
                }
        }
        return result
    }

    public func recordLastExecutable(_ executable: URL, entry: LibraryEntry) throws {
        guard case .program = entry.launch else { return }
        let standardized = executable.standardizedFileURL
        guard standardized.pathExtension.lowercased() == "exe" else { return }
        try HostFileLock()
            .withExclusiveLock(at: entry.bottleURL.appendingPathComponent("Library Launch Options.json.lock")) {
                var storage = try LibraryLaunchOptions.load(bottleURL: entry.bottleURL)
                var options = storage.options(for: entry)
                guard options.multiExecutable else { return }
                let allowed = storage.resolvedExecutables(for: entry, existingOnly: false)
                if !allowed.isEmpty,
                   !allowed.contains(where: { $0.standardizedFileURL.path == standardized.path }) {
                    return
                }
                options.lastExecutable = FolderGameLibrary.key(for: standardized, bottleURL: entry.bottleURL)
                storage.setOptions(options, for: entry)
                try storage.save(bottleURL: entry.bottleURL)
            }
    }
}
