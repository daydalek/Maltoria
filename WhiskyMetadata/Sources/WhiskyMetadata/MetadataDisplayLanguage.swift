//
//  MetadataDisplayLanguage.swift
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
import WhiskyCore

/// App UI locale used while choosing scraped display text.
///
/// The nine Maltoria locales map onto each source's real codes. A missing or
/// unknown tag keeps Simplified Chinese, which is the historical default for
/// callers that do not send a language.
public struct MetadataDisplayLanguage: Sendable, Hashable {
    public let code: String

    public static let simplifiedChinese = MetadataDisplayLanguage(code: "zh-Hans")

    public init(code: String) {
        self.code = code
    }

    public var prefersSimplifiedChinese: Bool {
        code == "zh-Hans"
    }

    /// Bangumi publishes `name` / `name_cn` and one Chinese summary. 月幕
    /// publishes `name` / `chineseName` and one Chinese introduction. Neither
    /// accepts a language parameter. Hikarinagi is not offered.
    public static let chineseOnlySources: Set<GameMetadataSource> = [.bangumi, .ymgal]

    /// VNDB titles carry BCP-47 `lang` tags. Steam store text follows `l=`.
    /// NextMoe `localized` keys and intro `lang` are BCP-47 tags.
    public static let multilingualSources: Set<GameMetadataSource> = [.vndb, .steam, .nextmoe]

    public static func resolve(_ raw: String?) -> MetadataDisplayLanguage {
        guard let raw else { return .simplifiedChinese }
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "_", with: "-")
            .lowercased()
        switch normalized {
        case "en", "en-us", "en-gb", "en-au", "en-ca":
            return MetadataDisplayLanguage(code: "en")
        case "zh", "zh-hans", "zh-cn", "zh-sg", "zh-hant", "zh-tw", "zh-hk":
            return MetadataDisplayLanguage(code: "zh-Hans")
        case "ja", "ja-jp":
            return MetadataDisplayLanguage(code: "ja")
        case "ko", "ko-kr":
            return MetadataDisplayLanguage(code: "ko")
        case "fr", "fr-fr", "fr-be", "fr-ca", "fr-ch":
            return MetadataDisplayLanguage(code: "fr")
        case "es", "es-es", "es-mx", "es-ar", "es-419":
            return MetadataDisplayLanguage(code: "es")
        case "it", "it-it", "it-ch":
            return MetadataDisplayLanguage(code: "it")
        case "de", "de-de", "de-at", "de-ch":
            return MetadataDisplayLanguage(code: "de")
        case "ru", "ru-ru", "ru-by", "ru-kz":
            return MetadataDisplayLanguage(code: "ru")
        default:
            if normalized.hasPrefix("en") { return MetadataDisplayLanguage(code: "en") }
            if normalized.hasPrefix("zh") { return MetadataDisplayLanguage(code: "zh-Hans") }
            if normalized.hasPrefix("ja") { return MetadataDisplayLanguage(code: "ja") }
            if normalized.hasPrefix("ko") { return MetadataDisplayLanguage(code: "ko") }
            if normalized.hasPrefix("fr") { return MetadataDisplayLanguage(code: "fr") }
            if normalized.hasPrefix("es") { return MetadataDisplayLanguage(code: "es") }
            if normalized.hasPrefix("it") { return MetadataDisplayLanguage(code: "it") }
            if normalized.hasPrefix("de") { return MetadataDisplayLanguage(code: "de") }
            if normalized.hasPrefix("ru") { return MetadataDisplayLanguage(code: "ru") }
            return .simplifiedChinese
        }
    }

    /// VNDB `titles.lang` values, most preferred first. Simplified Chinese keeps
    /// the historical zh-Hans, zh, zh-Hant chain. Anything else is the app
    /// language alone; the main title is the caller's fallback.
    public var vndbTitleLanguages: [String] {
        if prefersSimplifiedChinese {
            return ["zh-Hans", "zh", "zh-Hant"]
        }
        return [code]
    }

    /// Steam store API `l` values. `ko` is `koreana`, not `korean`.
    public var steamStoreLanguage: String {
        switch code {
        case "en": "english"
        case "ja": "japanese"
        case "ko": "koreana"
        case "fr": "french"
        case "es": "spanish"
        case "it": "italian"
        case "de": "german"
        case "ru": "russian"
        default: "schinese"
        }
    }

    /// NextMoe `localized` / intro `lang` keys. Simplified Chinese also accepts
    /// the generic `zh` tag the catalog sometimes sends.
    public var catalogLanguageCodes: [String] {
        if prefersSimplifiedChinese {
            return ["zh-Hans", "zh"]
        }
        return [code]
    }
}
