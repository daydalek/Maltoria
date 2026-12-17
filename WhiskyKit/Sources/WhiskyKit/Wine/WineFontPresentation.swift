//
//  WineFontPresentation.swift
//  WhiskyKit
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
import os.log

private let logger = Logger(subsystem: Bundle.whiskyBundleIdentifier, category: "WineFontPresentation")

/// Default Wine text presentation settings applied to a prefix when the user
/// has not already configured them:
///
/// 1. Grayscale font smoothing (`Control Panel\Desktop`), so GDI text drawn
///    with `DEFAULT_QUALITY` uses 17-level grayscale antialiasing instead of
///    Wine's factory 1-bit monochrome (`GGO_BITMAP`) without introducing RGB
///    subpixel color fringes on Retina displays or GPU upscalers.
/// 2. Default CJK font replacements (`Software\Wine\Fonts\Replacements`) for
///    missing Windows CJK families, preferring Source Han Sans when installed
///    in the prefix and falling back to FreeType-readable macOS Hiragino/Heiti
///    system fonts otherwise.
enum WineFontPresentation {
    static let desktopKey = #"HKEY_CURRENT_USER\Control Panel\Desktop"#
    static let replacementsKey = CJKFontReplacements.registryKey

    /// Available host/prefix CJK target faces resolved once per check.
    struct HostFonts: Equatable, Sendable {
        var simplifiedChinese: String?
        var traditionalChinese: String?
        var japaneseSans: String?
        var japaneseSerif: String?
        var korean: String?

