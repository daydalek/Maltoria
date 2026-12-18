//
//  CaseInsensitivePath.swift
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

/// Cache stable parent *listings*, not permanent results for a pathname. Steam
/// can create or replace a mixed-case logs directory after startup.
private final class DirectoryListingCache: @unchecked Sendable {
    private struct Stamp: Equatable {
        let device: UInt64
        let inode: UInt64
        let modified: Date
    }

    private struct Cached {
        let stamp: Stamp
        let expires: ContinuousClock.Instant
        let entries: [String]
    }

    private let lock = NSLock()
    private var cache: [String: Cached] = [:]

    private func stamp(_ path: String) -> Stamp? {
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: path),
              let device = attributes[.systemNumber] as? NSNumber,
              let inode = attributes[.systemFileNumber] as? NSNumber,
              let modified = attributes[.modificationDate] as? Date
        else { return nil }
        return Stamp(device: device.uint64Value, inode: inode.uint64Value, modified: modified)
    }

    func entries(atPath path: String) -> [String]? {
        let before = stamp(path)
        let now = ContinuousClock.now
        lock.lock()
        if let before, let cached = cache[path], cached.stamp == before, cached.expires > now {
            lock.unlock()
            return cached.entries
        }
        cache.removeValue(forKey: path)
        lock.unlock()
        guard let entries = try? FileManager.default.contentsOfDirectory(atPath: path) else { return nil }
        if let before, before == stamp(path) {
            lock.lock()
            // Bound both the lifetime on coarse-timestamp volumes and memory
            // when browsing many unrelated installations.
            if cache.count >= 256 { cache.removeAll(keepingCapacity: true) }
            cache[path] = Cached(stamp: before, expires: now.advanced(by: .seconds(2)), entries: entries)
            lock.unlock()
        }
        return entries
    }
}

/// Resolves Windows and Wine prefix paths across case-sensitive POSIX filesystems.
public enum CaseInsensitivePath {
    /// Caches directory listings so repeated resolves do not re-enumerate the same parents.
    private static let listingCache = DirectoryListingCache()

    private static func directoryEntries(atPath path: String) -> [String]? {
        listingCache.entries(atPath: path)
    }

    public static func resolve(
        base: URL,
        components: [String],
        forceDirectoryLookup: Bool = false
    ) -> URL {
        let fileManager = FileManager.default
        var current = base
        for component in components where !component.isEmpty {
            let exact = current.appending(path: component)
            if !forceDirectoryLookup, fileManager.fileExists(atPath: exact.path(percentEncoded: false)) {
                current = exact
                continue
            }
            let parentPath = current.path(percentEncoded: false)
            guard let entries = directoryEntries(atPath: parentPath) else {
                current = exact
                continue
            }
            if entries.contains(component) {
                current = exact
                continue
            }
            let lowered = component.lowercased()
            if let match = entries.sorted().first(where: { $0.lowercased() == lowered }) {
                current = current.appending(path: match)
            } else {
                current = exact
            }
        }
        return current
    }

    public static func resolve(
        base: URL,
        relativePath: String,
        forceDirectoryLookup: Bool = false
    ) -> URL {
        let components = relativePath.split(separator: "/").map(String.init)
        return resolve(base: base, components: components, forceDirectoryLookup: forceDirectoryLookup)
    }
}
