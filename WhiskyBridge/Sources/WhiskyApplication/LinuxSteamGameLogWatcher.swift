//
//  LinuxSteamGameLogWatcher.swift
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

import CHostCommand
import Dispatch
import Foundation
import WhiskyCore
#if os(Linux)
import Glibc
#elseif canImport(Darwin)
import Darwin
#endif

/// A log write is a hint to take a Windows process snapshot, not proof of exit.
/// Keep a cursor so Steam's unrelated status messages do not trigger Wine probes.
/// Uses `inotify` on Linux and `DispatchSourceFileSystemObject` on macOS.
@MainActor
final class LinuxSteamGameLogWatcher {
    private let logsDirectory: URL
    private let changed: (LinuxSteamGameLogEvent) -> Void
    private var file: URL
    private var cursor: UInt64 = 0
    private var partial = Data()
    private var generation = 0
    private(set) var watchingFile = false

    #if os(Linux)
    private var source: (any DispatchSourceRead)?
    private var openFile = OpenDescriptor()
    private var fileIdentity: (device: UInt64, inode: UInt64)?
    #else
    private var source: (any DispatchSourceFileSystemObject)?
    private var watchedDescriptor: Int32 = -1
    #endif

    init(logs: URL, changed: @escaping (LinuxSteamGameLogEvent) -> Void) {
        logsDirectory = logs
        file = CaseInsensitivePath.resolve(base: logs, components: ["gameprocess_log.txt"])
        self.changed = changed
        bind(initial: true)
    }

    func stop() {
        generation &+= 1
        source?.cancel()
        source = nil
        #if os(Linux)
        openFile.close()
        fileIdentity = nil
        #else
        watchedDescriptor = -1
        #endif
        watchingFile = false
    }

    func repairIfNeeded() {
        if source == nil { bind(initial: false) }
    }

    private func bind(initial: Bool) {
        stop()
        partial.removeAll()
        file = CaseInsensitivePath.resolve(base: logsDirectory, components: ["gameprocess_log.txt"])
        #if os(Linux)
        bindLinux(initial: initial)
        #else
        bindDarwin(initial: initial)
        #endif
    }

