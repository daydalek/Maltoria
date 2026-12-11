//
//  DotNetRuntimeCheck.swift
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

import Foundation

/// Pre-launch check for managed .NET executables running in bottles without
/// Wine Mono or a native .NET Framework runtime.
///
/// Maltoria suppresses Wine Mono installation during prefix bootstrap
/// (`mscoree,mshtml=d`), so a managed `.exe` launched via `wine start /unix`
/// prints `Wine Mono is not installed` and exits immediately while `start.exe`
/// still returns `0`. Detecting this before launch avoids a silent 120-second
/// launch timeout and gives the user an actionable message right away.
public enum DotNetRuntimeCheck {
    /// Returns `true` when the PE image at `url` has a non-empty CLR runtime
    /// header (`IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR`, data directory index 14).
    ///
    /// Supports both PE32 (`0x10B`) and PE32+ (`0x20B`) images. Returns `false`
    /// for non-PE files, unreadable files, or native (unmanaged) executables.
    public static func isDotNetAssembly(at url: URL) -> Bool {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? handle.close() }

        // DOS header: "MZ" magic and 4-byte PE header offset at 0x3C.
        guard let dosMagic = handle.extract(UInt16.self, offset: 0), dosMagic == 0x5A4D,
              let peOffset32 = handle.extract(UInt32.self, offset: 0x3C)
        else { return false }

        let peOffset = UInt64(peOffset32)
        guard let peSig = handle.extract(UInt32.self, offset: peOffset), peSig == 0x0000_4550,
              let sizeOfOptionalHeader = handle.extract(UInt16.self, offset: peOffset + 20),
              sizeOfOptionalHeader > 0
        else { return false }

        let optOffset = peOffset + 24
        guard let magic = handle.extract(UInt16.self, offset: optOffset) else { return false }

        let rvaCountOffset: UInt64
        let dataDirBaseOffset: UInt64
        switch magic {
        case 0x010B: // PE32
            rvaCountOffset = optOffset + 92
            dataDirBaseOffset = optOffset + 96
        case 0x020B: // PE32+
            rvaCountOffset = optOffset + 108
            dataDirBaseOffset = optOffset + 112
        default:
            return false
        }

        // Data directory index 14 is IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR (CLR header).
        let clrDirectoryIndex: UInt32 = 14
        let clrEntryRelativeEnd = (dataDirBaseOffset - optOffset) + UInt64(clrDirectoryIndex + 1) * 8
        guard UInt64(sizeOfOptionalHeader) >= clrEntryRelativeEnd,
              let numberOfRvaAndSizes = handle.extract(UInt32.self, offset: rvaCountOffset),
              numberOfRvaAndSizes > clrDirectoryIndex
        else { return false }

        let clrEntryOffset = dataDirBaseOffset + UInt64(clrDirectoryIndex) * 8
        guard let clrRVA = handle.extract(UInt32.self, offset: clrEntryOffset),
              let clrSize = handle.extract(UInt32.self, offset: clrEntryOffset + 4)
        else { return false }

        return clrRVA != 0 && clrSize != 0
    }

    /// Returns `true` when the bottle at `bottleURL` has either Wine Mono or a
    /// native Microsoft .NET Framework runtime installed.
    public static func hasManagedRuntime(in bottleURL: URL) -> Bool {
        let fileManager = FileManager.default
        let windowsDir = bottleURL.appending(path: "drive_c/windows")

        // 1. Wine Mono installed in the prefix: drive_c/windows/mono/mono-*/bin/
        let monoDir = windowsDir.appending(path: "mono")
        if let monoEntries = try? fileManager.contentsOfDirectory(
            at: monoDir, includingPropertiesForKeys: nil, options: [.skipsHiddenFiles]
        ) {
            for entry in monoEntries where entry.lastPathComponent.lowercased().hasPrefix("mono-") {
                let binDir = entry.appending(path: "bin")
                var isDir: ObjCBool = false
                if fileManager.fileExists(
                    atPath: binDir.path(percentEncoded: false), isDirectory: &isDir
                ), isDir.boolValue {
                    return true
                }
            }
        }

        // 2. Native Microsoft .NET Framework (dotnet40/dotnet48 or dotnet20/35)
        let dotNetMarkers = [
            "Microsoft.NET/Framework/v4.0.30319/clr.dll",
            "Microsoft.NET/Framework64/v4.0.30319/clr.dll",
            "Microsoft.NET/Framework/v2.0.50727/mscorwks.dll",
            "Microsoft.NET/Framework64/v2.0.50727/mscorwks.dll"
        ]
        for marker in dotNetMarkers {
            let path = windowsDir.appending(path: marker).path(percentEncoded: false)
            if fileManager.fileExists(atPath: path) {
                return true
            }
        }

        return false
    }

    /// Checks whether `executableURL` requires a .NET runtime that is missing
    /// from `bottleURL`. Returns a user-facing error description when blocked,
    /// or `nil` if the launch may proceed.
    public static func preflightError(for executableURL: URL, in bottleURL: URL) -> String? {
        guard isDotNetAssembly(at: executableURL), !hasManagedRuntime(in: bottleURL) else {
            return nil
        }
        return "\(executableURL.lastPathComponent) requires .NET / Wine Mono, which is not installed in this bottle. "
            + "Install dotnet48 via Winetricks, or launch the main game executable directly if this is a .NET launcher."
    }
}
