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
    /// promises the game and its runtime are in the same host process. An
    /// arbitrary override or external data root has no verifiable stop contract.
    @MainActor static func checkNativeBackends(entries: [LibraryEntry], container: URL) async throws {
        let options = try LibraryLaunchOptions.load(bottleURL: container)
        var needsHitode = false
        for entry in entries {
            var executables = options.resolvedExecutables(for: entry)
            if let selected = CompositeRuntimeDriver.targetExecutableURL(for: entry, override: nil) {
                executables.append(selected)
            }
            guard entry.source != .folder || !executables.isEmpty else {
                throw BridgeFailure("capability_unavailable", "Cannot determine the backend for a game folder")
            }
            for exe in executables {
                let settings = try ProgramSettingsService.saveContextSettings(
                    executable: exe, containerURL: container, metadataIdentity: entry.metadataIdentity
                )
                switch settings.executionBackend {
                case .wine: break
                case .advRun:
                    let prefix = container.resolvingSymlinksInPath().standardizedFileURL.path
                    let data = AdvRunCommandBuilder.defaultDataDirectory(containerURL: container, entryID: entry.id)
                        .resolvingSymlinksInPath().standardizedFileURL.path
                    guard settings.advRunSettings.dataDirectory == nil, data.hasPrefix(prefix + "/") else {
                        throw BridgeFailure(
                            "capability_unavailable",
                            "Cannot verify that an independent Hitode save directory is stopped"
                        )
                    }
                    needsHitode = true
                case .native:
                    // User engines can be shell wrappers with detached children.
                    throw BridgeFailure("capability_unavailable", "Cannot verify an arbitrary native engine is stopped")
                }
            }
        }
        #if os(macOS)
        if needsHitode {
            try requireManagedHitode(AdvRunRuntimeLocator.locate(), environment: ProcessInfo.processInfo.environment)
        }
        // Match known in-process runners as a conservative machine-wide busy
        // signal. It is not proof that an external runtime is stopped.
        let probe = try await HostCommand.run(
            executable: URL(fileURLWithPath: "/usr/bin/pgrep"),
            arguments: ["-x", "adv-run|adv-run64|hitode64"], environment: [:], timeout: 5
        )
        guard !probe.signalled, probe.status == 1 else {
            throw BridgeFailure("container_busy", "Hitode is running or could not be checked")
        }
        #else
        guard !needsHitode else {
            throw BridgeFailure("capability_unavailable", "Hitode process status is unavailable")
        }
        #endif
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
