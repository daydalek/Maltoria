//
//  SaveContextTests.swift
//  WhiskyBridge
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
import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore

@Test @MainActor func saveContextReadsRawBindingsWithoutHydrationOrRewriting() async throws {
    let fixture = try MetadataFixture()
    defer { fixture.remove() }
    let service = ApplicationService(workspace: fixture.workspace)
    let empty = try await service.call("library.saveContext", params: fixture.params)
    #expect(empty.object?["work"]?.object?["bindings"] == .object([:]))
    #expect(empty.object?["container_name"] == .string("Metadata Test"))
    let entry = try await fixture.workspace.entry(fixture.params)
    let path = LibraryStorageLayout.metadata(for: entry)
    try FileManager.default.createDirectory(at: path.deletingLastPathComponent(), withIntermediateDirectories: true)
    var record = GameMetadataRecord(defaultSource: .vndb)
    record.bindings = ["unknown.service": "00jA", "steam": "00017"]
    let data = try JSONEncoder().encode(record)
    try data.write(to: path)
    let response = try await service.call("library.saveContext", params: fixture.params)
    let work = try #require(response.object?["work"]?.object)
    #expect(work["bindings"] == .object(["unknown.service": .string("00jA"), "steam": .string("00017")]))
    #expect(work["launch_steam_app_id"] == .null)
    #expect(work["source"] == .string("pinned"))
    #expect(response.object?["executable"] == .string(fixture.executable.path))
    #expect(try Data(contentsOf: path) == data)
    #expect(response.object?["environment"] == nil && work["record"] == nil)
}

@Test @MainActor func saveContextSeparatesBackendVariantsAndRefusesUnreadableSettings() async throws {
    let fixture = try MetadataFixture()
    defer { fixture.remove() }
    let service = ApplicationService(workspace: fixture.workspace)
    func query() async throws -> [String: JSONValue] {
        let reply = try await service.call("library.saveContext", params: fixture.params)
        return try #require(reply.object)
    }
    let url = ProgramStorageLayout.locations(for: fixture.executable, containerURL: fixture.bottle).identity
    try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    func settings(_ values: [String: Any]) throws {
        try PropertyListSerialization.data(fromPropertyList: values, format: .binary, options: 0).write(to: url)
    }
    try settings(["executionBackend": "native", "nativeEngineID": "ons"])
    #expect(try await query()["backend"] == .string("native:ons"))
    #expect(try await query()["active_prefix"] == .null)
    try settings(["executionBackend": "adv-run"])
    #expect(try await query()["backend"] == .string("adv-run"))
    let file = fixture.bottle.appendingPathComponent("Metadata.plist")
    var bottle = try #require(
        PropertyListSerialization.propertyList(from: Data(contentsOf: file), format: nil) as? [String: Any]
    )
    bottle["wineConfig"] = ["shareHitodeUserData": true]
    try PropertyListSerialization.data(fromPropertyList: bottle, format: .xml, options: 0).write(to: file)
    #expect(try await query()["backend"] == .string("adv-run-shared"))
    let custom = fixture.root.appendingPathComponent("custom-prefix")
    try settings(["executionBackend": "adv-run", "advRunSettings": ["dataDirectory": custom.path]])
    let hitode = try await query()
    #expect(hitode["backend"] == .string("adv-run-custom"))
    #expect(hitode["scope_path"] == .string(custom.path))
    #expect(hitode["active_prefix"] == .string(custom.deletingLastPathComponent().appendingPathComponent("wine").path))
    #expect(hitode["profile_user"] == .string("Player"))
    #expect(!FileManager.default.fileExists(atPath: custom.path))
    for invalid: Any in [42, "", "  ", "a\0b", String(repeating: "x", count: 4_097)] as [Any] {
        try settings(["executionBackend": "adv-run", "advRunSettings": ["dataDirectory": invalid]])
        let reply = await service.respond(.init(id: "invalid", method: "library.saveContext", params: fixture.params))
        #expect(reply.error?.code == "invalid_settings")
    }
    try Data("not a property list".utf8).write(to: url)
    await #expect(throws: (any Error).self) { try await query() }
    let offline = fixture.root.appendingPathComponent("offline")
    try FileManager.default.moveItem(at: fixture.bottle, to: offline)
    await #expect(throws: (any Error).self) { try await query() }
}
