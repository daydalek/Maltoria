//
//  SaveLaunchLease.swift
//  WhiskyApplication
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
#if os(macOS)
import Darwin
#elseif os(Linux)
import Glibc
#endif
import Synchronization
import WhiskyBridgeProtocol
import WhiskyCore

/// Shared across helper processes and the Rust restore worker. Lock the directory
/// inode itself; neither a launch nor a denied restore creates a lock file.
public final class SaveLaunchLease: Sendable {
    private let coordination: ContainerSaveCoordination

    public init(container: URL) throws {
        do {
            coordination = try ContainerSaveCoordination(container: container)
        } catch ContainerSaveCoordination.Failure.recoveryPending {
            throw BridgeFailure("recovery_pending", "Recover the interrupted save restore before launching")
        } catch ContainerSaveCoordination.Failure.archiveRemovalPending {
            throw BridgeFailure("archive_removal_pending", "Review the interrupted game removal before launching")
        } catch ContainerSaveCoordination.Failure.busy {
            throw BridgeFailure("container_busy", "A save restore is in progress", retryable: true)
        } catch {
            throw BridgeFailure("container_unavailable", "Cannot open save coordination scope")
        }
    }

    /// Resolve paths on the host rather than trusting a client's "private" flag.
    /// AppData, a shared install tree and unclassified paths use the prefix fence.
    static func independentTargets(_ paths: [URL], game: LibraryEntry, entries: [LibraryEntry], container: URL) -> Bool {
        guard !paths.isEmpty, let dir = game.gameDirectoryURL else { return false }
        let root = dir.resolvingSymlinksInPath().standardizedFileURL.path
        let bottle = container.resolvingSymlinksInPath().standardizedFileURL.path
        guard root != "/", root != bottle, !bottle.hasPrefix(root + "/"),
              !["drive_c", "drive_c/users", "drive_c/windows", "drive_c/program files",
                "drive_c/program files (x86)"].contains(where: { root.lowercased() == bottle.lowercased() + "/" + $0 }),
              paths.allSatisfy({ $0.resolvingSymlinksInPath().standardizedFileURL.path.hasPrefix(root + "/") }) else {
            return false
        }
        return !entries.contains { other in
            guard other.id != game.id, let ownDir = other.gameDirectoryURL else { return false }
            let otherRoot = ownDir.resolvingSymlinksInPath().standardizedFileURL.path
            return otherRoot == root || otherRoot.hasPrefix(root + "/") || root.hasPrefix(otherRoot + "/")
        }
    }

    /// Wine cannot observe Hitode. Only the supported managed distribution
    /// promises the game and its runtime are in the same host process. Scope
    /// native/Hitode checks to the targeted entry or container prefix so
    /// unrelated folder entries, external custom roots, or Hitode instances in
    /// other bottles do not block Wine save operations here.
    @MainActor static func checkNativeBackends(
        entries: [LibraryEntry],
        container: URL,
        targetEntryID: String? = nil,
        independent: Bool = false,
        targets: [URL] = []
    ) async throws {
        let options = try LibraryLaunchOptions.load(bottleURL: container)
        let canonicalPrefix = container.resolvingSymlinksInPath().standardizedFileURL.path
        let rawPrefix = container.standardizedFileURL.path
        let scopedEntries: [LibraryEntry] = if let targetEntryID {
            entries.filter { $0.id == targetEntryID }
        } else {
            entries
        }
        var hitodeRoots: Set<String> = []
        var needsHitode = false
        for entry in scopedEntries {
            var executables = options.resolvedExecutables(for: entry)
            if let selected = CompositeRuntimeDriver.targetExecutableURL(for: entry, override: nil) {
                executables.append(selected)
            }
            // A folder entry without a resolved executable cannot be running a
            // native or Hitode backend yet; do not block other games in this bottle.
            if executables.isEmpty {
                continue
            }
            for exe in executables {
                let settings = try ProgramSettingsService.saveContextSettings(
                    executable: exe, containerURL: container, metadataIdentity: entry.metadataIdentity
                )
                switch settings.executionBackend {
                case .wine: break
                case .advRun:
                    let defaultData = AdvRunCommandBuilder.defaultDataDirectory(
                        containerURL: container, entryID: entry.id
                    ).resolvingSymlinksInPath().standardizedFileURL.path
                    if let custom = settings.advRunSettings.dataDirectory, !custom.isEmpty {
                        let resolvedCustom = URL(fileURLWithPath: (custom as NSString).expandingTildeInPath)
                            .resolvingSymlinksInPath().standardizedFileURL.path
                        let insideContainer = resolvedCustom == canonicalPrefix
                            || resolvedCustom.hasPrefix(canonicalPrefix + "/")
                        if targetEntryID != nil || insideContainer {
                            needsHitode = true
                            hitodeRoots.insert(resolvedCustom)
                        }
                        // An unrelated Hitode entry whose custom dataDirectory lives outside
                        // this bottle does not touch this bottle's Wine prefix.
                    } else if defaultData.hasPrefix(canonicalPrefix + "/") {
                        needsHitode = true
                        hitodeRoots.insert(defaultData)
                    } else if targetEntryID != nil {
                        throw BridgeFailure(
                            "capability_unavailable",
                            "Cannot verify that an independent Hitode save directory is stopped"
                        )
                    }
                case .native:
                    // User engines can be shell wrappers with detached children.
                    // Fail closed only when explicitly targeting that native entry
                    // so unrelated native titles do not poison Wine saves in the bottle.
                    if targetEntryID != nil {
                        throw BridgeFailure("capability_unavailable", "Cannot verify an arbitrary native engine is stopped")
                    }
                }
            }
        }
        if needsHitode {
            try requireManagedHitode(AdvRunRuntimeLocator.locate(), environment: ProcessInfo.processInfo.environment)
        }
        // A shared-prefix target may be used by another Hitode entry even when
        // this game's own backend is Wine. Game-directory-only targets do not
        // inherit all the other entries' custom runtime policies.
        if targetEntryID != nil, let target = scopedEntries.first {
            // A previously launched Hitode game may still be running after its
            // saved backend preference was changed to Wine.
            hitodeRoots.insert(AdvRunCommandBuilder.defaultDataDirectory(containerURL: container, entryID: target.id)
                .resolvingSymlinksInPath().standardizedFileURL.path)
            if let game = target.gameDirectoryURL {
                hitodeRoots.insert(game.resolvingSymlinksInPath().standardizedFileURL.path)
            }
        }
        if needsHitode || targetEntryID != nil {
            try await ensureHitodeStopped(containerPaths: independent ? [] : [canonicalPrefix, rawPrefix],
                                         dataRoots: hitodeRoots, targets: targets, game: targetEntryID == nil ? nil : scopedEntries.first?.name)
        }
    }

