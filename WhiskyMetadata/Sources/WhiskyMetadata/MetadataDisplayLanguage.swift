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

    /// Exact tags first, then a prefix so `en-NZ` or `zh-Hant-TW` still resolve.
    /// Unknown tags stay on Simplified Chinese, the historical caller default.
    private static let localeCodes: [String: String] = [
        "en": "en", "en-us": "en", "en-gb": "en", "en-au": "en", "en-ca": "en",
        "zh": "zh-Hans", "zh-hans": "zh-Hans", "zh-cn": "zh-Hans", "zh-sg": "zh-Hans",
        "zh-hant": "zh-Hans", "zh-tw": "zh-Hans", "zh-hk": "zh-Hans",
        "ja": "ja", "ja-jp": "ja",
        "ko": "ko", "ko-kr": "ko",
        "fr": "fr", "fr-fr": "fr", "fr-be": "fr", "fr-ca": "fr", "fr-ch": "fr",
        "es": "es", "es-es": "es", "es-mx": "es", "es-ar": "es", "es-419": "es",
        "it": "it", "it-it": "it", "it-ch": "it",
        "de": "de", "de-de": "de", "de-at": "de", "de-ch": "de",
        "ru": "ru", "ru-ru": "ru", "ru-by": "ru", "ru-kz": "ru"
    ]

    private static let localePrefixes: [(prefix: String, code: String)] = [
        ("en", "en"), ("zh", "zh-Hans"), ("ja", "ja"), ("ko", "ko"),
        ("fr", "fr"), ("es", "es"), ("it", "it"), ("de", "de"), ("ru", "ru")
    ]

    public static func resolve(_ raw: String?) -> MetadataDisplayLanguage {
        guard let raw else { return .simplifiedChinese }
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "_", with: "-")
            .lowercased()
        let prefixed = localePrefixes.first { normalized.hasPrefix($0.prefix) }?.code
        if let code = localeCodes[normalized] ?? prefixed {
            return MetadataDisplayLanguage(code: code)
        }
        return .simplifiedChinese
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
