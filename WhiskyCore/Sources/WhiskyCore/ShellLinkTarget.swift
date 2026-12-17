//
//  ShellLinkTarget.swift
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

/// Resolves the local target of a Windows `.lnk` shortcut inside a bottle.
///
/// Installers create desktop and Start Menu shortcuts pointing at the program
/// they installed. Reading that target is how Maltoria finds the client an
/// installer produced without guessing from file names. Only the Shell Link
/// `LinkInfo` local target path is read; links without one resolve to `nil`.
public enum ShellLinkTarget {
    /// Returns the target executable of `linkURL`, mapped into `bottleURL`.
    ///
    /// Returns `nil` when the shortcut has no local target or is malformed.
    public static func resolve(linkURL: URL, bottleURL: URL) -> URL? {
        guard let data = try? Data(contentsOf: linkURL), data.count >= 0x4C else { return nil }
        guard let headerSize = uint32(data, at: 0), headerSize >= 0x4C,
              headerSize <= UInt32(data.count),
              let flags = uint32(data, at: 0x14)
        else { return nil }

        var offset = Int(headerSize)
        if flags & 0x01 != 0 {
            guard let idListSize = uint16(data, at: offset),
                  offset + 2 + Int(idListSize) <= data.count
            else { return nil }
            offset += 2 + Int(idListSize)
        }
        guard flags & 0x02 != 0,
              let linkInfoSize = uint32(data, at: offset), linkInfoSize >= 0x1C,
              let linkInfoHeaderSize = uint32(data, at: offset + 4),
              let linkInfoFlags = uint32(data, at: offset + 8),
              linkInfoFlags & 0x01 != 0
        else { return nil }

        func string(offsetField: Int, wide: Bool) -> String? {
            guard let relative = uint32(data, at: offset + offsetField), relative != 0 else { return nil }
            let start = offset + Int(relative)
            guard start < data.count else { return nil }
            return wide ? utf16String(data, from: start) : ansiString(data, from: start)
        }

        let wideHeader = linkInfoHeaderSize >= 0x24
        let base = (wideHeader ? string(offsetField: 28, wide: true) : nil)
            ?? string(offsetField: 16, wide: false)
        guard let base, !base.isEmpty else { return nil }
        let suffix = (wideHeader ? string(offsetField: 32, wide: true) : nil)
            ?? string(offsetField: 24, wide: false)
        return windowsPath(base + (suffix ?? ""), bottleURL: bottleURL)
    }
}

private extension ShellLinkTarget {
    static func windowsPath(_ raw: String, bottleURL: URL) -> URL? {
        let path = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "\\", with: "/")
        guard path.count >= 3, path[path.index(after: path.startIndex)] == ":" else { return nil }
        let drive = path.prefix(1).lowercased()
        var rest = String(path.dropFirst(2))
        if rest.hasPrefix("/") { rest.removeFirst() }
        guard !rest.isEmpty else { return nil }
        let base: URL = switch drive {
        case "c": bottleURL.appendingPathComponent("drive_c", isDirectory: true)
        case "z": URL(fileURLWithPath: "/", isDirectory: true)
        default: bottleURL.appendingPathComponent("dosdevices/\(drive):", isDirectory: true)
        }
        return base.appendingPathComponent(rest)
    }

    static func uint16(_ data: Data, at offset: Int) -> UInt16? {
        guard offset >= 0, offset + 2 <= data.count else { return nil }
        return UInt16(data[offset]) | UInt16(data[offset + 1]) << 8
    }

    static func uint32(_ data: Data, at offset: Int) -> UInt32? {
        guard offset >= 0, offset + 4 <= data.count else { return nil }
        return UInt32(data[offset])
            | UInt32(data[offset + 1]) << 8
            | UInt32(data[offset + 2]) << 16
            | UInt32(data[offset + 3]) << 24
    }

    static func ansiString(_ data: Data, from start: Int) -> String? {
        let end = data[start...].firstIndex(of: 0) ?? data.endIndex
        let bytes = data[start ..< end]
        return String(data: bytes, encoding: .windowsCP1252)
            ?? String(data: bytes, encoding: .isoLatin1)
    }

    static func utf16String(_ data: Data, from start: Int) -> String? {
        var end = start
        while end + 1 < data.count {
            if data[end] == 0, data[end + 1] == 0 { break }
            end += 2
        }
        return String(data: data[start ..< end], encoding: .utf16LittleEndian)
    }
}
