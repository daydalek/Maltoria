//
//  ShellLinkTargetTests.swift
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

private struct LinkFixture {
    let root: URL
    let bottle: URL

    init() throws {
        root = FileManager.default.temporaryDirectory
            .appending(path: "shelllink_target_\(UUID().uuidString)")
        bottle = root.appending(path: "Bottle")
        try FileManager.default.createDirectory(at: bottle, withIntermediateDirectories: true)
    }

    func write(_ data: Data, name: String = "Test.lnk") throws -> URL {
        let url = root.appending(path: name)
        try data.write(to: url)
        return url
    }

    func cleanup() {
        try? FileManager.default.removeItem(at: root)
    }
}

private func makeLink(target: String, unicode: Bool, suffix: String = "") throws -> Data {
    var data = Data()
    func append(_ value: UInt32) {
        data.append(contentsOf: withUnsafeBytes(of: value.littleEndian) { Array($0) })
    }

    append(0x4C)
    data.append(contentsOf: [UInt8](repeating: 0, count: 16))
    append(0x02) // HasLinkInfo
    data.append(contentsOf: [UInt8](repeating: 0, count: 0x4C - 24))

    let linkInfoHeaderSize: UInt32 = unicode ? 0x24 : 0x1C
    let encoding: String.Encoding = unicode ? .utf16LittleEndian : .windowsCP1252
    let terminator = unicode ? Data([0, 0]) : Data([0])
    let path = try #require(target.data(using: encoding)) + terminator
    let suffixData = try #require(suffix.data(using: encoding)) + terminator
    let linkInfoSize = linkInfoHeaderSize + UInt32(path.count + suffixData.count)

    append(linkInfoSize)
    append(linkInfoHeaderSize)
    append(0x01) // VolumeIDAndLocalBasePath
    append(0) // VolumeIDOffset
    append(unicode ? 0 : linkInfoHeaderSize) // LocalBasePathOffset
    append(0) // CommonNetworkRelativeLinkOffset
    append(linkInfoHeaderSize + UInt32(path.count)) // CommonPathSuffixOffset
    if unicode {
        append(linkInfoHeaderSize) // LocalBasePathOffsetUnicode
        append(linkInfoHeaderSize + UInt32(path.count)) // CommonPathSuffixOffsetUnicode
    }
    data.append(path)
    data.append(suffixData)
    return data
}

@Test func shellLinkTargetResolvesAnsiLocalPath() throws {
    let fixture = try LinkFixture()
    defer { fixture.cleanup() }
    let data = try makeLink(
        target: #"C:\Program Files\HIKARI FIELD CLIENT\HIKARI FIELD CLIENT.exe"#,
        unicode: false
    )
    let link = try fixture.write(data)

    let target = ShellLinkTarget.resolve(linkURL: link, bottleURL: fixture.bottle)

    let expected = fixture.bottle
        .appending(path: "drive_c/Program Files/HIKARI FIELD CLIENT/HIKARI FIELD CLIENT.exe")
        .path(percentEncoded: false)
    #expect(
        target?.path(percentEncoded: false) == expected
    )
}

@Test func shellLinkTargetResolvesUnicodeLocalPath() throws {
    let fixture = try LinkFixture()
    defer { fixture.cleanup() }
    let data = try makeLink(
        target: #"C:\Program Files (x86)\Steam\steam.exe"#,
        unicode: true
    )
    let link = try fixture.write(data)

    let target = ShellLinkTarget.resolve(linkURL: link, bottleURL: fixture.bottle)
    #expect(target?.lastPathComponent == "steam.exe")
    #expect(target?.deletingLastPathComponent().lastPathComponent == "Steam")
}

@Test func shellLinkTargetAppendsCommonPathSuffix() throws {
    let fixture = try LinkFixture()
    defer { fixture.cleanup() }
    let data = try makeLink(
        target: #"C:\Program Files (x86)\Steam"#,
        unicode: false,
        suffix: #"\steam.exe"#
    )
    let link = try fixture.write(data)

    let target = ShellLinkTarget.resolve(linkURL: link, bottleURL: fixture.bottle)
    #expect(target?.path(percentEncoded: false)
        == fixture.bottle.appending(path: "drive_c/Program Files (x86)/Steam/steam.exe").path(percentEncoded: false))
}

@Test func shellLinkWithoutLinkInfoHasNoTarget() throws {
    let fixture = try LinkFixture()
    defer { fixture.cleanup() }
    var data = Data()
    data.append(contentsOf: withUnsafeBytes(of: UInt32(0x4C).littleEndian) { Array($0) })
    data.append(contentsOf: [UInt8](repeating: 0, count: 0x4C - 4))
    let link = try fixture.write(data)

    #expect(ShellLinkTarget.resolve(linkURL: link, bottleURL: fixture.bottle) == nil)
}
