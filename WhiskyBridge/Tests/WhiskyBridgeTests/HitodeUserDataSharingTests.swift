//
//  HitodeUserDataSharingTests.swift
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
import WhiskyBridgeProtocol
import WhiskyCore

@Suite("Hitode user data sharing")
struct HitodeUserDataSharingTests {
    private let fileManager = FileManager.default

    private func makeTempDir(_ prefix: String = "hitode-share") throws -> URL {
        let dir = fileManager.temporaryDirectory.appendingPathComponent(
            "\(prefix)-\(UUID().uuidString)",
            isDirectory: true
        )
        try fileManager.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func writeFile(_ url: URL, contents: String = "data", modified: Date? = nil) throws {
        try fileManager.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(contents.utf8).write(to: url)
        if let modified {
            try fileManager.setAttributes([.modificationDate: modified], ofItemAtPath: url.path)
        }
    }

    private func isSymlink(_ url: URL) -> Bool {
        (try? fileManager.attributesOfItem(atPath: url.path)[.type] as? FileAttributeType) == .typeSymbolicLink
    }

    private func isDirectory(_ url: URL) -> Bool {
        (try? fileManager.attributesOfItem(atPath: url.path)[.type] as? FileAttributeType) == .typeDirectory
    }

    private func symlinkDest(_ url: URL) throws -> String {
        try fileManager.destinationOfSymbolicLink(atPath: url.path)
    }

    @Test func freshBottleEnableCreatesRelativeSymlinksAndIsIdempotent() throws {
        let bottle = try makeTempDir()
        defer { try? fileManager.removeItem(at: bottle) }

        let outcome = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")
        #expect(outcome == .enabled(backupPath: nil))

        let hitodeDriveC = bottle.appendingPathComponent("AdvRun Data/wine/drive_c")
        let playerLink = hitodeDriveC.appendingPathComponent("users/Player")
        let publicLink = hitodeDriveC.appendingPathComponent("users/Public")
        let programDataLink = hitodeDriveC.appendingPathComponent("ProgramData")

        #expect(try symlinkDest(playerLink) == "../../../../drive_c/users/alice")
        #expect(try symlinkDest(publicLink) == "../../../../drive_c/users/Public")
        #expect(try symlinkDest(programDataLink) == "../../../drive_c/ProgramData")

        // AppData roots are pre-created on the Wine side, while Documents is left for Wine.
        #expect(isDirectory(bottle.appendingPathComponent("drive_c/users/alice/AppData/Roaming")))
        #expect(isDirectory(bottle.appendingPathComponent("drive_c/users/alice/AppData/Local")))
        #expect(isDirectory(bottle.appendingPathComponent("drive_c/users/alice/AppData/LocalLow")))
        #expect(!fileManager.fileExists(atPath: bottle.appendingPathComponent("drive_c/users/alice/Documents").path))

        // Writing through Hitode symlink lands in Wine prefix.
        try writeFile(playerLink.appendingPathComponent("AppData/Roaming/Game/save.dat"), contents: "hello")
        let wineSave = try String(
            contentsOf: bottle.appendingPathComponent("drive_c/users/alice/AppData/Roaming/Game/save.dat"),
            encoding: .utf8
        )
        #expect(wineSave == "hello")

        // Second enable is idempotent.
        let second = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")
        #expect(second == .alreadyLinked)
    }

    @Test func wineOnlyDataAutoLinksAndIgnoresHitodeSkeletonNoise() throws {
        let bottle = try makeTempDir()
        defer { try? fileManager.removeItem(at: bottle) }

        try writeFile(
            bottle.appendingPathComponent("drive_c/users/alice/AppData/Roaming/VisualNovel/save01.sav"),
            contents: "wine-save"
        )
        // Populate Hitode prefix with noise/system files only.
        let hitodeDriveC = bottle.appendingPathComponent("AdvRun Data/wine/drive_c")
        try writeFile(hitodeDriveC.appendingPathComponent("users/Player/desktop.ini"), contents: "ini")
        try writeFile(hitodeDriveC.appendingPathComponent("users/Player/Temp/scratch.dat"), contents: "tmp")
        try writeFile(hitodeDriveC.appendingPathComponent("users/Player/AppData/Local/Temp/x.bin"), contents: "tmp")
        try writeFile(
            hitodeDriveC.appendingPathComponent("users/Player/AppData/Roaming/Microsoft/foo.bin"),
            contents: "ms"
        )
        try writeFile(hitodeDriveC.appendingPathComponent("ProgramData/Microsoft/Windows/stub.bin"), contents: "ms")
        try writeFile(hitodeDriveC.appendingPathComponent("users/Player/AppData/Roaming/game.log"), contents: "log")

        let outcome = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")
        #expect(outcome == .enabled(backupPath: nil))
        #expect(isSymlink(hitodeDriveC.appendingPathComponent("users/Player")))
        let readViaHitode = try String(
            contentsOf: hitodeDriveC.appendingPathComponent("users/Player/AppData/Roaming/VisualNovel/save01.sav"),
            encoding: .utf8
        )
        #expect(readViaHitode == "wine-save")
    }

    @Test func hitodeOnlyDataAutoMigratesAndPreservesWineHostSymlinksAndProgramDataSystemDirs() throws {
        let root = try makeTempDir()
        defer { try? fileManager.removeItem(at: root) }
        let bottle = root.appendingPathComponent("Bottle", isDirectory: true)
        let hostDocs = root.appendingPathComponent("HostDocuments", isDirectory: true)
        try fileManager.createDirectory(at: bottle, withIntermediateDirectories: true)
        try writeFile(hostDocs.appendingPathComponent("personal.txt"), contents: "host-file")

        // Wine side has empty profile + host-linked Documents + ProgramData/Microsoft system dir.
        let wineProfile = bottle.appendingPathComponent("drive_c/users/alice")
        try fileManager.createDirectory(
            at: wineProfile.appendingPathComponent("AppData/Roaming"),
            withIntermediateDirectories: true
        )
        try fileManager.createSymbolicLink(
            atPath: wineProfile.appendingPathComponent("Documents").path,
            withDestinationPath: hostDocs.path
        )
        try writeFile(
            bottle.appendingPathComponent("drive_c/ProgramData/Microsoft/Windows/system.dat"),
            contents: "wine-ms"
        )

        // Hitode side has real saves in AppData and ProgramData, plus an empty Documents skeleton.
        let hitodeDriveC = bottle.appendingPathComponent("AdvRun Data/wine/drive_c")
        try writeFile(
            hitodeDriveC.appendingPathComponent("users/Player/AppData/Roaming/HitodeGame/slot1.sav"),
            contents: "hitode-save"
        )
        try fileManager.createDirectory(
            at: hitodeDriveC.appendingPathComponent("users/Player/Documents"),
            withIntermediateDirectories: true
        )
        try writeFile(
            hitodeDriveC.appendingPathComponent("ProgramData/HitodeGame/global.sav"),
            contents: "hitode-global"
        )
        try writeFile(
            hitodeDriveC.appendingPathComponent("ProgramData/Microsoft/Windows/system.dat"),
            contents: "hitode-ms"
        )

        let outcome = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")
        #expect(outcome == .enabled(backupPath: nil))

        // Hitode save is now in Wine profile and reachable from Hitode symlink.
        #expect(try String(
            contentsOf: wineProfile.appendingPathComponent("AppData/Roaming/HitodeGame/slot1.sav"),
            encoding: .utf8
        ) == "hitode-save")
        #expect(isSymlink(hitodeDriveC.appendingPathComponent("users/Player")))

