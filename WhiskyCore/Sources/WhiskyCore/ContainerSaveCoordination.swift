//
//  ContainerSaveCoordination.swift
//  WhiskyCore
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
#if os(Linux)
import Glibc
#else
import Darwin
#endif

/// A shared lease on the container directory inode. Managed operations that
/// may start Wine or write the prefix must acquire it before doing so. Rust
/// restore uses an exclusive lease; a recovery marker refuses new writes.
public final class ContainerSaveCoordination: Sendable {
    public enum Failure: LocalizedError {
        case unavailable
        case busy
        case recoveryPending
        case archiveRemovalPending

        public var errorDescription: String? {
            switch self {
            case .unavailable: "Cannot open save coordination scope"
            case .busy: "A save restore is in progress"
            case .recoveryPending: "Recover the interrupted save restore before launching"
            case .archiveRemovalPending: "Review the interrupted game removal before launching"
            }
        }
    }

    private let descriptor: Int32

    public init(container: URL) throws {
        let path = container.resolvingSymlinksInPath().standardizedFileURL.path
        let descriptor = open(path, O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW)
        guard descriptor >= 0 else { throw Failure.unavailable }
        guard flock(descriptor, LOCK_SH | LOCK_NB) == 0 else {
            let reason: Failure = errno == EWOULDBLOCK || errno == EAGAIN ? .busy : .unavailable
            close(descriptor)
            throw reason
        }
        var info = stat()
        guard fstatat(descriptor, ".maltoria-restore-pending", &info, AT_SYMLINK_NOFOLLOW) == -1,
              errno == ENOENT
        else {
            close(descriptor)
            throw Failure.recoveryPending
        }
        guard fstatat(descriptor, ".maltoria-archive-removal-pending", &info, AT_SYMLINK_NOFOLLOW) == -1,
              errno == ENOENT
        else {
            close(descriptor)
            throw Failure.archiveRemovalPending
        }
        self.descriptor = descriptor
    }

    deinit { close(descriptor) }
}
