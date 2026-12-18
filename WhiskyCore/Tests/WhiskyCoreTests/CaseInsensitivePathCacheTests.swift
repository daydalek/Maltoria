import Foundation
import Testing
@testable import WhiskyCore

struct CaseInsensitivePathCacheTests {
    @Test func seesNewMixedCaseLogDirectoryAfterInventoryChanges() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }
        let first = Date(timeIntervalSince1970: 1_700_000_000)
        try fm.setAttributes([.modificationDate: first], ofItemAtPath: root.path)
        let missing = CaseInsensitivePath.resolve(base: root, components: ["logs"], forceDirectoryLookup: true)
        #expect(!fm.fileExists(atPath: missing.path))
        let actual = root.appendingPathComponent("LoGs", isDirectory: true)
        try fm.createDirectory(at: actual, withIntermediateDirectories: false)
        try fm.setAttributes([.modificationDate: first.addingTimeInterval(10)], ofItemAtPath: root.path)
        let found = CaseInsensitivePath.resolve(base: root, components: ["logs"], forceDirectoryLookup: true)
        #expect(found.lastPathComponent == "LoGs")
        #expect(fm.fileExists(atPath: found.path))
    }
}
