//
//  WineFontPresentationTests.swift
//  WhiskyKitTests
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
import Testing
@testable import WhiskyKit

@MainActor
private final class FontPresentationImportRecorder {
    private(set) var documents: [String] = []

    var importer: Wine.RegistryImporter {
        { document, _ in
            self.documents.append(document)
        }
    }
}

@Suite("Wine Font Presentation Tests")
struct WineFontPresentationTests {
    private static let macOSHostFonts = WineFontPresentation.HostFonts(
        simplifiedChinese: "Hiragino Sans GB W3",
        traditionalChinese: "Heiti TC",
        japaneseSans: "Hiragino Kaku Gothic ProN W3",
        japaneseSerif: "Hiragino Mincho ProN W3",
        korean: nil
    )

    private func makeBottle(userReg: String?, fonts: [String] = []) throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appending(path: "font-presentation-\(UUID().uuidString)")
        let fontsDir = url.appending(path: "drive_c/windows/Fonts")
        try FileManager.default.createDirectory(at: fontsDir, withIntermediateDirectories: true)
        for font in fonts {
            try Data().write(to: fontsDir.appending(path: font))
        }
        if let userReg {
            try userReg.write(to: url.appending(path: "user.reg"), atomically: true, encoding: .utf8)
        }
        return url
    }

    @Test("Unescapes Wine UTF-16 hex and quote escapes in registry value names")
    func unescapesRegistryNames() {
        #expect(WineRegistryFile.unescapeValueName(#"\x5b8b\x4f53"#) == "宋体")
        #expect(WineRegistryFile.unescapeValueName(#"\x30e1\x30a4\x30ea\x30aa"#) == "メイリオ")
        #expect(WineRegistryFile.unescapeValueName(#"say \"hi\""#) == #"say "hi""#)
        #expect(WineRegistryFile.unescapeValueName(#"back\\slash"#) == #"back\slash"#)
        #expect(WineRegistryFile.unescapeValueName("SimSun") == "SimSun")
    }

    @Test("Enables grayscale font smoothing when FontSmoothing is absent")
    func enablesGrayscaleSmoothingWhenAbsent() {
        let plan = WineFontPresentation.missing(
            desktopNames: ["LogPixels"],
            replacementNames: [],
            bottleFonts: [],
            hostFonts: .init()
        )
        #expect(plan.applyGrayscaleSmoothing)
        #expect(plan.replacements.isEmpty)

        let doc = WineFontPresentation.registryDocument(for: plan)
        #expect(doc.contains(#"[HKEY_CURRENT_USER\Control Panel\Desktop]"#))
        #expect(doc.contains(#""FontSmoothing"="2""#))
        #expect(doc.contains(#""FontSmoothingType"=dword:00000001"#))
        #expect(doc.contains(#""FontSmoothingGamma"=dword:00000578"#))
        #expect(!doc.contains("[-"))
    }

    @Test("Preserves an existing FontSmoothing value regardless of case or setting")
    func preservesExistingFontSmoothing() {
        let plan = WineFontPresentation.missing(
            desktopNames: ["fontsmoothing"],
            replacementNames: [],
            bottleFonts: [],
            hostFonts: .init()
        )
        #expect(!plan.applyGrayscaleSmoothing)
        #expect(plan.isEmpty)
    }

    @Test("Maps missing Windows CJK families to macOS Hiragino/Heiti when Source Han Sans is absent")
    func mapsMissingFamiliesToMacOSFonts() {
        let plan = WineFontPresentation.missing(
            desktopNames: ["FontSmoothing"],
            replacementNames: [],
            bottleFonts: [],
            hostFonts: Self.macOSHostFonts
        )
        let mapped = Dictionary(uniqueKeysWithValues: plan.replacements.map { ($0.alias, $0.font) })

        #expect(mapped["SimSun"] == "Hiragino Sans GB W3")
        #expect(mapped["宋体"] == "Hiragino Sans GB W3")
        #expect(mapped["SimHei"] == "Hiragino Sans GB W3")
        #expect(mapped["Microsoft YaHei"] == "Hiragino Sans GB W3")
        #expect(mapped["MingLiU"] == "Heiti TC")
        #expect(mapped["MS Gothic"] == "Hiragino Kaku Gothic ProN W3")
        #expect(mapped["MS Mincho"] == "Hiragino Mincho ProN W3")
        #expect(mapped["Gulim"] == nil)
    }

    @Test("Skips aliases when native Windows fonts are installed or aliases already exist")
    func skipsInstalledFontsAndExistingAliases() {
        let plan = WineFontPresentation.missing(
            desktopNames: ["FontSmoothing"],
            replacementNames: ["SimHei", #"\x5b8b\x4f53"#, #"\x30e1\x30a4\x30ea\x30aa"#],
            bottleFonts: ["msyh.ttc", "msgothic.ttc"],
            hostFonts: Self.macOSHostFonts
        )
        let aliases = Set(plan.replacements.map(\.alias))

        #expect(!aliases.contains("SimHei"))
        #expect(!aliases.contains("宋体"))
        #expect(!aliases.contains("メイリオ"))
        #expect(!aliases.contains("Microsoft YaHei"))
        #expect(!aliases.contains("微软雅黑"))
        #expect(!aliases.contains("MS Gothic"))
        #expect(!aliases.contains("ＭＳ ゴシック"))
        // Still maps uncovered families
        #expect(aliases.contains("SimSun"))
        #expect(aliases.contains("Meiryo"))
    }

    @Test("Prefers Source Han Sans when sourcehansans.ttc is present in the bottle")
    func prefersSourceHanSansWhenInstalled() {
        let host = WineFontPresentation.HostFonts.detect(
            bottleFonts: ["sourcehansans.ttc"],
            fileExists: { _ in true }
        )
        #expect(host.simplifiedChinese == "Source Han Sans SC")
        #expect(host.traditionalChinese == "Source Han Sans TC")
        #expect(host.japaneseSans == "Source Han Sans")
        #expect(host.japaneseSerif == "Hiragino Mincho ProN W3")
        #expect(host.korean == "Source Han Sans K")
    }

    @Test("Does nothing when user.reg is missing")
    @MainActor
    func syncDoesNothingWithoutUserReg() async throws {
        let bottle = try Bottle(bottleUrl: makeBottle(userReg: nil))
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let recorder = FontPresentationImportRecorder()

        await Wine.syncFontPresentation(bottle: bottle, importer: recorder.importer)

        #expect(recorder.documents.isEmpty)
    }

    @Test("Imports smoothing and missing aliases in one document")
    @MainActor
    func syncImportsCombinedDocument() async throws {
        let userReg = """
        WINE REGISTRY Version 2

        [Control Panel\\\\Desktop] 1788028146
        "LogPixels"=dword:00000060
        """
        let bottle = try Bottle(bottleUrl: makeBottle(userReg: userReg, fonts: ["sourcehansans.ttc"]))
        defer { try? FileManager.default.removeItem(at: bottle.url) }
        let recorder = FontPresentationImportRecorder()

        await Wine.syncFontPresentation(bottle: bottle, importer: recorder.importer)

        #expect(recorder.documents.count == 1)
        let doc = recorder.documents[0]
        #expect(doc.contains(#"[HKEY_CURRENT_USER\Control Panel\Desktop]"#))
        #expect(doc.contains(#""FontSmoothing"="2""#))
        #expect(doc.contains(#"[HKEY_CURRENT_USER\Software\Wine\Fonts\Replacements]"#))
        #expect(doc.contains(#""Noto Sans CJK SC"="Source Han Sans SC""#))
    }
}
