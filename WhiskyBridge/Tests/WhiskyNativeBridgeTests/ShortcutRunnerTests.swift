//
//  ShortcutRunnerTests.swift
//  WhiskyNativeBridgeTests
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
@testable import WhiskyNativeBridge

@Suite("Shortcut Runner Tests")
struct ShortcutRunnerTests {
    @Test("Parses --shortcut-run and --shortcut-launch arguments")
    func parsesShortcutArguments() {
        #expect(
            ShortcutRunner.parse(arguments: [
                "whisky-bridge", "--shortcut-run", "galgame", #"C:\Games\My Game\game.exe"#
            ]) == .run(bottleName: "galgame", path: #"C:\Games\My Game\game.exe"#)
        )
        #expect(
            ShortcutRunner.parse(arguments: [
                "whisky-bridge", "--shortcut-launch", "4576510"
            ]) == .launch(appId: 4_576_510)
        )
        #expect(ShortcutRunner.parse(arguments: ["whisky-bridge", "--enable-wine"]) == nil)
        #expect(ShortcutRunner.parse(arguments: ["whisky-bridge", "--shortcut-launch", "not-an-int"]) == nil)
    }

    @Test("Resolves Windows drive paths inside the bottle and preserves Unix paths")
    func resolvesExecutablePaths() {
        let bottle = URL(fileURLWithPath: "/tmp/bottles/galgame")

        let driveC = ShortcutRunner.resolveExecutablePath(#"C:\Games\Test\run.exe"#, bottleURL: bottle)
        #expect(driveC.path(percentEncoded: false) == "/tmp/bottles/galgame/drive_c/Games/Test/run.exe")

        let unix = ShortcutRunner.resolveExecutablePath("/Users/test/game/run.exe", bottleURL: bottle)
        #expect(unix.path(percentEncoded: false) == "/Users/test/game/run.exe")
    }
}