    static func hitodeConflict(arguments: [String], scopes: Set<String>, targets: [URL] = [], cwd: URL? = nil) -> Bool? {
        func value(_ option: String) -> String? {
            if let i = arguments.firstIndex(of: option), i + 1 < arguments.count { return arguments[i + 1] }
            return arguments.first(where: { $0.hasPrefix(option + "=") }).map { String($0.dropFirst(option.count + 1)) }
        }
        func overlaps(_ path: String) -> Bool {
            let actual = URL(fileURLWithPath: path).resolvingSymlinksInPath().standardizedFileURL.path
            return scopes.contains { root in actual == root || actual.hasPrefix(root + "/") || root.hasPrefix(actual + "/") }
        }
        // The executable's directory may be shared by two installations with
        // different data roots (notably a BGI database next to the executable).
        func resolved(_ raw: String) -> String? {
            guard !raw.isEmpty else { return nil }
            if raw.hasPrefix("/") { return raw }
            return cwd?.appendingPathComponent(raw).standardizedFileURL.path
        }
        for option in ["--exe", "--wine-prefix"] {
            if let value = value(option) {
                guard let path = resolved(value) else { return nil }
                if overlaps(path) { return true }
            }
        }
        let dir: String
        if let rawDir = value("--data-dir"), let actual = resolved(rawDir) {
            dir = actual
        } else if value("--data-dir") == nil, let exe = value("--exe"), let cwd {
            // Managed adv-shell Options::parse defaults to target/adv-data/<exe stem>,
            // relative to the process working directory, not Maltoria's directory.
            let stem = URL(fileURLWithPath: exe).deletingPathExtension().lastPathComponent
            guard !stem.isEmpty && stem != "." && stem != ".." else { return nil }
            dir = cwd.appendingPathComponent("target/adv-data").appendingPathComponent(stem).path
        } else { return nil }
        if overlaps(dir) { return true }
        // Win32 Hitode uses dataDir.parent/wine while Win64 uses dataDir/wine64-prefix.
        // Two external --data-dir siblings can therefore still share actual AppData.
        let data = URL(fileURLWithPath: dir, isDirectory: true)
        let prefixes = [data.deletingLastPathComponent().appendingPathComponent("wine"),
                        data.appendingPathComponent("wine64-prefix")]
        let paths = targets.map { $0.resolvingSymlinksInPath().standardizedFileURL.path }
        return prefixes.contains { prefix in
            ["", "drive_c/users/Player", "drive_c/users/Player/Documents",
             "drive_c/users/Player/Saved Games", "drive_c/ProgramData"].contains { sub in
                let root = prefix.appendingPathComponent(sub).resolvingSymlinksInPath().standardizedFileURL.path
                return paths.contains { $0 == root || $0.hasPrefix(root + "/") }
            }
        }
    }