    #if os(Linux)
    private func bindLinux(initial: Bool) {
        let descriptor = open(file.path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
        var info = stat()
        if descriptor >= 0, fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG {
            let inotifyFD = whisky_linux_inotify_init()
            guard inotifyFD >= 0 else {
                close(descriptor)
                return
            }
            let fileWatch = file.path.withCString { whisky_linux_inotify_watch(inotifyFD, $0, 0) }
            let dirWatch = logsDirectory.path.withCString { whisky_linux_inotify_watch(inotifyFD, $0, 1) }
            guard fileWatch >= 0 || dirWatch >= 0 else {
                close(inotifyFD)
                close(descriptor)
                return
            }
            openFile.replace(descriptor)
            fileIdentity = (UInt64(info.st_dev), UInt64(info.st_ino))
            watchingFile = true
            cursor = initial ? UInt64(info.st_size) : 0
            watchLinux(inotifyFD)
            if !initial { readChanges(descriptor) }
            return
        }
        if descriptor >= 0 { close(descriptor) }
        // A first launch or log rotation can leave the file absent for a while.
        let inotifyFD = whisky_linux_inotify_init()
        guard inotifyFD >= 0 else { return }
        let dirWatch = logsDirectory.path.withCString { whisky_linux_inotify_watch(inotifyFD, $0, 1) }
        guard dirWatch >= 0 else {
            close(inotifyFD)
            return
        }
        watchLinux(inotifyFD)
    }

    private func watchLinux(_ inotifyFD: Int32) {
        let events = DispatchSource.makeReadSource(fileDescriptor: inotifyFD, queue: .main)
        let token = generation
        events.setCancelHandler {
            _ = close(inotifyFD)
        }
        events.setEventHandler { [weak self] in
            var needsRebind: Int32 = 0
            _ = whisky_linux_inotify_drain(inotifyFD, &needsRebind)
            let rebind = needsRebind != 0
            Task { @MainActor [weak self] in
                self?.handleLinuxEvent(token: token, needsRebind: rebind)
            }
        }
        source = events
        events.activate()
    }

    private func handleLinuxEvent(token: Int, needsRebind: Bool) {
        guard token == generation else { return }
        if watchingFile {
            let currentFD = openFile.descriptor
            if currentFD >= 0 {
                readChanges(currentFD)
            }
            let currentPath = CaseInsensitivePath.resolve(base: logsDirectory, components: ["gameprocess_log.txt"])
            if !matchesOpenFile(at: currentPath) {
                bind(initial: false)
            }
        } else {
            let currentPath = CaseInsensitivePath.resolve(base: logsDirectory, components: ["gameprocess_log.txt"])
            if FileManager.default.fileExists(atPath: currentPath.path) || needsRebind {
                bind(initial: false)
            }
        }
    }

    private func matchesOpenFile(at url: URL) -> Bool {
        guard let fileIdentity else { return false }
        var device: UInt64 = 0
        var inode: UInt64 = 0
        var kind: Int32 = 0
        let err = url.path.withCString { whisky_host_identity($0, &device, &inode, &kind) }
        return err == 0 && kind == 2 && device == fileIdentity.device && inode == fileIdentity.inode
    }
    #else
    private func bindDarwin(initial: Bool) {
        let descriptor = open(file.path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
        var info = stat()
        if descriptor >= 0, fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG {
            watchingFile = true
            cursor = initial ? UInt64(info.st_size) : 0
            watchDarwin(descriptor)
            if !initial { readChanges(descriptor) }
            return
        }
        if descriptor >= 0 { close(descriptor) }
        // A first launch or log rotation can leave the file absent for a while.
        let directory = open(logsDirectory.path, O_EVTONLY | O_CLOEXEC)
        if directory >= 0 { watchDarwin(directory) }
    }

    private func watchDarwin(_ descriptor: Int32) {
        let events = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: descriptor, eventMask: [.write, .extend, .rename, .delete, .revoke], queue: .main
        )
        let token = generation
        watchedDescriptor = descriptor
        events.setCancelHandler {
            _ = close(descriptor)
        }
        events.setEventHandler { [weak self] in
            let data = events.data
            Task { @MainActor [weak self] in
                self?.handleDarwinEvent(token: token, data: data)
            }
        }
        source = events
        events.activate()
    }

    private func handleDarwinEvent(token: Int, data: DispatchSource.FileSystemEvent) {
        guard token == generation, source != nil else { return }
        if !data.isDisjoint(with: [.delete, .rename, .revoke]) {
            if watchingFile, watchedDescriptor >= 0 {
                readChanges(watchedDescriptor)
            }
            bind(initial: false)
        } else if watchingFile, watchedDescriptor >= 0 {
            readChanges(watchedDescriptor)
        } else if FileManager.default.fileExists(atPath: file.path) {
            bind(initial: false)
        }
    }
    #endif

    private func readChanges(_ descriptor: Int32) {
        var info = stat()
        guard fstat(descriptor, &info) == 0, info.st_size >= 0 else { return }
        let end = UInt64(info.st_size)
        let limit: UInt64 = 65_536
        if end < cursor || end - cursor > limit {
            cursor = end > limit ? end - limit : 0
            partial.removeAll()
        }
        guard end > cursor else { return }
        var bytes = [UInt8](repeating: 0, count: Int(end - cursor))
        let count = pread(descriptor, &bytes, bytes.count, off_t(cursor))
        guard count > 0 else { return }
        cursor += UInt64(count)
        partial.append(contentsOf: bytes.prefix(count))
        while let newline = partial.firstIndex(of: 10) {
            let lineEnd = newline > partial.startIndex && partial[partial.index(before: newline)] == 13
                ? partial.index(before: newline) : newline
            let line = String(bytes: partial[..<lineEnd], encoding: .utf8)
            partial.removeSubrange(...newline)
            if let line, let event = LinuxSteamGameLogEvent(line[...]) { changed(event) }
        }
        if partial.count > limit { partial.removeAll() }
    }
}

#if os(Linux)
private final class OpenDescriptor: @unchecked Sendable {
    private let lock = NSLock()
    private var rawDescriptor: Int32 = -1

    var descriptor: Int32 {
        lock.withLock { rawDescriptor }
    }

    func replace(_ next: Int32) {
        lock.withLock {
            if rawDescriptor >= 0 { _ = Glibc.close(rawDescriptor) }
            rawDescriptor = next
        }
    }

    func close() {
        lock.withLock {
            if rawDescriptor >= 0 {
                _ = Glibc.close(rawDescriptor)
                rawDescriptor = -1
            }
        }
    }

    deinit {
        if rawDescriptor >= 0 { _ = Glibc.close(rawDescriptor) }
    }
}
#endif
