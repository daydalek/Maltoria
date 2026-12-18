// SPDX-License-Identifier: GPL-3.0-or-later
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