        // Wine's host-linked Documents symlink was preserved because Hitode's Documents was empty!
        #expect(isSymlink(wineProfile.appendingPathComponent("Documents")))
        #expect(try symlinkDest(wineProfile.appendingPathComponent("Documents")) == hostDocs.path)
        #expect(try String(contentsOf: hostDocs.appendingPathComponent("personal.txt"), encoding: .utf8) == "host-file")

        // ProgramData adopted Hitode's game folder while keeping Wine's Microsoft system dir.
        #expect(try String(
            contentsOf: bottle.appendingPathComponent("drive_c/ProgramData/HitodeGame/global.sav"),
            encoding: .utf8
        ) == "hitode-global")
        #expect(try String(
            contentsOf: bottle.appendingPathComponent("drive_c/ProgramData/Microsoft/Windows/system.dat"),
            encoding: .utf8
        ) == "wine-ms")
    }

    @Test func bothSidesConflictDoesNotMutateAndSupportsKeepWineAndKeepHitodeWithBackups() throws {
        // 1. Test Keep Wine
        let bottleWine = try makeTempDir("conflict-wine")
        defer { try? fileManager.removeItem(at: bottleWine) }
        let tWine = Date(timeIntervalSince1970: 1_700_000_100)
        let tHitode = Date(timeIntervalSince1970: 1_700_000_200)

        try writeFile(
            bottleWine.appendingPathComponent("drive_c/users/alice/AppData/Roaming/GameA/save.dat"),
            contents: "wine-v1",
            modified: tWine
        )
        try writeFile(
            bottleWine.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player/AppData/Roaming/GameA/save.dat"),
            contents: "hitode-v2",
            modified: tHitode
        )

        let conflict = try HitodeUserDataSharing.enable(bottleURL: bottleWine, unixUserName: "alice")
        guard case let .conflict(summary) = conflict else {
            Issue.record("Expected conflict, got \(conflict)")
            return
        }
        #expect(summary.wineFileCount == 1)
        #expect(summary.hitodeFileCount == 1)
        #expect(summary.wineLatestModified == 1_700_000_100)
        #expect(summary.hitodeLatestModified == 1_700_000_200)
        #expect(summary.wineSamples == ["AppData/Roaming/GameA/save.dat"])
        #expect(summary.hitodeSamples == ["AppData/Roaming/GameA/save.dat"])
        #expect(!summary.wineDocumentsHostLinked)
        // Nothing mutated on conflict dry-run.
        #expect(!isSymlink(bottleWine.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player")))

        let keptWine = try HitodeUserDataSharing.enable(
            bottleURL: bottleWine,
            resolution: .keepWine,
            unixUserName: "alice"
        )
        guard case let .enabled(wineBackup?) = keptWine else {
            Issue.record("Expected enabled with backup, got \(keptWine)")
            return
        }
        #expect(isSymlink(bottleWine.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player")))
        #expect(try String(
            contentsOf: bottleWine
                .appendingPathComponent("AdvRun Data/wine/drive_c/users/Player/AppData/Roaming/GameA/save.dat"),
            encoding: .utf8
        ) == "wine-v1")
        // Hitode's displaced data was backed up.
        #expect(try String(
            contentsOf: wineBackup.appendingPathComponent("hitode/users/alice/AppData/Roaming/GameA/save.dat"),
            encoding: .utf8
        ) == "hitode-v2")

        // 2. Test Keep Hitode
        let bottleHitode = try makeTempDir("conflict-hitode")
        defer { try? fileManager.removeItem(at: bottleHitode) }
        try writeFile(
            bottleHitode.appendingPathComponent("drive_c/users/alice/AppData/Roaming/GameA/save.dat"),
            contents: "wine-old"
        )
        try writeFile(
            bottleHitode.appendingPathComponent("drive_c/ProgramData/Microsoft/keep.bin"),
            contents: "wine-system"
        )
        try writeFile(
            bottleHitode.appendingPathComponent("drive_c/ProgramData/WineGame/old.sav"),
            contents: "wine-pd"
        )
        try writeFile(
            bottleHitode.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player/AppData/Roaming/GameA/save.dat"),
            contents: "hitode-new"
        )
        try writeFile(
            bottleHitode.appendingPathComponent("AdvRun Data/wine/drive_c/ProgramData/HitodeGame/new.sav"),
            contents: "hitode-pd"
        )

        let keptHitode = try HitodeUserDataSharing.enable(
            bottleURL: bottleHitode,
            resolution: .keepHitode,
            unixUserName: "alice"
        )
        guard case let .enabled(hitodeBackup?) = keptHitode else {
            Issue.record("Expected enabled with backup, got \(keptHitode)")
            return
        }
        #expect(try String(
            contentsOf: bottleHitode.appendingPathComponent("drive_c/users/alice/AppData/Roaming/GameA/save.dat"),
            encoding: .utf8
        ) == "hitode-new")
        #expect(try String(
            contentsOf: bottleHitode.appendingPathComponent("drive_c/ProgramData/Microsoft/keep.bin"),
            encoding: .utf8
        ) == "wine-system")
        #expect(try String(
            contentsOf: bottleHitode.appendingPathComponent("drive_c/ProgramData/HitodeGame/new.sav"),
            encoding: .utf8
        ) == "hitode-pd")
        #expect(!fileManager
            .fileExists(atPath: bottleHitode.appendingPathComponent("drive_c/ProgramData/WineGame/old.sav").path))
        // Wine's displaced profile & ProgramData were backed up.
        #expect(try String(
            contentsOf: hitodeBackup.appendingPathComponent("wine/users/alice/AppData/Roaming/GameA/save.dat"),
            encoding: .utf8
        ) == "wine-old")
        #expect(try String(
            contentsOf: hitodeBackup.appendingPathComponent("wine/ProgramData/WineGame/old.sav"),
            encoding: .utf8
        ) == "wine-pd")
    }

    @Test func hostLinkedWineDocumentsCollisionTriggersConflictWithoutTouchingHostFolder() throws {
        let root = try makeTempDir("host-docs")
        defer { try? fileManager.removeItem(at: root) }
        let bottle = root.appendingPathComponent("Bottle", isDirectory: true)
        let hostDocs = root.appendingPathComponent("HostDocs", isDirectory: true)
        try writeFile(hostDocs.appendingPathComponent("taxes.pdf"), contents: "private-host")

        let wineProfile = bottle.appendingPathComponent("drive_c/users/alice")
        try fileManager.createDirectory(at: wineProfile, withIntermediateDirectories: true)
        try fileManager.createSymbolicLink(
            atPath: wineProfile.appendingPathComponent("Documents").path,
            withDestinationPath: hostDocs.path
        )

        // Hitode saved a game inside Documents while Wine has 0 in-bottle files.
        try writeFile(
            bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player/Documents/VN/save.dat"),
            contents: "hitode-doc-save"
        )

        let outcome = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")
        guard case let .conflict(summary) = outcome else {
            Issue.record("Expected conflict due to host-linked Documents, got \(outcome)")
            return
        }
        #expect(summary.wineFileCount == 0)
        #expect(summary.hitodeFileCount == 1)
        #expect(summary.wineDocumentsHostLinked)

        // Resolving with keepHitode backs up Wine's profile symlink and never touches HostDocs.
        let resolved = try HitodeUserDataSharing.enable(
            bottleURL: bottle,
            resolution: .keepHitode,
            unixUserName: "alice"
        )
        guard case let .enabled(backup?) = resolved else {
            Issue.record("Expected enabled with backup, got \(resolved)")
            return
        }
        #expect(isSymlink(backup.appendingPathComponent("wine/users/alice/Documents")))
        #expect(try String(contentsOf: hostDocs.appendingPathComponent("taxes.pdf"), encoding: .utf8) == "private-host")
        #expect(try String(
            contentsOf: wineProfile.appendingPathComponent("Documents/VN/save.dat"),
            encoding: .utf8
        ) == "hitode-doc-save")
    }

    @Test func disableMaterializesIndependentCopyAndNeverCopiesExternalSymlinkTargets() throws {
        let root = try makeTempDir("disable-test")
        defer { try? fileManager.removeItem(at: root) }
        let bottle = root.appendingPathComponent("Bottle", isDirectory: true)
        let hostDocs = root.appendingPathComponent("HostDocs", isDirectory: true)
        try writeFile(hostDocs.appendingPathComponent("secret.txt"), contents: "must-not-copy")

        let wineProfile = bottle.appendingPathComponent("drive_c/users/alice")
        try writeFile(wineProfile.appendingPathComponent("AppData/Roaming/Game/save.dat"), contents: "shared-save")
        try fileManager.createSymbolicLink(
            atPath: wineProfile.appendingPathComponent("Documents").path,
            withDestinationPath: hostDocs.path
        )
        try fileManager.createSymbolicLink(
            atPath: wineProfile.appendingPathComponent("My Documents").path,
            withDestinationPath: "Documents"
        )

        _ = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")
        try HitodeUserDataSharing.disable(bottleURL: bottle, unixUserName: "alice")

        let hitodeProfile = bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player")
        #expect(isDirectory(hitodeProfile))
        #expect(!isSymlink(hitodeProfile))
        #expect(try String(
            contentsOf: hitodeProfile.appendingPathComponent("AppData/Roaming/Game/save.dat"),
            encoding: .utf8
        ) == "shared-save")

        // Host symlink became an empty real directory, NOT a copy of HostDocs and NOT a host symlink.
        let hitodeDocs = hitodeProfile.appendingPathComponent("Documents")
        #expect(isDirectory(hitodeDocs))
        #expect(!isSymlink(hitodeDocs))
        #expect(!fileManager.fileExists(atPath: hitodeDocs.appendingPathComponent("secret.txt").path))
        // Internal relative symlink was preserved.
        #expect(isSymlink(hitodeProfile.appendingPathComponent("My Documents")))
        #expect(try symlinkDest(hitodeProfile.appendingPathComponent("My Documents")) == "Documents")

        // Mutations are now independent.
        try writeFile(
            hitodeProfile.appendingPathComponent("AppData/Roaming/Game/save.dat"),
            contents: "hitode-diverged"
        )
        #expect(try String(
            contentsOf: wineProfile.appendingPathComponent("AppData/Roaming/Game/save.dat"),
            encoding: .utf8
        ) == "shared-save")
    }

    @Test func ensureLinkedBeforeLaunchSelfHealsDeletedPrefixAndProtectsUnexpectedData() throws {
        let bottle = try makeTempDir("self-heal")
        defer { try? fileManager.removeItem(at: bottle) }

        try writeFile(bottle.appendingPathComponent("drive_c/users/alice/AppData/Roaming/G/s.dat"), contents: "wine")
        _ = try HitodeUserDataSharing.enable(bottleURL: bottle, unixUserName: "alice")

        // Delete Hitode prefix entirely -> self-healing restores all 3 symlinks.
        try fileManager.removeItem(at: bottle.appendingPathComponent("AdvRun Data/wine"))
        let healed = HitodeUserDataSharing.ensureLinkedBeforeLaunch(bottleURL: bottle, unixUserName: "alice")
        #expect(healed)
        #expect(isSymlink(bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player")))
        #expect(isSymlink(bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Public")))
        #expect(isSymlink(bottle.appendingPathComponent("AdvRun Data/wine/drive_c/ProgramData")))

        // Replace Player symlink with a real directory holding unexpected user saves -> must NOT overwrite!
        let player = bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player")
        try fileManager.removeItem(at: player)
        try writeFile(player.appendingPathComponent("AppData/Roaming/NewGame/save.dat"), contents: "precious")

        let guarded = HitodeUserDataSharing.ensureLinkedBeforeLaunch(bottleURL: bottle, unixUserName: "alice")
        #expect(!guarded)
        #expect(isDirectory(player))
        #expect(try String(
            contentsOf: player.appendingPathComponent("AppData/Roaming/NewGame/save.dat"),
            encoding: .utf8
        ) == "precious")
    }

    @Test func detectWineUserNameResolvesCrossOverSymlinksToRealDirectory() throws {
        let bottle = try makeTempDir("detect-user")
        defer { try? fileManager.removeItem(at: bottle) }

        let users = bottle.appendingPathComponent("drive_c/users", isDirectory: true)
        try fileManager.createDirectory(
            at: users.appendingPathComponent("crossover"),
            withIntermediateDirectories: true
        )
        try fileManager.createSymbolicLink(
            atPath: users.appendingPathComponent("alice").path,
            withDestinationPath: "crossover"
        )

        #expect(HitodeUserDataSharing.detectWineUserName(bottleURL: bottle, unixUserName: "alice") == "crossover")
    }

    @Test @MainActor func applicationServiceRPCConflictResolutionAndProgramSettingsFlag() async throws {
        guard AdvRunPlatform.isSupported else { return }
        let bottle = try makeTempDir("rpc-share")
        defer { try? fileManager.removeItem(at: bottle) }

        let wineUser = NSUserName()
        try writeFile(
            bottle.appendingPathComponent("drive_c/users/\(wineUser)/AppData/Roaming/Game/save.dat"),
            contents: "wine-save"
        )
        try writeFile(
            bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player/AppData/Roaming/Game/save.dat"),
            contents: "hitode-save"
        )
        let exe = bottle.appendingPathComponent("drive_c/Game/game.exe")
        try writeFile(exe, contents: "MZ")

        let workspace = ApplicationWorkspace(containers: [bottle])
        let service = ApplicationService(workspace: workspace)

        // 1. Calling configuration.setHitodeUserDataSharing without resolution returns conflict and leaves setting off.
        let conflictReply = try await service.call("configuration.setHitodeUserDataSharing", params: [
            "container": .string(bottle.path),
            "enabled": .bool(true)
        ])
        #expect(conflictReply.object?["status"] == .string("conflict"))
        #expect(conflictReply.object?["conflict"]?.object?["wineFileCount"] == .integer(1))
        #expect(conflictReply.object?["conflict"]?.object?["hitodeFileCount"] == .integer(1))

        let configBefore = try await service.call("configuration.read", params: ["container": .string(bottle.path)])
        #expect(configBefore.object?["shareHitodeUserData"] == .bool(false))

        // 2. Direct configuration.set rejects unresolved conflict with confirmation_required.
        do {
            _ = try await service.call("configuration.set", params: [
                "container": .string(bottle.path),
                "field": .string("shareHitodeUserData"),
                "value": .bool(true)
            ])
            Issue.record("Expected confirmation_required failure")
        } catch let failure as BridgeFailure {
            #expect(failure.code == "confirmation_required")
        }

        // 3. Resolving conflict with keepWine applies links, backs up Hitode, and flips setting on.
        let appliedReply = try await service.call("configuration.setHitodeUserDataSharing", params: [
            "container": .string(bottle.path),
            "enabled": .bool(true),
            "resolution": .string("keepWine")
        ])
        #expect(appliedReply.object?["status"] == .string("applied"))
        #expect(appliedReply.object?["enabled"] == .bool(true))
        #expect(appliedReply.object?["backupPath"]?.string != nil)
        #expect(appliedReply.object?["values"]?.object?["shareHitodeUserData"] == .bool(true))

        // 4. programs.settings.read reports shareHitodeUserData == true.
        let progSettings = try await service.call("programs.settings.read", params: [
            "container": .string(bottle.path),
            "executable": .string(exe.path)
        ])
        #expect(progSettings.object?["shareHitodeUserData"] == .bool(true))

        // 5. Disabling materializes independent copy and flips setting off.
        let disabledReply = try await service.call("configuration.setHitodeUserDataSharing", params: [
            "container": .string(bottle.path),
            "enabled": .bool(false)
        ])
        #expect(disabledReply.object?["status"] == .string("applied"))
        #expect(disabledReply.object?["enabled"] == .bool(false))
        #expect(disabledReply.object?["values"]?.object?["shareHitodeUserData"] == .bool(false))
        #expect(isDirectory(bottle.appendingPathComponent("AdvRun Data/wine/drive_c/users/Player")))
    }
}
