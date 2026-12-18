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
#if os(Linux)
import Glibc
#else
import Darwin
#endif

/// Shared across helper processes and the Rust restore worker. Lock the directory
/// inode itself; neither a launch nor a denied restore creates a lock file.
public final class SaveLaunchLease: Sendable {
    private let descriptor: Int32

    public init(container: URL) throws {
        let path = container.resolvingSymlinksInPath().standardizedFileURL.path
        let descriptor = open(path, O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW)
        guard descriptor >= 0
        else { throw BridgeFailure("container_unavailable", "Cannot open save coordination scope") }
        guard flock(descriptor, LOCK_SH | LOCK_NB) == 0 else {
            close(descriptor)
            throw BridgeFailure("container_busy", "A save restore is in progress", retryable: true)
        }
        var info = stat()
        let marker = ".maltoria-restore-pending"
        guard fstatat(descriptor, marker, &info, AT_SYMLINK_NOFOLLOW) == -1, errno == ENOENT else {
            close(descriptor)
            throw BridgeFailure("recovery_pending", "Recover the interrupted save restore before launching")
        }
        self.descriptor = descriptor
    }

    /// A Wine probe alone cannot see Hitode (including children surviving a
    /// helper restart). Known Hitode launches run adv-run directly. Use the
    /// fixed host pgrep, not a command supplied by a manifest or a shell.
    @MainActor static func checkNativeBackends(entries: [LibraryEntry], container: URL) async throws {
        let options = try LibraryLaunchOptions.load(bottleURL: container)
        #if os(Linux)
        var needsHitode = false
        #endif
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
                    #if os(Linux)
                    needsHitode = true
                    #else
                    break
                    #endif
                case .native:
                    // User engines can be shell wrappers with detached children.
                    throw BridgeFailure("capability_unavailable", "Cannot verify an arbitrary native engine is stopped")
                }
            }
        }
        #if os(macOS)
        if let installation = AdvRunRuntimeLocator.locate() {
            guard installation.executableURL.resolvingSymlinksInPath().lastPathComponent == "adv-run" else {
                throw BridgeFailure("capability_unavailable", "Cannot verify a renamed Hitode executable")
            }
        }
        // Installed game/engine records can disappear while a known Hitode
        // process still exists. Query on macOS even for an empty library.
        let probe = try await HostCommand.run(
            executable: URL(fileURLWithPath: "/usr/bin/pgrep"),
            arguments: ["-x", "adv-run"], environment: [:], timeout: 5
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

    deinit {
        close(descriptor)
    }
}

/// Process may retain its exit handler even after termination. Release the
/// token at the real exit callback, not when the Process object is discarded.
final class SaveProcessLifetime: Sendable {
    private let value: Mutex<(any Sendable)?>

    init(_ lifetime: (any Sendable)?) { value = Mutex(lifetime) }

    func finished() { value.withLock { $0 = nil } }
}
