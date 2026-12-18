import Foundation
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
    private let fd: Int32

    public init(container: URL) throws {
        let path = container.resolvingSymlinksInPath().standardizedFileURL.path
        let fd = open(path, O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW)
        guard fd >= 0 else { throw BridgeFailure("container_unavailable", "Cannot open save coordination scope") }
        guard flock(fd, LOCK_SH | LOCK_NB) == 0 else {
            close(fd)
            throw BridgeFailure("container_busy", "A save restore is in progress", retryable: true)
        }
        var info = stat()
        let marker = ".maltoria-restore-pending"
        guard fstatat(fd, marker, &info, AT_SYMLINK_NOFOLLOW) == -1, errno == ENOENT else {
            close(fd)
            throw BridgeFailure("recovery_pending", "Recover the interrupted save restore before launching")
        }
        self.fd = fd
    }

    /// A Wine probe alone cannot see Hitode (including children surviving a
    /// helper restart). Known Hitode launches run adv-run directly. Use the
    /// fixed host pgrep, not a command supplied by a manifest or a shell.
    @MainActor static func checkNativeBackends(entries: [LibraryEntry], container: URL) async throws {
        guard !entries.isEmpty else {
            throw BridgeFailure("capability_unavailable", "Cannot verify an unconfigured installation")
        }
        let options = try LibraryLaunchOptions.load(bottleURL: container)
        var needsHitode = false
        for entry in entries {
            var executables = options.resolvedExecutables(for: entry)
            if let selected = CompositeRuntimeDriver.targetExecutableURL(for: entry, override: nil) {
                executables.append(selected)
            }
            for exe in executables {
                let settings = ProgramSettingsService.nativeLaunchSettings(
                    executable: exe, containerURL: container, metadataIdentity: entry.metadataIdentity
                )
                switch settings.executionBackend {
                case .wine: break
                case .advRun: needsHitode = true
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
            needsHitode = true
        }
        if needsHitode {
            let probe = try await HostCommand.run(
                executable: URL(fileURLWithPath: "/usr/bin/pgrep"),
                arguments: ["-x", "adv-run"], environment: [:], timeout: 5
            )
            guard !probe.signalled, probe.status == 1 else {
                throw BridgeFailure("container_busy", "Hitode is running or could not be checked")
            }
        }
        #else
        guard !needsHitode else {
            throw BridgeFailure("capability_unavailable", "Hitode process status is unavailable")
        }
        #endif
    }

    deinit {
        close(fd)
    }
}
