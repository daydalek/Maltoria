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

    #if canImport(CoreFoundation)
    @Test func simplifiedChineseCharactersUnderJapaneseLocaleNeedBridge() {
        // `圣` and `处` do not exist in CP932 (Shift-JIS).
        #expect(ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/堕落皇家圣处女",
            locale: "ja_JP.UTF-8"
        ))
        // Japanese CP932-compatible characters do not need bridging.
        #expect(!ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/堕落ロイヤル聖処女",
            locale: "ja_JP.UTF-8"
        ))
        // Simplified Chinese path under zh_CN (CP936) does not need bridging.
        #expect(!ASCIILaunchPathBridge.needsBridge(
            directoryPath: "/Users/test/game/堕落皇家圣处女",
            locale: "zh_CN.UTF-8"
        ))
    }
    #endif

    @Test func resolveCreatesAndReusesStableASCIISymlinkWhenEnabled() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("ascii-launch-bridge-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let bottle = root.appendingPathComponent("bottle", isDirectory: true)
        let gameDir = root.appendingPathComponent("堕落皇家圣处女", isDirectory: true)
        let exe = gameDir.appendingPathComponent("maiden.exe")
        try FileManager.default.createDirectory(at: bottle, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: gameDir, withIntermediateDirectories: true)
        try Data().write(to: exe)

        // Disabled toggle leaves the original URL untouched.
        let disabled = ASCIILaunchPathBridge.resolve(
            executableURL: exe,
            bottleURL: bottle,
            locale: "ja_JP.UTF-8",
            enabled: false
        )
        #expect(disabled == exe)

        // Enabled toggle returns a pure-ASCII symlinked path inside the bottle.
        let bridged = ASCIILaunchPathBridge.resolve(
            executableURL: exe,
            bottleURL: bottle,
            locale: "ja_JP.UTF-8",
            enabled: true
        )
        #expect(bridged != exe)
        #expect(ASCIILaunchPathBridge.isPureASCII(bridged.path))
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
