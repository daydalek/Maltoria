// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyMetadata

/// Only portable display data is accepted. Storage identities, dates and
/// destinations are reconstructed for the newly registered folder.
struct ArchiveProfile: Decodable {
    struct Metadata: Decodable {
        let source: String?
        let sourceID: String?
        let originalTitle: String?
        let developer: String?
        let summary: String?
        let alternateTitles: [String]?
        let releaseDate: String?
        let notes: String?
        let series: String?
        let sortTitle: String?
        let characters: [GameCharacter]?
    }

    let title: String
    let metadata: Metadata?
    let tags: [String]
    let hidden: Bool
    let rating: Int?
    let playStatus: GamePlayStatus?
    let playTime: TimeInterval?
    let dailyPlayTime: [String: TimeInterval]
    let lastPlayed: TimeInterval?
    let lastSessionEndedAt: TimeInterval?

    private static func isValidDateKey(_ key: String) -> Bool {
        let bytes = Array(key.utf8)
        guard bytes.count == 10, bytes[4] == 45, bytes[7] == 45 else { return false }
        for idx in [0, 1, 2, 3, 5, 6, 8, 9] {
            guard (48...57).contains(bytes[idx]) else { return false }
        }
        guard let year = Int(key.prefix(4)),
              let month = Int(key.dropFirst(5).prefix(2)),
              let day = Int(key.dropFirst(8).prefix(2)),
              (1...12).contains(month), day >= 1
        else { return false }
        let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
        let maxDays = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1]
        return day <= maxDays
    }

    static func read(_ value: JSONValue) throws -> Self {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        let data = try encoder.encode(value)
        guard data.count <= 524288,
              let profile = try? JSONDecoder().decode(Self.self, from: data),
              !profile.title.isEmpty, profile.title.utf8.count <= 240,
              profile.tags.count <= 32,
              profile.tags.allSatisfy({ !$0.isEmpty && $0.count <= 32 }),
              (0...10).contains(profile.rating ?? 0),
              (0..<Double(1 << 42)).contains(profile.playTime ?? 0),
              [profile.lastPlayed, profile.lastSessionEndedAt].compactMap({ $0 })
                .allSatisfy({ (0..<253402300800).contains($0) }),
              profile.dailyPlayTime.allSatisfy({ isValidDateKey($0.key) && (0...1e9).contains($0.value) }),
              LibraryTags.normalizeList(profile.tags) == profile.tags
        else { throw BridgeFailure("invalid_params", "Invalid library migration profile") }
        return profile
    }

    private var record: GameMetadataRecord {
        var result = GameMetadataRecord()
        if let info = metadata, let name = info.source, let source = GameMetadataSource(rawValue: name),
           let id = info.sourceID, !id.isEmpty, id.utf8.count <= 256,
           id.utf8.allSatisfy({ (48...57).contains($0) || (65...90).contains($0)
               || (97...122).contains($0) || [45, 46, 95].contains($0) }) {
            let characters = info.characters?.map {
                GameCharacter(id: $0.id, name: $0.name, originalName: $0.originalName,
                              role: $0.role, voiceActor: $0.voiceActor, summary: $0.summary)
            }
            let snapshot = GameMetadata(
                source: source, sourceID: id, title: title, originalTitle: info.originalTitle ?? "",
                summary: info.summary ?? "", developer: info.developer ?? "", releaseDate: info.releaseDate ?? "",
                alternateTitles: info.alternateTitles, series: info.series, sortTitle: info.sortTitle,
                notes: info.notes, characters: characters
            )
            result = GameMetadataRecord(legacy: snapshot)
        } else {
            result.manualOriginalTitle = metadata?.originalTitle
            result.manualDeveloper = metadata?.developer
            result.manualReleaseDate = metadata?.releaseDate
            result.manualSummary = metadata?.summary
            result.manualAlternateTitles = metadata?.alternateTitles
            result.manualSeries = metadata?.series
            result.manualSortTitle = metadata?.sortTitle
        }
        result.manualNotes = metadata?.notes
        result.manualTitle = title
        return result
    }

    private var activity: GameActivity {
        var result = GameActivity()
        result.playTime = playTime ?? 0
        result.dailyPlayTime = dailyPlayTime
        result.rating = rating
        result.playStatus = playStatus
        result.lastPlayed = lastPlayed.map(Date.init(timeIntervalSince1970:))
        result.lastSessionEndedAt = lastSessionEndedAt.map(Date.init(timeIntervalSince1970:))
        return result
    }

    // Replay preserves later local edits. All file I/O stays inside the held bottle.
    func restore(for entry: LibraryEntry, in bottle: ArchiveRegistrationRoot) throws {
        let metadata = LibraryStorageLayout.metadata(for: entry)
        let records = try bottle.directory(metadata.deletingLastPathComponent().lastPathComponent, create: true)
        let firstSeed = try records.readBytes(metadata.lastPathComponent) == nil
        let played = LibraryStorageLayout.activity(for: entry)
        try bottle.directory(played.deletingLastPathComponent().lastPathComponent, create: true)
            .seed(JSONEncoder().encode(activity), as: played.lastPathComponent)
        if firstSeed && !tags.isEmpty {
            try bottle.withLock("Library Tags.json.lock") {
                var storage = try bottle.load("Library Tags.json", fallback: LibraryTags())
                if storage.tags(for: entry).isEmpty {
                    _ = storage.setTags(tags, for: entry)
                    try bottle.save(storage, as: "Library Tags.json")
                }
            }
        }
        if hidden && firstSeed {
            try bottle.withLock("Library Visibility.json.lock") {
                var visibility = try bottle.load("Library Visibility.json", fallback: LibraryVisibility())
                visibility.setHidden(true, for: entry)
                try bottle.save(visibility, as: "Library Visibility.json")
            }
        }
        // Publish the completion marker last so replay can finish an interrupted import.
        if firstSeed {
            try records.seed(JSONEncoder().encode(record), as: metadata.lastPathComponent)
        }
    }
}

extension ArchiveRegistrationRoot {
    /// Copy locally owned artwork once. An existing choice, including a reset,
    /// always wins. The install UUID gives a replay the same private file.
    func inheritCover(for entry: LibraryEntry, from cloud: FolderGameLibrary.CloudArchiveInstall) throws {
        guard cloud.removal == nil else { return }
        let metadata = try directory("Game Metadata")
        let settingsName = LibraryStorageLayout.key(entry.metadataIdentity) + ".json.cover-settings"
        guard try metadata.readBytes(settingsName) == nil else { return }
        let source = "cloud:" + cloud.work.uuidString.lowercased()
        let settings = try metadata.load(LibraryStorageLayout.key(source) + ".json.cover-settings",
                                         fallback: GameCoverSettings())
        guard settings.useCustomCover, let file = settings.customFileName,
              let coverID = UUID(uuidString: file), coverID != cloud.install else { return }
        let images = try metadata.directory("Custom Covers")
        guard let bytes = try images.readBytes(file, limit: 30 * 1024 * 1024),
              GameMetadataStore.validCover(bytes) else { return }
        let name = cloud.install.uuidString
        if try !images.seed(bytes, as: name) {
            guard try images.readBytes(name, limit: 30 * 1024 * 1024) == bytes else { return }
        }
        var inherited = settings
        inherited.customFileName = name
        try metadata.seed(JSONEncoder().encode(inherited), as: settingsName)
    }
}
