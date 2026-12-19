// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation
import WhiskyBridgeProtocol
#if os(Linux)
import Glibc
#elseif os(macOS)
import Darwin
#endif

/// Archive registration's write authority. The selected path is opened once;
/// all writes, temporary files and locks are relative to the held directory.
final class ArchiveRegistrationRoot {
    private let fd: Int32
    private static let directoryFlags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC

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
        let path = url.pathComponents
        guard path.first == "/", path.count > 1
        else { throw BridgeFailure("invalid_params", "Expected an absolute installation directory") }
        var current = open("/", directoryFlags)
        guard current >= 0 else { throw failure() }
        do {
            for name in path.dropFirst() {
                try checkName(name)
                let next = openat(current, name, directoryFlags)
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

    func checkVisible(at url: URL) throws {
        let live = try Self.openDirectory(url)
        defer { close(live) }
        var a = stat(), b = stat()
        guard fstat(fd, &a) == 0, fstat(live, &b) == 0, a.st_dev == b.st_dev, a.st_ino == b.st_ino
        else { throw BridgeFailure("invalid_params", "The approved installation directory has moved") }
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
        try Self.checkName(name)
        let file = openat(fd, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        if file < 0 {
            if errno == ENOENT { return fallback() }
            throw Self.failure()
        }
        defer { close(file) }
        try checkFile(file)
        let reader = FileHandle(fileDescriptor: file, closeOnDealloc: false)
        var bytes = Data()
        let limit = 64 * 1024 * 1024
        while let part = try reader.read(upToCount: min(65536, limit + 1 - bytes.count)), !part.isEmpty {
            bytes.append(part)
            if bytes.count > limit { throw BridgeFailure("invalid_params", "Archive registration record is too large") }
        }
        return try JSONDecoder().decode(T.self, from: bytes)
    }

    func save<T: Encodable>(_ value: T, as name: String) throws {
        try write(JSONEncoder().encode(value), as: name, seedOnly: false)
    }

    func seed(_ value: Data, as name: String) throws { try write(value, as: name, seedOnly: true) }

    private func write(_ value: Data, as name: String, seedOnly: Bool) throws {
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
                guard errno == EEXIST else { throw Self.failure() }
                // An interrupted seeding publication may retain its draft alias.
                // Import replay leaves the existing file untouched.
                try checkRegular(name, singleLink: false)
                return
            }
            guard unlinkat(fd, draft, 0) == 0 else { throw Self.failure() }
        } else {
            guard renameat(fd, draft, fd, name) == 0 else { throw Self.failure() }
        }
        published = true
        guard fsync(fd) == 0 else { throw Self.failure() }
    }
}
