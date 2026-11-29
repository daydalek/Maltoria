//
//  GameMetadataRecord.swift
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

public struct MetadataProvenance: Codable, Hashable, Sendable {
    public var source: GameMetadataSource?
    public var sourceID: String?
    public var manual: Bool?
}

public struct ResolvedGameMetadata: Codable, Sendable {
    public var metadata: GameMetadata?
    public var provenance: [String: MetadataProvenance]
}

/// Only explicitly bound identities participate in resolution. Missing data never
/// silently falls back to a different provider.
public struct GameMetadataRecord: Codable, Sendable {
    public var version = 1
    public var defaultSource: GameMetadataSource = .bangumi
    public var categorySources: [String: GameMetadataSource] = [:]
    public var bindings: [String: String] = [:]
    public var snapshots: [String: GameMetadata] = [:]
    public var manualTitle: String?
    public var manualOriginalTitle: String?
    public var manualDeveloper: String?
    public var manualReleaseDate: String?
    public var manualAlternateTitles: [String]?
    public var manualSummary: String?
    public var manualSeries: String?
    public var manualSortTitle: String?
    public var manualNotes: String?

    public var hasManualOverrides: Bool {
        manualTitle != nil || manualOriginalTitle != nil || manualDeveloper != nil
            || manualReleaseDate != nil || manualAlternateTitles != nil || manualSummary != nil
            || manualSeries != nil || manualSortTitle != nil || manualNotes != nil
    }

    public init(defaultSource: GameMetadataSource = .bangumi) {
        self.defaultSource = defaultSource
    }

    public init(legacy: GameMetadata) {
        defaultSource = legacy.source
        bindings = [legacy.source.rawValue: legacy.sourceID]
        snapshots = [legacy.source.rawValue: legacy]
        // Older automatic matching replaced VNDB's display title with the local
        // Chinese folder name, retaining the remote names in alternateTitles.
        // Preserve that detectable substitution outside the refreshable snapshot.
        if legacy.source == .vndb,
           let language = legacy.titleLanguage, !language.hasPrefix("zh"),
           let remoteNames = legacy.alternateTitles, !remoteNames.isEmpty,
           !remoteNames.contains(legacy.title), legacy.title != legacy.originalTitle,
           legacy.title.unicodeScalars.contains(where: { (0x3400 ... 0x9FFF).contains($0.value) }),
           !legacy.title.unicodeScalars.contains(where: {
               (0x3040 ... 0x30FF).contains($0.value) && $0.value != 0x30FB
           }) {
            manualTitle = legacy.title
        }
    }

    public static func decode(_ data: Data) throws -> GameMetadataRecord {
        let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        if object?["version"] != nil {
            let record = try JSONDecoder().decode(Self.self, from: data)
            guard record.version == 1 else { throw CocoaError(.fileReadCorruptFile) }
            return record
        }
        return try GameMetadataRecord(legacy: JSONDecoder().decode(GameMetadata.self, from: data))
    }

    public func snapshot(for category: String) -> GameMetadata? {
        let key = (categorySources[category] ?? defaultSource).rawValue
        guard let snapshot = snapshots[key], snapshot.source.rawValue == key,
              bindings[key] == snapshot.sourceID
        else { return nil }
        return snapshot
    }

    public func resolved() -> ResolvedGameMetadata {
        var provenance: [String: MetadataProvenance] = [:]
        for category in ["basic", "summary", "cover", "characters"] {
            if let snapshot = snapshot(for: category) {
                if category == "characters", snapshot.characters == nil {
                    continue
                }
                provenance[category] = MetadataProvenance(source: snapshot.source, sourceID: snapshot.sourceID)
            }
        }
        provenance["title"] = provenance["basic"]
        // Local works with manual overrides resolve without a provider binding.
        var metadata = snapshot(for: "basic")
        if metadata == nil, hasManualOverrides {
            metadata = GameMetadata(
                source: defaultSource,
                sourceID: "",
                title: "",
                fetchedAt: Date(timeIntervalSince1970: 0)
            )
        }
        if metadata != nil {
            metadata?.summary = snapshot(for: "summary")?.summary ?? ""
            metadata?.coverURL = snapshot(for: "cover")?.coverURL
            metadata?.thumbnailURL = snapshot(for: "cover")?.thumbnailURL
            metadata?.characters = snapshot(for: "characters")?.characters
        }
        applyManualOverrides(to: &metadata, provenance: &provenance)
        metadata?.provenance = provenance
        return ResolvedGameMetadata(metadata: metadata, provenance: provenance)
    }

    private func applyManualOverrides(
        to metadata: inout GameMetadata?,
        provenance: inout [String: MetadataProvenance]
    ) {
        if let manualTitle {
            metadata?.title = manualTitle
            provenance["title"] = MetadataProvenance(manual: true)
        }
        if let manualOriginalTitle {
            metadata?.originalTitle = manualOriginalTitle
            provenance["originalTitle"] = MetadataProvenance(manual: true)
        }
        if let manualDeveloper {
            metadata?.developer = manualDeveloper
            provenance["developer"] = MetadataProvenance(manual: true)
        }
        if let manualReleaseDate {
            metadata?.releaseDate = manualReleaseDate
            provenance["releaseDate"] = MetadataProvenance(manual: true)
        }
        if let manualAlternateTitles {
            metadata?.alternateTitles = manualAlternateTitles
            provenance["alternateTitles"] = MetadataProvenance(manual: true)
        }
        if let manualSummary {
            metadata?.summary = manualSummary
            provenance["summary"] = MetadataProvenance(manual: true)
        }
        if let manualSeries {
            metadata?.series = manualSeries
            provenance["series"] = MetadataProvenance(manual: true)
        }
        if let manualSortTitle {
            metadata?.sortTitle = manualSortTitle
            provenance["sortTitle"] = MetadataProvenance(manual: true)
        }
        if let manualNotes {
            metadata?.notes = manualNotes
            provenance["notes"] = MetadataProvenance(manual: true)
        }
    }
}