    private static func ensureHitodeStopped(containerPaths: Set<String>, dataRoots: Set<String>, targets: [URL], game: String?) async throws {
        let scopes = containerPaths.union(dataRoots)
        guard !scopes.isEmpty else { return }
        let probe = try await HostCommand.run(executable: URL(fileURLWithPath: "/usr/bin/pgrep"),
            arguments: ["-u", String(geteuid()), "-x", "adv-run|adv-run64|hitode64"], environment: [:], timeout: 5)
        if !probe.signalled && probe.status == 1 { return }
        guard !probe.signalled, probe.status == 0, let raw = String(data: probe.output, encoding: .utf8) else {
            throw BridgeFailure("save_probe_unavailable", "Hitode")
        }
        let pids = raw.split(whereSeparator: { $0.isWhitespace })
        guard !pids.isEmpty, pids.count <= 256, pids.allSatisfy({ Int32($0).map { $0 > 0 } == true }) else {
            throw BridgeFailure("save_probe_unavailable", "Hitode")
        }
        for pid in pids {
            let description = "Hitode (PID " + pid + ")"
            let args: [String]
            #if os(Linux)
            let proc = "/proc/" + pid
            do {
                let bytes = try Data(contentsOf: URL(fileURLWithPath: proc + "/cmdline"))
                args = bytes.split(separator: 0).map { String(decoding: $0, as: UTF8.self) }
            } catch {
                if let id = Int32(pid), kill(id, 0) != 0 && errno == ESRCH { continue }
                throw BridgeFailure("save_probe_unavailable", description)
            }
            #else
            // KERN_PROCARGS2 preserves argument boundaries (paths can contain spaces or " --").
            var mib: [Int32] = [CTL_KERN, KERN_PROCARGS2, Int32(pid)!]
            var size = 0
            guard sysctl(&mib, 3, nil, &size, nil, 0) == 0, size >= MemoryLayout<Int32>.size, size <= 4 << 20 else {
                if errno == ESRCH { continue }
                throw BridgeFailure("save_probe_unavailable", description)
            }
            var bytes = [UInt8](repeating: 0, count: size)
            let count = bytes.withUnsafeMutableBytes { buf -> Int32 in
                guard sysctl(&mib, 3, buf.baseAddress, &size, nil, 0) == 0 else { return -1 }
                return buf.loadUnaligned(as: Int32.self)
            }
            if count == -1 && errno == ESRCH { continue }
            guard count > 0, size > 4 else { throw BridgeFailure("save_probe_unavailable", description) }
            var cursor = 4
            while cursor < size && bytes[cursor] != 0 { cursor += 1 } // skip executable path
            while cursor < size && bytes[cursor] == 0 { cursor += 1 } // skip alignment padding
            var words: [String] = []
            while words.count < Int(count) && cursor < size {
                let start = cursor
                while cursor < size && bytes[cursor] != 0 { cursor += 1 }
                guard cursor < size else { throw BridgeFailure("save_probe_unavailable", description) }
                words.append(String(decoding: bytes[start..<cursor], as: UTF8.self))
                cursor += 1
            }
            guard words.count == Int(count) else { throw BridgeFailure("save_probe_unavailable", description) }
            args = words
            #endif
            var verdict = hitodeConflict(arguments: args, scopes: scopes, targets: targets)
            if verdict == nil {
                // Only query this process's cwd if its arguments are relative
                // or omit --data-dir. Do not enumerate unrelated open files.
                #if os(Linux)
                let raw = try? FileManager.default.destinationOfSymbolicLink(atPath: "/proc/" + pid + "/cwd")
                #else
                let result = try await HostCommand.run(executable: URL(fileURLWithPath: "/usr/sbin/lsof"),
                    arguments: ["-a", "-p", String(pid), "-d", "cwd", "-F0n"], environment: [:], timeout: 5)
                let raw: String? = if !result.signalled && result.status == 0 {
                    result.output.split(separator: 0).compactMap { field -> String? in
                        guard field.first == 110 else { return nil }
                        return String(data: Data(field.dropFirst()), encoding: .utf8)
                    }.first
                } else { nil }
                #endif
                if let raw, raw.hasPrefix("/") {
                    verdict = hitodeConflict(arguments: args, scopes: scopes, targets: targets, cwd: URL(fileURLWithPath: raw))
                }
                if verdict == nil, let id = Int32(pid), kill(id, 0) != 0 && errno == ESRCH { continue }
            }
            guard let conflict = verdict else {
                throw BridgeFailure("save_probe_unavailable", description)
            }
            if conflict {
                throw BridgeFailure("save_scope_busy", [game, description].compactMap { $0 }.joined(separator: " · "))
            }
        }
    }

    static func requireManagedHitode(_ installation: AdvRunInstallation?, environment: [String: String]) throws {
        guard let installation, ["bundle", "application-support"].contains(installation.source),
              environment["MALTORIA_ADV_RUN_BIN"]?.isEmpty != false,
              environment["MALTORIA_ADV_RUN_WINE_DIST"]?.isEmpty != false,
              installation.executableURL.resolvingSymlinksInPath().lastPathComponent == "adv-run"
        else {
            throw BridgeFailure("capability_unavailable", "Cannot verify a missing, external, or custom Hitode runtime")
        }
    }
}

/// Process may retain its exit handler even after termination. Release the
/// token at the real exit callback, not when the Process object is discarded.
final class SaveProcessLifetime: Sendable {
    private let value: Mutex<(any Sendable)?>

    init(_ lifetime: (any Sendable)?) { value = Mutex(lifetime) }

    func finished() { value.withLock { $0 = nil } }
}
