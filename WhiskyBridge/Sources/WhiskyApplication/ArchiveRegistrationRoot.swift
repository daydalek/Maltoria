// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation
import WhiskyBridgeProtocol
#if os(Linux)
import Glibc

@_silgen_name("renameat2")
private func archiveRenameNoReplace(_ oldFD: Int32, _ oldName: UnsafePointer<CChar>,
                                    _ newFD: Int32, _ newName: UnsafePointer<CChar>, _ flags: UInt32) -> Int32
#elseif os(macOS)
import Darwin
#endif

/// Archive registration's write authority. The selected path is opened once;
/// all writes, temporary files and locks are relative to the held directory.
final class ArchiveRegistrationRoot {
    private let fd: Int32
    private static let directoryFlags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC

    /// For catalogue maintenance only. Registration still requires receipt nodes.
    static func existingCatalogue(at url: URL) throws -> ArchiveRegistrationRoot {
        var info = stat()
        guard lstat(url.path, &info) == 0 else { throw failure() }
        return try ArchiveRegistrationRoot(url, expected: .array([
            .string(String(UInt64(truncatingIfNeeded: info.st_dev))), .string(String(info.st_ino))
        ]))
    }

    init(_ url: URL, expected: JSONValue?) throws {
        guard case let .array(node)? = expected, node.count == 2,
              let deviceString = node[0].string, let device = UInt64(deviceString),
              let inodeString = node[1].string, let inode = UInt64(inodeString)
        else { throw BridgeFailure("invalid_params", "Expected the approved installation directory identity") }
        let opened = try Self.openDirectory(url)
        var info = stat()
        guard fstat(opened, &info) == 0,
              UInt64(truncatingIfNeeded: info.st_dev) == device, UInt64(info.st_ino) == inode
        else {
            close(opened)
            throw BridgeFailure("invalid_params", "The approved installation directory has changed")
        }
        fd = opened
    }

    private init(fd: Int32) { self.fd = fd }
    deinit { close(fd) }

    private static func checkName(_ name: String) throws {
        guard !name.isEmpty, name != ".", name != "..", !name.contains("/"), !name.utf8.contains(0)
        else { throw BridgeFailure("invalid_params", "Invalid archive registration path") }
    }

    private static func failure() -> POSIXError { POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }

    private static func openDirectory(_ url: URL) throws -> Int32 {
        var path = url.pathComponents
        guard path.first == "/", path.count > 1
        else { throw BridgeFailure("invalid_params", "Expected an absolute installation directory") }
        #if os(macOS)
        if path.count >= 2, ["var", "tmp", "etc"].contains(path[1]) {
            path.insert("private", at: 1)
        }
        let stepFlags = O_SEARCH | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC
        #else
        let stepFlags = directoryFlags
        #endif
        var current = open("/", stepFlags)
        guard current >= 0 else { throw failure() }
        let segments = Array(path.dropFirst())
        do {
            for (idx, name) in segments.enumerated() {
                try checkName(name)
                let flags = idx + 1 == segments.count ? directoryFlags : stepFlags
                let next = openat(current, name, flags)
                guard next >= 0 else { throw failure() }
                close(current)
                current = next
            }
            return current
        } catch {
            close(current)
            throw error
        }
    }

    private static func matchesIdentity(_ info: stat, expected: JSONValue?) -> Bool {
        guard case let .array(node)? = expected, node.count == 2,
              let deviceString = node[0].string, let device = UInt64(deviceString),
              let inodeString = node[1].string, let inode = UInt64(inodeString)
        else { return false }
        return UInt64(truncatingIfNeeded: info.st_dev) == device && UInt64(info.st_ino) == inode
    }

    func checkIdentity(expected: JSONValue?) throws {
        var info = stat()
        guard fstat(fd, &info) == 0, Self.matchesIdentity(info, expected: expected)
        else { throw BridgeFailure("invalid_params", "The registered game is not the verified installation") }
    }

