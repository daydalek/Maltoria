//
//  SteamGameLogWatcher.swift
//  WhiskyKit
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

import Darwin
import Foundation
import WhiskyCore

/// A log write is a hint to take a Windows process snapshot, not proof of exit.
/// Keep a cursor so Steam's unrelated status messages don't trigger Wine probes.
@MainActor
final class SteamGameLogWatcher {
    private let file: URL
    private let changed: (SteamGameLogEvent) -> Void
    private var source: DispatchSourceFileSystemObject?
    private var cursor: UInt64 = 0
    private var partial = Data()
    private var generation = 0
    private(set) var watchingFile = false

    init(logs: URL, changed: @escaping (SteamGameLogEvent) -> Void) {
        file = logs.appendingPathComponent("gameprocess_log.txt")
        self.changed = changed
        bind(initial: true)
    }

    func stop() {
        generation &+= 1
        source?.cancel()
        source = nil
        watchingFile = false
    }

    func repairIfNeeded() {
        if source == nil { bind(initial: false) }
    }

    private func bind(initial: Bool) {
        stop()
        partial.removeAll()
        let descriptor = open(file.path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
        var info = stat()
        if descriptor >= 0, fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG {
            watchingFile = true
            cursor = initial ? UInt64(info.st_size) : 0
            watch(descriptor)
            if !initial { readChanges(descriptor) }
            return
        }
        if descriptor >= 0 { close(descriptor) }
        // A first launch or log rotation can leave the file absent for a while.
        let directory = open(file.deletingLastPathComponent().path, O_EVTONLY | O_CLOEXEC)
        if directory >= 0 { watch(directory) }
    }

    private func watch(_ descriptor: Int32) {
        let events = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: descriptor, eventMask: [.write, .extend, .rename, .delete, .revoke], queue: .main
        )
        let token = generation
        let handle = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
        events.setCancelHandler { try? handle.close() }
        events.setEventHandler { [weak self] in
            guard let self, token == generation, let source else { return }
            if !source.data.isDisjoint(with: [.delete, .rename, .revoke]) {
                bind(initial: false)
            } else if watchingFile {
                readChanges(descriptor)
            } else if FileManager.default.fileExists(atPath: file.path) {
                bind(initial: false)
            }
        }
        source = events
        events.activate()
    }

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
            let line = String(bytes: partial[..<newline], encoding: .utf8)
            partial.removeSubrange(...newline)
            if let line, let event = SteamGameLogEvent(line[...]) { changed(event) }
        }
        if partial.count > limit { partial.removeAll() }
    }
}
