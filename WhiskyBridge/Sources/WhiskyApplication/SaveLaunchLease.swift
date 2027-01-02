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

    /// Wine cannot observe Hitode. Only the supported managed distribution
    /// promises the game and its runtime are in the same host process. Scope
    /// native/Hitode checks to the targeted entry or container prefix so
    /// unrelated folder entries, external custom roots, or Hitode instances in
    /// other bottles do not block Wine save operations here.
    @MainActor static func checkNativeBackends(
        entries: [LibraryEntry],
        container: URL,
        targetEntryID: String? = nil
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
                        if targetEntryID != nil {
                            guard insideContainer else {
                                throw BridgeFailure(
                                    "capability_unavailable",
                                    "Cannot verify that an independent Hitode save directory is stopped"
                                )
                            }
                            needsHitode = true
                            hitodeRoots.insert(resolvedCustom)
                        } else if insideContainer {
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
        guard needsHitode else {
            return
        }
        #if os(macOS)
        try requireManagedHitode(AdvRunRuntimeLocator.locate(), environment: ProcessInfo.processInfo.environment)
        try await ensureHitodeStopped(
            containerPaths: Set([canonicalPrefix, rawPrefix]),
            dataRoots: hitodeRoots
        )
        #else
        throw BridgeFailure("capability_unavailable", "Hitode process status is unavailable")
        #endif
    }

    #if os(macOS)
    /// Check only Hitode processes whose `--data-dir` targets this container or
    /// one of its Hitode data roots. Fails closed if a Hitode process cannot be
    /// inspected or lacks an identifiable `--data-dir`.
    private static func ensureHitodeStopped(
        containerPaths: Set<String>,
        dataRoots: Set<String>
    ) async throws {
        let probe = try await HostCommand.run(
            executable: URL(fileURLWithPath: "/usr/bin/pgrep"),
            arguments: ["-x", "adv-run|adv-run64|hitode64"], environment: [:], timeout: 5
        )
        if !probe.signalled, probe.status == 1 {
            return
        }
        guard !probe.signalled, probe.status == 0,
              let rawPids = String(data: probe.output, encoding: .utf8)
        else {
            throw BridgeFailure("container_busy", "Hitode is running or could not be checked")
        }
        let pids = rawPids
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty && $0.allSatisfy(\.isNumber) }
        guard !pids.isEmpty else {
            throw BridgeFailure("container_busy", "Hitode is running or could not be checked")
        }
        let ps = try await HostCommand.run(
            executable: URL(fileURLWithPath: "/bin/ps"),
            arguments: ["-ww", "-o", "args=", "-p", pids.joined(separator: ",")],
            environment: [:], timeout: 5
        )
        guard !ps.signalled, ps.status == 0,
              let output = String(data: ps.output, encoding: .utf8)
        else {
            throw BridgeFailure("container_busy", "Hitode is running or could not be checked")
        }
        let scopes = containerPaths.union(dataRoots)
        for rawLine in output.components(separatedBy: .newlines) {
            let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            if line.isEmpty { continue }
            guard let dataDir = extractDataDirArgument(from: line) else {
                // Unidentifiable Hitode invocation: fail closed.
                throw BridgeFailure("container_busy", "Hitode is running or could not be checked")
            }
            let resolved = URL(fileURLWithPath: dataDir).resolvingSymlinksInPath().standardizedFileURL.path
            let standardized = URL(fileURLWithPath: dataDir).standardizedFileURL.path
            let conflicts = scopes.contains { scope in
                resolved == scope || resolved.hasPrefix(scope + "/") || scope.hasPrefix(resolved + "/")
                    || standardized == scope || standardized.hasPrefix(scope + "/") || scope.hasPrefix(standardized + "/")
            }
            if conflicts {
                throw BridgeFailure("container_busy", "Hitode is running in this bottle")
            }
        }
    }

    private static func extractDataDirArgument(from commandLine: String) -> String? {
        guard let marker = commandLine.range(of: "--data-dir ") else { return nil }
        let rest = commandLine[marker.upperBound...]
        let value: Substring = if let nextFlag = rest.range(of: " --") {
            rest[..<nextFlag.lowerBound]
        } else {
            rest
        }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
    #endif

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
