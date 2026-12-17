//
//  LinuxLegacyDataImportTests.swift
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
@testable import WhiskyApplication

struct LinuxLegacyDataImportTests {
    private let manager = FileManager.default

    private func roots(in parent: URL) -> (legacy: LinuxLegacyDataImport.Roots, current: LinuxLegacyDataImport.Roots) {
        (
            legacy: .init(
                config: parent.appendingPathComponent("config/whisky"),
                data: parent.appendingPathComponent("share/whisky"),
                state: parent.appendingPathComponent("state/whisky")
            ),
            current: .init(
                config: parent.appendingPathComponent("config/maltoria"),
                data: parent.appendingPathComponent("share/maltoria"),
                state: parent.appendingPathComponent("state/maltoria")
            )
        )
    }

    private func write(_ text: String, to url: URL) throws {
        try manager.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(text.utf8).write(to: url)
    }

    private func plist(_ object: [String: Any]) throws -> Data {
        try PropertyListSerialization.data(fromPropertyList: object, format: .xml, options: 0)
    }

    @Test func copiesMissingDataAndLeavesOriginalAndExistingDestinationAlone() throws {
        let parent = manager.temporaryDirectory.appendingPathComponent("maltoria-import-\(UUID().uuidString)")
        defer { try? manager.removeItem(at: parent) }
        let pair = roots(in: parent)
        try manager.createDirectory(at: pair.legacy.config, withIntermediateDirectories: true)
        try manager.createDirectory(at: pair.current.config, withIntermediateDirectories: true)
        let legacyBottle = pair.legacy.data.appendingPathComponent("Bottles/Game")
        try write("save", to: legacyBottle.appendingPathComponent("save.dat"))
        try write("old-runtime", to: pair.legacy.data.appendingPathComponent("runtime/wine/current/wine"))
        try write("log", to: pair.legacy.state.appendingPathComponent("logs/run.log"))
        let outside = parent.appendingPathComponent("custom/Bottle")
        try write("outside", to: outside.appendingPathComponent("Metadata.plist"))
        let registry = [
            "paths": [
                legacyBottle.path,
                outside.path
            ],
            "future": "keep"
        ] as [String: Any]
        try plist(registry).write(to: pair.legacy.config.appendingPathComponent("BottleVM.plist"))
        try plist([
            "offlineMode": false,
            "defaultBottleLocation": pair.legacy.data.appendingPathComponent("Bottles").path,
            "futurePreference": "from-whisky"
        ]).write(to: pair.legacy.config.appendingPathComponent("preferences.plist"))
        let engineRegistry = try JSONSerialization.data(withJSONObject: [
            "version": 1,
            "engines": [["id": "ext", "name": "External", "path": legacyBottle.path]]
        ])
        try engineRegistry.write(to: pair.legacy.config.appendingPathComponent("Wine Engines.json"))
        try manager.createSymbolicLink(
            at: pair.legacy.data.appendingPathComponent("link"), withDestinationURL: outside
        )
        let keptBottle = pair.current.data.appendingPathComponent("Bottles/Kept")
        try write("newer", to: keptBottle.appendingPathComponent("save.dat"))
        try write("only-source", to: pair.legacy.data.appendingPathComponent("Bottles/Kept/only-source.dat"))
        try write("existing-log", to: pair.current.state.appendingPathComponent("logs/run.log"))
        try plist([
            "offlineMode": true,
            "gpui": "stay"
        ]).write(to: pair.current.config.appendingPathComponent("preferences.plist"))
        let sourceRegistry = try Data(contentsOf: pair.legacy.config.appendingPathComponent("BottleVM.plist"))

        let report = try LinuxLegacyDataImport.importData(legacy: pair.legacy, current: pair.current)
        #expect(report.sourcePresent)
        #expect(report.copied > 0)
        #expect(report.skipped > 0)
        #expect(try Data(contentsOf: pair.legacy.config.appendingPathComponent("BottleVM.plist")) == sourceRegistry)
        #expect(try String(contentsOf: legacyBottle.appendingPathComponent("save.dat"), encoding: .utf8) == "save")
        #expect(try String(
            contentsOf: pair.current.data.appendingPathComponent("Bottles/Game/save.dat"),
            encoding: .utf8
        ) == "save")
        #expect(try String(contentsOf: keptBottle.appendingPathComponent("save.dat"), encoding: .utf8) == "newer")
        #expect(!manager.fileExists(atPath: keptBottle.appendingPathComponent("only-source.dat").path))
        #expect(try String(
            contentsOf: pair.current.data.appendingPathComponent("runtime/wine/current/wine"),
            encoding: .utf8
        ) == "old-runtime")
        #expect(try String(contentsOf: pair.current.state.appendingPathComponent("logs/run.log"), encoding: .utf8) ==
            "existing-log")
        let link = pair.current.data.appendingPathComponent("link")
        #expect(try (link.resourceValues(forKeys: [.isSymbolicLinkKey])).isSymbolicLink == true)
        #expect(try String(contentsOf: link.appendingPathComponent("Metadata.plist"), encoding: .utf8) == "outside")

        let importedRegistry = try PropertyListSerialization.propertyList(
            from: Data(contentsOf: pair.current.config.appendingPathComponent("BottleVM.plist")), format: nil
        ) as? [String: Any]
        let paths = (importedRegistry?["paths"] as? [String])?.map { URL(string: $0)?.path ?? $0 }
        #expect(paths?.contains(pair.current.data.appendingPathComponent("Bottles/Game").path) == true)
        #expect(paths?.contains(outside.path) == true)
        #expect(importedRegistry?["future"] as? String == "keep")

        let preferences = try PropertyListSerialization.propertyList(
            from: Data(contentsOf: pair.current.config.appendingPathComponent("preferences.plist")), format: nil
        ) as? [String: Any]
        #expect(preferences?["offlineMode"] as? Bool == true)
        #expect(preferences?["gpui"] as? String == "stay")
        #expect(preferences?["futurePreference"] as? String == "from-whisky")
        #expect(preferences?["defaultBottleLocation"] as? String == pair.current.data.appendingPathComponent("Bottles")
            .path)

        let engines = try JSONSerialization.jsonObject(
            with: Data(contentsOf: pair.current.config.appendingPathComponent("Wine Engines.json"))
        ) as? [String: Any]
        let enginePath = ((engines?["engines"] as? [[String: Any]])?.first)?["path"] as? String
        #expect(enginePath == pair.current.data.appendingPathComponent("Bottles/Game").path)
        for name in ["preferences.plist", "BottleVM.plist", "Wine Engines.json"] {
            let document = pair.current.config.appendingPathComponent(name)
            #expect(manager.fileExists(atPath: document.appendingPathExtension("lock").path))
        }

        let again = try LinuxLegacyDataImport.importData(legacy: pair.legacy, current: pair.current)
        #expect(again.copied == 0)
        #expect(again.skipped > 0)
        #expect(try String(contentsOf: keptBottle.appendingPathComponent("save.dat"), encoding: .utf8) == "newer")
    }

    @Test func missingOriginalDirectoryDoesNotCreateMaltoriaDirectories() throws {
        let parent = manager.temporaryDirectory.appendingPathComponent("maltoria-import-\(UUID().uuidString)")
        defer { try? manager.removeItem(at: parent) }
        let pair = roots(in: parent)
        let report = try LinuxLegacyDataImport.importData(legacy: pair.legacy, current: pair.current)
        #expect(report == LinuxLegacyDataImport.Report())
        #expect(!manager.fileExists(atPath: pair.current.data.path))
    }

    @Test func refusesToImportADirectoryIntoItself() throws {
        let parent = manager.temporaryDirectory.appendingPathComponent("maltoria-import-\(UUID().uuidString)")
        defer { try? manager.removeItem(at: parent) }
        let pair = roots(in: parent)
        #expect(throws: (any Error).self) {
            try LinuxLegacyDataImport.importData(legacy: pair.legacy, current: pair.legacy)
        }
    }

    @Test func progressReportsBytesThatWillBeCopiedAndSkipsExistingFiles() throws {
        let parent = manager.temporaryDirectory.appendingPathComponent("maltoria-import-\(UUID().uuidString)")
        defer { try? manager.removeItem(at: parent) }
        let pair = roots(in: parent)
        let payload = Data(repeating: 0x61, count: 4_096)
        let source = pair.legacy.data.appendingPathComponent("Bottles/Game/save.dat")
        try manager.createDirectory(at: source.deletingLastPathComponent(), withIntermediateDirectories: true)
        try payload.write(to: source)
        let kept = pair.current.data.appendingPathComponent("Bottles/Kept/save.dat")
        try manager.createDirectory(at: kept.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("newer".utf8).write(to: kept)
        let box = ProgressBox()
        let report = try LinuxLegacyDataImport.importData(legacy: pair.legacy, current: pair.current) { snapshot in
            box.store(snapshot)
        }
        let last = box.latest()
        #expect(report.copied > 0)
        #expect(last?.bytesTotal == 4_096)
        #expect(last?.bytesDone == 4_096)
        #expect(last?.phase == "copying")
        #expect(try Data(contentsOf: pair.current.data.appendingPathComponent("Bottles/Game/save.dat")) == payload)
        #expect(try String(contentsOf: kept, encoding: .utf8) == "newer")
    }

    @Test func offerIsAskedOnlyWhileALegacyDirectoryExists() throws {
        let parent = manager.temporaryDirectory.appendingPathComponent("maltoria-offer-\(UUID().uuidString)")
        defer { try? manager.removeItem(at: parent) }
        let home = parent.appendingPathComponent("home")
        let config = parent.appendingPathComponent("config").path
        let data = parent.appendingPathComponent("data").path
        let state = parent.appendingPathComponent("state").path
        let environment = ["XDG_CONFIG_HOME": config, "XDG_DATA_HOME": data, "XDG_STATE_HOME": state]
        #expect(LinuxLegacyDataImport.shouldAsk(home: home, environment: environment) == false)
        try manager.createDirectory(
            at: URL(fileURLWithPath: data).appendingPathComponent("whisky/Bottles"),
            withIntermediateDirectories: true
        )
        #expect(LinuxLegacyDataImport.shouldAsk(home: home, environment: environment))
        try LinuxLegacyDataImport.recordOffer(declined: true, home: home, environment: environment)
        #expect(LinuxLegacyDataImport.shouldAsk(home: home, environment: environment) == false)
    }

    @Test func xdgRootsUseMaltoriaAndKeepWhiskyAsTheLegacyName() {
        let home = URL(fileURLWithPath: "/tmp/fixture-home")
        let environment = ["XDG_DATA_HOME": "/tmp/data", "XDG_CONFIG_HOME": "relative"]
        let pair = LinuxLegacyDataImport.roots(home: home, environment: environment)
        #expect(pair.current.data.path == "/tmp/data/maltoria")
        #expect(pair.legacy.data.path == "/tmp/data/whisky")
        #expect(pair.current.config.path == "/tmp/fixture-home/.config/maltoria")
        #expect(pair.legacy.state.path == "/tmp/fixture-home/.local/state/whisky")
    }
}

private final class ProgressBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value: LinuxLegacyDataImport.Progress?

    func store(_ value: LinuxLegacyDataImport.Progress) {
        lock.lock()
        self.value = value
        lock.unlock()
    }

    func latest() -> LinuxLegacyDataImport.Progress? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}
