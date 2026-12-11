//
//  LocalProxyDLLDetector.swift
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

/// Detects Windows system proxy DLLs placed alongside a game executable
/// (such as Universal Injector Framework's `winmm.dll`, translation patches,
/// or mod loaders like BepInEx's `winhttp.dll`).
///
/// On Windows, placing a proxy `winmm.dll` next to `game.exe` hijacks the DLL
/// load automatically. Wine defaults to its own builtin implementation unless
/// `WINEDLLOVERRIDES` specifies `n,b` (native then builtin), which silently
/// disables translation patches (character substitution, font hooks, etc.).
public enum LocalProxyDLLDetector {
    /// Non-graphics system DLLs commonly used as proxy/hook loaders beside a
    /// game executable. Graphics translation DLLs (`dxgi`, `d3d9`, `d3d11`,
    /// `d3d12`, `nvapi*`) are intentionally excluded so backend presets remain
    /// the sole authority for them.
    public static let knownProxyDLLNames: Set<String> = [
        "winmm",
        "version",
        "dinput8",
        "dsound",
        "msimg32",
        "lpk",
        "usp10",
        "winhttp",
        "dbghelp"
    ]

    /// Returns `.nativeThenBuiltin` (`n,b`) override entries for any known proxy
    /// DLLs found in the immediate directory of `executableURL`.
    ///
    /// Never emits overrides for executables living inside `drive_c/windows/` so
    /// Wine system binaries are unaffected.
    public static func detect(beside executableURL: URL) -> [DLLOverrideEntry] {
        let directory = executableURL.deletingLastPathComponent()
        let normalizedPath = directory.standardizedFileURL.path(percentEncoded: false).lowercased()
        if normalizedPath.contains("/drive_c/windows/") || normalizedPath.hasSuffix("/drive_c/windows") {
            return []
        }

        let fileManager = FileManager.default
        guard let entries = try? fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: [.isRegularFileKey],
            options: [.skipsHiddenFiles]
        )
        else {
            return []
        }

        var detected: Set<String> = []
        for fileURL in entries {
            guard fileURL.pathExtension.lowercased() == "dll" else { continue }
            let baseName = fileURL.deletingPathExtension().lastPathComponent.lowercased()
            guard knownProxyDLLNames.contains(baseName) else { continue }
            guard isRegularPEFile(at: fileURL) else { continue }
            detected.insert(baseName)
        }

        return detected.sorted().map { DLLOverrideEntry(dllName: $0, mode: .nativeThenBuiltin) }
    }

    private static func isRegularPEFile(at url: URL) -> Bool {
        let values = try? url.resourceValues(forKeys: [.isRegularFileKey])
        guard values?.isRegularFile == true else { return false }
        guard let handle = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? handle.close() }
        return handle.extract(UInt16.self, offset: 0) == 0x5A4D
    }
}
