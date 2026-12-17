//
//  InstalledClientRegistrationTests.swift
//  WhiskyBridgeTests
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
@testable import WhiskyApplication
import WhiskyCore

private struct ClientFixture {
    let root: URL

    var container: URL {
        root.appending(path: "Bottle")
    }

    init() throws {
        root = FileManager.default.temporaryDirectory
            .appending(path: "installed_client_\(UUID().uuidString)")
        try FileManager.default.createDirectory(
            at: container.appending(path: "drive_c"), withIntermediateDirectories: true
        )
        try PropertyListSerialization.data(
            fromPropertyList: ["info": ["name": "Test", "pins": [], "blocklist": []]],
            format: .xml, options: 0
        ).write(to: container.appending(path: "Metadata.plist"))
    }

    func executable(_ relativePath: String) throws -> URL {
        let url = container.appending(path: "drive_c").appending(path: relativePath)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try Data("MZ".utf8).write(to: url)
        return url
    }

    func shortcut(_ relativePath: String, target: String) throws -> URL {
        let url = container.appending(path: "drive_c").appending(path: relativePath)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try makeLink(target: target).write(to: url)
        return url
    }

    func pins() async throws -> [ContainerProgram] {
        try await ConfigurationFile(
            url: container.appending(path: "Metadata.plist"), locking: HostFileLock()
        ).pinnedPrograms()
    }

    func cleanup() {
        try? FileManager.default.removeItem(at: root)
    }
}

private func makeLink(target: String) -> Data {
    var data = Data()
    func append(_ value: UInt32) {
        data.append(contentsOf: withUnsafeBytes(of: value.littleEndian) { Array($0) })
    }
    append(0x4C)
    data.append(contentsOf: [UInt8](repeating: 0, count: 16))
    append(0x02)
    data.append(contentsOf: [UInt8](repeating: 0, count: 0x4C - 24))
    let path = Data(target.utf8) + Data([0])
    append(UInt32(0x1C + path.count))
    append(0x1C)
    append(0x01)
    append(0)
    append(0x1C)
    append(0)
    append(0)
    data.append(path)
    return data
}

@Test func installedHikariClientIsPinnedFromItsShortcut() async throws {
    let fixture = try ClientFixture()
    defer { fixture.cleanup() }
    let snapshot = InstalledClientRegistration.snapshot(container: fixture.container)
    let target = try fixture.executable(
        "Program Files/HIKARI FIELD CLIENT/HIKARI FIELD CLIENT.exe"
    )
    _ = try fixture.executable(
        "Program Files/HIKARI FIELD CLIENT/Uninstall HIKARI FIELD CLIENT.exe"
    )
    _ = try fixture.shortcut(
        "users/Public/Desktop/HIKARI FIELD CLIENT.lnk",
        target: #"C:\Program Files\HIKARI FIELD CLIENT\HIKARI FIELD CLIENT.exe"#
    )
    let installer = try fixture.executable("downloads/HIKARI-FIELD-CLIENT-Setup-1.2.0.exe")

    let clients = try await InstalledClientRegistration.registerClients(
        container: fixture.container, installer: installer, snapshot: snapshot
    )

    #expect(clients == [.init(
        path: target.standardizedFileURL.path,
        name: "Hikari Field Client"
    )])
    let pins = try await fixture.pins()
    #expect(pins.count == 1)
    #expect(pins[0].client)
    let entry = pins[0].entry(in: fixture.container)
    #expect(entry.isLauncher)
    #expect(entry.launcher == .hikariField)
}

@Test func anySelectedExecutableCanBeMarkedAsAClient() async throws {
    let fixture = try ClientFixture()
    defer { fixture.cleanup() }
    let client = try fixture.executable("Program Files/My Client/MyClient.exe")
    let snapshot = InstalledClientRegistration.snapshot(container: fixture.container)

    let clients = try await InstalledClientRegistration.registerClients(
        container: fixture.container, installer: client, snapshot: snapshot
    )

    #expect(clients == [.init(
        path: client.standardizedFileURL.path,
        name: "MyClient"
    )])
    let pins = try await fixture.pins()
    #expect(pins.count == 1)
    #expect(pins[0].client)
    let entry = pins[0].entry(in: fixture.container)
    #expect(entry.isLauncher)
    #expect(entry.launcher == nil)
    #expect(entry.userClient)
}

@Test func newlyInstalledClientExecutableIsRegisteredWithoutAShortcut() async throws {
    let fixture = try ClientFixture()
    defer { fixture.cleanup() }
    let snapshot = InstalledClientRegistration.snapshot(container: fixture.container)
    let target = try fixture.executable("Program Files/New Client/NewClient.exe")
    _ = try fixture.executable("Program Files/New Client/Uninstall New Client.exe")
    _ = try fixture.executable("Program Files/New Client/resources/elevate.exe")
    let installer = try fixture.executable("downloads/NewClient-Setup.exe")

    let clients = try await InstalledClientRegistration.registerClients(
        container: fixture.container, installer: installer, snapshot: snapshot
    )

    #expect(clients == [.init(
        path: target.standardizedFileURL.path,
        name: "NewClient"
    )])
}
