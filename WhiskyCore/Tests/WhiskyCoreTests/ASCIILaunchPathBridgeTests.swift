//
//  ASCIILaunchPathBridgeTests.swift
//  WhiskyCoreTests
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
@testable import WhiskyCore

struct ASCIILaunchPathBridgeTests {
    @Test func pureASCIIPathDoesNotNeedBridge() {
        #expect(!ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/maiden",
            locale: "ja_JP.UTF-8"
        ))
    }

    @Test func anyNonASCIIPathNeedsBridgeRegardlessOfLocale() {
        // Cross-locale Chinese path under Japanese locale.
        #expect(ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/堕落皇家圣处女",
            locale: "ja_JP.UTF-8"
        ))
        // Japanese path under Japanese locale (still breaks Wine's ASCII-only PE import loader).
        #expect(ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/堕落ロイヤル聖処女",
            locale: "ja_JP.UTF-8"
        ))
        // Hiragana path representable in zh_CN (CP936 / GBK), e.g. Detours-patched VN launchers.
        #expect(ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/さくら、もゆ",
            locale: "zh_CN.UTF-8"
        ))
        // Default / nil locale still bridges non-ASCII directories.
        #expect(ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/さくら、もゆ",
            locale: nil
        ))
    }

    @Test(arguments: ["eden*", "game?", "a:b", "a|b", "a\\b", "a<b", "a>b", "a\"b"])
    func reservedCharactersInAncestorNeedBridge(folder: String) {
        #expect(ASCIILaunchPathBridge.needsBridge(directoryPath: "/games/\(folder)/bin", locale: nil))
    }

    @Test(arguments: ["堕落皇家圣处女", "eden*"])
    func resolveCreatesAndReusesStableASCIISymlinkWhenEnabled(folder: String) throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("ascii-launch-bridge-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let bottle = root.appendingPathComponent("bottle", isDirectory: true)
        let gameDir = root.appendingPathComponent(folder, isDirectory: true)
        let exe = gameDir.appendingPathComponent("maiden.exe")
        try FileManager.default.createDirectory(at: bottle, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: gameDir, withIntermediateDirectories: true)
        try Data().write(to: exe)

        // Only encoding compatibility can be disabled.
        let disabled = ASCIILaunchPathBridge.resolve(
            executableURL: exe,
            bottleURL: bottle,
            locale: "ja_JP.UTF-8",
            enabled: false
        )

        // Enabled toggle returns a pure-ASCII symlinked path inside the bottle.
        let bridged = ASCIILaunchPathBridge.resolve(
            executableURL: exe,
            bottleURL: bottle,
            locale: "ja_JP.UTF-8",
            enabled: true
        )
        #expect(disabled == (folder.contains("*") ? bridged : exe))
        #expect(bridged != exe)
        #expect(ASCIILaunchPathBridge.isPureASCII(bridged.path))
        #expect(!bridged.path.contains("*"))
        #expect(bridged.lastPathComponent == "maiden.exe")
        #expect(FileManager.default.fileExists(atPath: bridged.path))

        // Second call reuses the exact same stable link path.
        let bridgedAgain = ASCIILaunchPathBridge.resolve(
            executableURL: exe,
            bottleURL: bottle,
            locale: "ja_JP.UTF-8",
            enabled: true
        )
        #expect(bridgedAgain == bridged)
    }
}
