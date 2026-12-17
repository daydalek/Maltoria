//
//  PublicGameMetadataProvider+Models.swift
//  WhiskyMetadata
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

func decodeLossyURL<K: CodingKey>(
    _ container: KeyedDecodingContainer<K>,
    forKey key: K
) -> URL? {
    guard let raw = try? container.decodeIfPresent(String.self, forKey: key) else {
        return nil
    }
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return nil }
    return URL(string: trimmed)
}

struct BangumiImages: Decodable {
    let large: URL?
    let common: URL?
    let medium: URL?
    let grid: URL?

    private enum CodingKeys: String, CodingKey {
        case large, common, medium, grid
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        large = decodeLossyURL(container, forKey: .large)
        common = decodeLossyURL(container, forKey: .common)
        medium = decodeLossyURL(container, forKey: .medium)
        grid = decodeLossyURL(container, forKey: .grid)
    }
}

struct BangumiInfoboxEntry: Decodable {
    let value: String?

    enum CodingKeys: String, CodingKey {
        case value = "v"
    }
}

struct BangumiInfoboxItem: Decodable {
    let key: String
    let values: [String]

    private enum CodingKeys: String, CodingKey {
        case key, value
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        key = try container.decode(String.self, forKey: .key)
        if let single = try? container.decode(String.self, forKey: .value) {
            values = [single]
        } else if let entries = try? container.decode([BangumiInfoboxEntry].self, forKey: .value) {
            values = entries.compactMap(\.value)
        } else {
            values = []
        }
    }
}

struct BangumiSubject: Decodable {
    let id: Int
    let name: String
    let nameCN: String?
    let summary: String?
    let date: String?
    let images: BangumiImages?
    let infobox: [BangumiInfoboxItem]?

    enum CodingKeys: String, CodingKey {
        case id, name, summary, date, images, infobox
        case nameCN = "name_cn"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(Int.self, forKey: .id)
        name = try container.decode(String.self, forKey: .name)
        nameCN = try container.decodeIfPresent(String.self, forKey: .nameCN)
        summary = try container.decodeIfPresent(String.self, forKey: .summary)
        date = try container.decodeIfPresent(String.self, forKey: .date)
        images = try container.decodeIfPresent(BangumiImages.self, forKey: .images)
        // One malformed user-maintained infobox entry must not fail the whole subject.
        infobox = (try? container.decodeIfPresent([BangumiInfoboxItem].self, forKey: .infobox)) ?? nil
    }
}

extension BangumiSubject {
    private static let developerKeys: Set<String> = [
        "开发", "开发商", "开发公司", "开发厂商", "制作公司", "制作", "游戏公司"
    ]
    private static let publisherKeys: Set<String> = [
        "发行", "发行商", "发行公司", "出版公司", "出版"
    ]

    var developerName: String {
        Self.companyName(in: infobox, keys: Self.developerKeys)
            ?? Self.companyName(in: infobox, keys: Self.publisherKeys)
            ?? ""
    }

    private static func companyName(in infobox: [BangumiInfoboxItem]?, keys: Set<String>) -> String? {
        let names = (infobox ?? [])
            .filter { keys.contains($0.key.trimmingCharacters(in: .whitespacesAndNewlines)) }
            .flatMap(\.values)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        var seen = Set<String>()
        let unique = names.filter { seen.insert($0).inserted }
        return unique.isEmpty ? nil : unique.joined(separator: ", ")
    }
}

struct BangumiResponse: Decodable {
    let data: [BangumiSubject]
}

private struct BangumiCharacter: Decodable {
    let id: Int
    let name: String
    let relation: String?
    let images: BangumiImages?
}

private struct VNDBCharacters: Decodable {
    let more: Bool
    let results: [VNDBCharacter]
}

struct VNDBCharacter: Decodable {
    struct Appearance: Decodable {
        let id: String
        let role: String?
    }

    let id: String
    let name: String
    let original: String?
    let image: VNDBImage?
    let vns: [Appearance]?
}

struct VNDBVAItem: Decodable {
    let note: String?
    let character: VNDBCharInfo?
    let staff: VNDBStaffInfo?
}

struct VNDBCharInfo: Decodable {
    struct Appearance: Decodable {
        let id: String
        let role: String?
    }

    let vns: [Appearance]?
    let id: String
    let name: String
    let original: String?
    let description: String?
    let image: VNDBImage?
}

struct VNDBStaffInfo: Decodable {
    let id: String
    let name: String
    let original: String?
}

struct VNDBNovelVA: Decodable {
    let id: String
    let title: String?
    let voiceActors: [VNDBVAItem]?

    enum CodingKeys: String, CodingKey {
        case id, title
        case voiceActors = "va"
    }
}

struct VNDBNovelVAPage: Decodable {
    let results: [VNDBNovelVA]
}

struct VNDBCharInfoPage: Decodable {
    let results: [VNDBCharInfo]
}

struct BangumiActor: Decodable {
    let id: Int?
    let name: String?
}

struct BangumiCharacterFull: Decodable {
    let id: Int
    let name: String
    let relation: String?
    let images: BangumiImages?
    let summary: String?
    let actors: [BangumiActor]?
}

struct VNDBTitle: Decodable {
    let title: String
    let lang: String
    let latin: String?
    let main: Bool?
}

struct VNDBImage: Decodable {
    let url: URL?

    private enum CodingKeys: String, CodingKey { case url }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        url = decodeLossyURL(container, forKey: .url)
    }
}

struct VNDBDeveloper: Decodable {
    let name: String
    let original: String?
}

struct VNDBNovel: Decodable {
    let id: String
    let title: String
    let titles: [VNDBTitle]?
    let alttitle: String?
    let aliases: [String]?
    let description: String?
    let released: String?
    let image: VNDBImage?
    let developers: [VNDBDeveloper]?
}

struct VNDBResponse: Decodable {
    let results: [VNDBNovel]
}

struct SteamItem: Decodable {
    let id: Int
    let name: String
    let tinyImage: URL?

    enum CodingKeys: String, CodingKey {
        case id, name
        case tinyImage = "tiny_image"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(Int.self, forKey: .id)
        name = try container.decode(String.self, forKey: .name)
        tinyImage = decodeLossyURL(container, forKey: .tinyImage)
    }
}

struct SteamResponse: Decodable {
    let items: [SteamItem]
}

struct SteamReleaseDate: Decodable { let date: String? }

struct SteamDetails: Decodable {
    let name: String
    let shortDescription: String?
    let developers: [String]?
    let releaseDate: SteamReleaseDate?

    enum CodingKeys: String, CodingKey {
        case name, developers
        case shortDescription = "short_description"
        case releaseDate = "release_date"
    }
}

struct SteamDetailResponse: Decodable {
    let success: Bool
    let data: SteamDetails?
}
