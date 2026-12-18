//
//  SteamGameLogFramingTests.swift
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
import Testing
import WhiskyCore

@Test func steamLogChunksKeepPartialUTF8AndNormalizeCRLFOnBothHosts() {
    let stamp = "[2026-12-17 13:47:09] "
    let lead = stamp + "AppID 10 adding PID 12 as a tracked process "
    let path = "C:\\Games\\ゲーム.exe"
    let bytes = Data((lead + path).utf8)
    let split = lead.utf8.count + "C:\\Games\\".utf8.count + 1
    var partial = Data(bytes.prefix(split))
    #expect(SteamGameLogEvent.consumeCompleteLines(from: &partial).isEmpty)
    partial.append(bytes.dropFirst(split))
    partial.append(13)
    #expect(SteamGameLogEvent.consumeCompleteLines(from: &partial).isEmpty)
    partial.append(contentsOf: ("\n" + stamp + "Remove 10 from running list\npartial").utf8)
    #expect(SteamGameLogEvent.consumeCompleteLines(from: &partial).map(\.change) == [.added(12, path), .removed])
    #expect(String(decoding: partial, as: UTF8.self) == "partial")
}
