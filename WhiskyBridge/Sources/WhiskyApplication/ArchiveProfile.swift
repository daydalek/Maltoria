// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation
import WhiskyBridgeProtocol
import WhiskyCore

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

    static func read(_ value: JSONValue) throws -> Self {
        let data = try JSONEncoder().encode(value)
        guard data.count <= 524288,
              let profile = try? JSONDecoder().decode(Self.self, from: data),
              !profile.title.isEmpty, profile.title.utf8.count <= 240,
              (0...10).contains(profile.rating ?? 0),
              (0...4.4e12).contains(profile.playTime ?? 0),
              [profile.lastPlayed, profile.lastSessionEndedAt].compactMap({ $0 })
                .allSatisfy({ (0..<253402300800).contains($0) }),
              profile.dailyPlayTime.allSatisfy({ $0.key.utf8.count == 10 && (0...1e9).contains($0.value) }),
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

    // Replaying a lost acknowledgement must preserve subsequent local edits.
    private func seed(_ data: Data, at url: URL) throws {
        let directory = url.deletingLastPathComponent()
        guard directory.resolvingSymlinksInPath().standardizedFileURL.path == directory.standardizedFileURL.path
        else { throw BridgeFailure("invalid_params", "Invalid library storage directory") }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let draft = directory.appendingPathComponent(".migration-" + UUID().uuidString)
        try data.write(to: draft, options: .withoutOverwriting)
        defer { try? FileManager.default.removeItem(at: draft) }
        do {
            try FileManager.default.linkItem(at: draft, to: url)
        } catch CocoaError.fileWriteFileExists {
            guard (try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])).isRegularFile == true,
                  url.resolvingSymlinksInPath().path == url.path else { throw CocoaError(.fileWriteUnknown) }
        }
    }

    func restore(for entry: LibraryEntry) throws {
        try seed(JSONEncoder().encode(record), at: LibraryStorageLayout.metadata(for: entry))
        try seed(JSONEncoder().encode(activity), at: LibraryStorageLayout.activity(for: entry))
        let bottle = entry.bottleURL
        if !tags.isEmpty {
            try HostFileLock().withExclusiveLock(at: bottle.appendingPathComponent("Library Tags.json.lock")) {
                var storage = try LibraryTags.load(bottleURL: bottle)
                if storage.tags(for: entry).isEmpty {
                    _ = storage.setTags(tags, for: entry)
                    try storage.save(bottleURL: bottle)
                }
            }
        }
        if hidden {
            try HostFileLock().withExclusiveLock(at: bottle.appendingPathComponent("Library Visibility.json.lock")) {
                var visibility = try LibraryVisibility.load(bottleURL: bottle)
                visibility.setHidden(true, for: entry)
                try visibility.save(bottleURL: bottle)
            }
        }
    }
}