        /// Detects FreeType-compatible CJK faces from the bottle's `Fonts`
        /// folder and macOS system font paths.
        static func detect(
            bottleFonts: Set<String>,
            fileExists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) }
        ) -> HostFonts {
            let hasSourceHan = bottleFonts.contains(CJKFontReplacements.collectionFile.lowercased())
            let hasHiraginoGB = fileExists("/System/Library/Fonts/Hiragino Sans GB.ttc")
            let hasSTHeiti = fileExists("/System/Library/Fonts/STHeiti Medium.ttc")
            let hasHiraginoKaku = fileExists("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc")
            let hasHiraginoMincho = fileExists("/System/Library/Fonts/ヒラギノ明朝 ProN.ttc")

            let simplifiedChinese: String? = if hasSourceHan {
                "Source Han Sans SC"
            } else if hasHiraginoGB {
                "Hiragino Sans GB W3"
            } else if hasSTHeiti {
                "Heiti SC"
            } else {
                nil
            }

            let traditionalChinese: String? = if hasSourceHan {
                "Source Han Sans TC"
            } else if hasSTHeiti {
                "Heiti TC"
            } else if hasHiraginoGB {
                "Hiragino Sans GB W3"
            } else {
                nil
            }

            let jpSans: String? = if hasSourceHan {
                "Source Han Sans"
            } else if hasHiraginoKaku {
                "Hiragino Kaku Gothic ProN W3"
            } else {
                nil
            }

            let jpSerif: String? = if hasHiraginoMincho {
                "Hiragino Mincho ProN W3"
            } else if hasSourceHan {
                "Source Han Sans"
            } else {
                nil
            }

            let korean: String? = hasSourceHan ? "Source Han Sans K" : nil

            return HostFonts(
                simplifiedChinese: simplifiedChinese,
                traditionalChinese: traditionalChinese,
                japaneseSans: jpSans,
                japaneseSerif: jpSerif,
                korean: korean
            )
        }
    }

    /// Pending font presentation updates for one bottle.
    struct Plan: Equatable, Sendable {
        var applyGrayscaleSmoothing: Bool
        var replacements: [FontReplacement]

        var isEmpty: Bool {
            !applyGrayscaleSmoothing && replacements.isEmpty
        }
    }

    private enum ScriptBucket {
        case simplifiedChinese
        case traditionalChinese
        case japaneseSans
        case japaneseSerif
        case korean
    }

    /// Windows font family aliases grouped by the native Windows font file(s)
    /// that satisfy them and the script bucket they fall back to.
    private struct FamilyGroup {
        let aliases: [String]
        let nativeFiles: [String]
        let bucket: ScriptBucket
    }

    private static let familyGroups: [FamilyGroup] = [
        // Simplified Chinese
        FamilyGroup(
            aliases: ["SimSun", "NSimSun", "宋体", "新宋体"],
            nativeFiles: ["simsun.ttc", "simsun.ttf"],
            bucket: .simplifiedChinese
        ),
        FamilyGroup(
            aliases: ["SimHei", "黑体"],
            nativeFiles: ["simhei.ttf"],
            bucket: .simplifiedChinese
        ),
        FamilyGroup(
            aliases: ["Microsoft YaHei", "微软雅黑"],
            nativeFiles: ["msyh.ttc", "msyh.ttf"],
            bucket: .simplifiedChinese
        ),
        FamilyGroup(
            aliases: ["Noto Sans CJK SC"],
            nativeFiles: [],
            bucket: .simplifiedChinese
        ),
        // Traditional Chinese
        FamilyGroup(
            aliases: ["MingLiU", "PMingLiU", "細明體", "新細明體"],
            nativeFiles: ["mingliu.ttc"],
            bucket: .traditionalChinese
        ),
        FamilyGroup(
            aliases: ["Microsoft JhengHei", "微軟正黑體"],
            nativeFiles: ["msjh.ttc", "msjh.ttf"],
            bucket: .traditionalChinese
        ),
        FamilyGroup(
            aliases: ["Noto Sans CJK TC"],
            nativeFiles: [],
            bucket: .traditionalChinese
        ),
        // Japanese Sans
        FamilyGroup(
            aliases: ["MS Gothic", "MS PGothic", "MS UI Gothic", "ＭＳ ゴシック", "ＭＳ Ｐゴシック"],
            nativeFiles: ["msgothic.ttc"],
            bucket: .japaneseSans
        ),
        FamilyGroup(
            aliases: ["Meiryo", "Meiryo UI", "メイリオ"],
            nativeFiles: ["meiryo.ttc"],
            bucket: .japaneseSans
        ),
        FamilyGroup(
            aliases: ["Yu Gothic", "游ゴシック"],
            nativeFiles: ["yugothr.ttc", "yugothic.ttf"],
            bucket: .japaneseSans
        ),
        FamilyGroup(
            aliases: ["Noto Sans CJK JP"],
            nativeFiles: [],
            bucket: .japaneseSans
        ),
        // Japanese Serif
        FamilyGroup(
            aliases: ["MS Mincho", "MS PMincho", "ＭＳ 明朝", "ＭＳ Ｐ明朝"],
            nativeFiles: ["msmincho.ttc"],
            bucket: .japaneseSerif
        ),
        FamilyGroup(
            aliases: ["Yu Mincho", "游明朝"],
            nativeFiles: ["yumin.ttf"],
            bucket: .japaneseSerif
        ),
        // Korean
        FamilyGroup(
            aliases: ["Gulim", "굴림"],
            nativeFiles: ["gulim.ttc"],
            bucket: .korean
        ),
        FamilyGroup(
            aliases: ["Batang", "바탕"],
            nativeFiles: ["batang.ttc"],
            bucket: .korean
        ),
        FamilyGroup(
            aliases: ["Malgun Gothic"],
            nativeFiles: ["malgun.ttf"],
            bucket: .korean
        ),
        FamilyGroup(
            aliases: ["Noto Sans CJK KR"],
            nativeFiles: [],
            bucket: .korean
        )
    ]

    /// Computes what smoothing and CJK replacement values are still missing.
    static func missing(
        desktopNames: Set<String>,
        replacementNames: Set<String>,
        bottleFonts: Set<String>,
        hostFonts: HostFonts
    ) -> Plan {
        let desktopTaken = Set(desktopNames.map { WineRegistryFile.unescapeValueName($0).lowercased() })
        let applySmoothing = !desktopTaken.contains("fontsmoothing")

        let replacementTaken = Set(replacementNames.map { WineRegistryFile.unescapeValueName($0).lowercased() })
        let installedFonts = Set(bottleFonts.map { $0.lowercased() })

        var pending: [FontReplacement] = []
        for group in familyGroups {
            if group.nativeFiles.contains(where: { installedFonts.contains($0) }) {
                continue
            }
            let target: String? = switch group.bucket {
            case .simplifiedChinese: hostFonts.simplifiedChinese
            case .traditionalChinese: hostFonts.traditionalChinese
            case .japaneseSans: hostFonts.japaneseSans
            case .japaneseSerif: hostFonts.japaneseSerif
            case .korean: hostFonts.korean
            }
            guard let target else { continue }
            for alias in group.aliases where !replacementTaken.contains(alias.lowercased()) {
                pending.append(FontReplacement(alias: alias, font: target))
            }
        }

        return Plan(applyGrayscaleSmoothing: applySmoothing, replacements: pending)
    }

    /// Reads `user.reg` and `drive_c/windows/Fonts` without starting Wine.
    /// Returns an empty plan when `user.reg` does not exist or cannot be read.
    static func pending(
        bottleURL: URL,
        fileExists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) }
    ) -> Plan {
        guard let desktopNames = WineRegistryFile.valueNames(bottleURL: bottleURL, key: desktopKey),
              let replacementNames = WineRegistryFile.valueNames(bottleURL: bottleURL, key: replacementsKey)
        else {
            return Plan(applyGrayscaleSmoothing: false, replacements: [])
        }

        let fontsDir = bottleURL.appending(path: "drive_c/windows/Fonts")
        let entries = (try? FileManager.default.contentsOfDirectory(atPath: fontsDir.path(percentEncoded: false))) ?? []
        let bottleFonts = Set(entries.map { $0.lowercased() })
        let hostFonts = HostFonts.detect(bottleFonts: bottleFonts, fileExists: fileExists)

        return missing(
            desktopNames: desktopNames,
            replacementNames: replacementNames,
            bottleFonts: bottleFonts,
            hostFonts: hostFonts
        )
    }

    /// Renders a single `.reg` document that adds only the missing smoothing
    /// and font replacement values without clearing either key.
    static func registryDocument(for plan: Plan) -> String {
        var lines = ["Windows Registry Editor Version 5.00"]
        if plan.applyGrayscaleSmoothing {
            lines += [
                "",
                "[\(desktopKey)]",
                #""FontSmoothing"="2""#,
                #""FontSmoothingType"=dword:00000001"#,
                #""FontSmoothingGamma"=dword:00000578"#
            ]
        }
        if !plan.replacements.isEmpty {
            lines += ["", "[\(replacementsKey)]"]
            lines += plan.replacements.map { "\"\($0.alias)\"=\"\($0.font)\"" }
        }
        lines.append("")
        return lines.joined(separator: "\r\n")
    }
}

@MainActor
extension Wine {
    /// Applies default grayscale font smoothing and missing CJK font aliases
    /// in a single registry import. Existing user values are never overwritten.
    static func syncFontPresentation(
        bottle: Bottle,
        importer: RegistryImporter = { try await importRegistry(document: $0, bottle: $1) }
    ) async {
        let bottleURL = bottle.url
        let plan = await Task.detached(priority: .userInitiated) {
            WineFontPresentation.pending(bottleURL: bottleURL)
        }.value
        guard !plan.isEmpty else {
            return
        }

        do {
            try await importer(WineFontPresentation.registryDocument(for: plan), bottle)
            logger.info(
                """
                Synced default font presentation for '\(bottle.settings.name)' \
                (smoothing=\(plan.applyGrayscaleSmoothing), aliases=\(plan.replacements.count))
                """
            )
        } catch {
            logger.error(
                "Font presentation sync failed for '\(bottle.settings.name)': \(error.localizedDescription)"
            )
        }
    }
}