    /// Read-only file identity comparison against Rust's verified receipt inventory.
    private func checkEntrypoint(_ file: Int32, node: JSONValue?, stamp: JSONValue?) throws {
        var info = stat()
        guard fstat(file, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_nlink == 1,
              Self.matchesIdentity(info, expected: node), case let .array(wire)? = stamp
        else { throw BridgeFailure("invalid_params", "The verified executable has changed") }
        #if os(macOS)
        let modified = info.st_mtimespec, changed = info.st_ctimespec
        #else
        let modified = info.st_mtim, changed = info.st_ctim
        #endif
        let observed = [String(info.st_size), String(modified.tv_sec), String(modified.tv_nsec),
                        String(changed.tv_sec), String(changed.tv_nsec)].map(JSONValue.string)
        guard observed == wire
        else { throw BridgeFailure("invalid_params", "The verified executable has changed") }
    }

    func withApprovedEntrypoint<T>(
        _ name: String, node: JSONValue?, stamp: JSONValue?, operation: (() throws -> Void) throws -> T
    ) throws -> T {
        try Self.checkName(name)
        let flags = O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC
        let held = openat(fd, name, flags)
        guard held >= 0 else { throw Self.failure() }
        defer { close(held) }
        func revalidate() throws {
            try checkEntrypoint(held, node: node, stamp: stamp)
            let live = openat(fd, name, flags)
            guard live >= 0 else { throw Self.failure() }
            defer { close(live) }
            try checkEntrypoint(live, node: node, stamp: stamp)
        }
        try revalidate()
        return try operation(revalidate)
    }

    func checkVisible(at url: URL) throws {
        let live = try Self.openDirectory(url)
        defer { close(live) }
        var a = stat(), b = stat()
        guard fstat(fd, &a) == 0, fstat(live, &b) == 0, a.st_dev == b.st_dev, a.st_ino == b.st_ino
        else { throw BridgeFailure("invalid_params", "The approved installation directory has moved") }
    }

    func requireAbsent(_ name: String) throws {
        try Self.checkName(name)
        var info = stat()
        guard fstatat(fd, name, &info, AT_SYMLINK_NOFOLLOW) == -1, errno == ENOENT
        else { throw BridgeFailure("invalid_params", "The original game location is no longer free") }
    }

    func directory(_ name: String, create: Bool = false) throws -> ArchiveRegistrationRoot {
        try Self.checkName(name)
        if create {
            if mkdirat(fd, name, mode_t(0o700)) == 0 {
                guard fsync(fd) == 0 else { throw Self.failure() }
            } else if errno != EEXIST { throw Self.failure() }
        }
        let opened = openat(fd, name, Self.directoryFlags)
        guard opened >= 0 else { throw Self.failure() }
        var a = stat(), b = stat()
        guard fstat(fd, &a) == 0, fstat(opened, &b) == 0, a.st_dev == b.st_dev
        else {
            close(opened)
            throw BridgeFailure("invalid_params", "The archive registration directory crosses a device")
        }
        return Self(fd: opened)
    }

    private func checkFile(_ file: Int32, singleLink: Bool = true) throws {
        var m = stat()
        guard fstat(file, &m) == 0, m.st_mode & S_IFMT == S_IFREG, !singleLink || m.st_nlink == 1
        else { throw BridgeFailure("invalid_params", "Invalid archive registration record") }
    }

    func checkRegular(_ name: String, singleLink: Bool = true) throws {
        try Self.checkName(name)
        let file = openat(fd, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        guard file >= 0 else { throw Self.failure() }
        defer { close(file) }
        try checkFile(file, singleLink: singleLink)
    }

    func withLock<T>(_ name: String, operation: () throws -> T) throws -> T {
        try Self.checkName(name)
        let lock = openat(fd, name, O_CREAT | O_RDWR | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC, mode_t(0o600))
        guard lock >= 0 else { throw Self.failure() }
        defer { close(lock) }
        try checkFile(lock)
        while flock(lock, LOCK_EX) != 0 {
            if errno != EINTR { throw Self.failure() }
        }
        defer { _ = flock(lock, LOCK_UN) }
        return try operation()
    }

    func load<T: Decodable>(_ name: String, fallback: @autoclosure () -> T) throws -> T {
        guard let bytes = try readBytes(name) else { return fallback() }
        return try JSONDecoder().decode(T.self, from: bytes)
    }

    func readBytes(_ name: String, limit: Int = 64 * 1024 * 1024) throws -> Data? {
        try Self.checkName(name)
        let file = openat(fd, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        if file < 0 {
            if errno == ENOENT { return nil }
            throw Self.failure()
        }
        defer { close(file) }
        try checkFile(file)
        let reader = FileHandle(fileDescriptor: file, closeOnDealloc: false)
        var bytes = Data()
        while let part = try reader.read(upToCount: min(65536, limit + 1 - bytes.count)), !part.isEmpty {
            bytes.append(part)
            if bytes.count > limit { throw BridgeFailure("invalid_params", "Archive registration record is too large") }
        }
        return bytes
    }

    func save<T: Encodable>(_ value: T, as name: String) throws {
        _ = try write(JSONEncoder().encode(value), as: name, seedOnly: false)
    }

    @discardableResult
    func seed(_ value: Data, as name: String) throws -> Bool { try write(value, as: name, seedOnly: true) }

    private func write(_ value: Data, as name: String, seedOnly: Bool) throws -> Bool {
        try Self.checkName(name)
        let draft = ".archive-registration-" + UUID().uuidString
        let file = openat(fd, draft, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, mode_t(0o600))
        guard file >= 0 else { throw Self.failure() }
        var published = false
        defer { close(file); if !published { _ = unlinkat(fd, draft, 0) } }
        try FileHandle(fileDescriptor: file, closeOnDealloc: false).write(contentsOf: value)
        guard fsync(file) == 0 else { throw Self.failure() }
        if seedOnly {
            if linkat(fd, draft, fd, name, 0) != 0 {
                let err = errno
                if err == EOPNOTSUPP || err == ENOTSUP || err == EXDEV || err == EPERM {
                    // Publish only the fully synced draft. Never expose a partial record.
                    #if os(macOS)
                    let moved = renameatx_np(fd, draft, fd, name, UInt32(RENAME_EXCL))
                    #elseif os(Linux)
                    let moved = archiveRenameNoReplace(fd, draft, fd, name, 1)
                    #endif
                    guard moved == 0 else {
                        guard errno == EEXIST else { throw Self.failure() }
                        try checkRegular(name)
                        return false
                    }
                    published = true
                    guard fsync(fd) == 0 else { throw Self.failure() }
                    return true
                }
                guard err == EEXIST else { throw Self.failure() }
                // An interrupted seeding publication may retain its draft alias.
                // Import replay leaves the existing file untouched.
                try checkRegular(name, singleLink: false)
                return false
            }
            guard unlinkat(fd, draft, 0) == 0 else { throw Self.failure() }
        } else {
            guard renameat(fd, draft, fd, name) == 0 else { throw Self.failure() }
        }
        published = true
        guard fsync(fd) == 0 else { throw Self.failure() }
        return true
    }
}
