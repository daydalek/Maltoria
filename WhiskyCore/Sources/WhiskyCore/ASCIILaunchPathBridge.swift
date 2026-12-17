//
//  ASCIILaunchPathBridge.swift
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

/// Bridges game directories unsafe for Win32 or ANSI APIs through a stable, pure-ASCII symlink.
///
/// Older Win32 games (such as KiriKiri 2) resolve their own directory via ANSI
/// APIs (`GetModuleFileNameA`, `CreateFileA`), which break when launched under
/// a mismatched locale. Even when the path fits the active locale's ANSI
/// codepage (for example Hiragana under `zh_CN` / CP936), Detours-based
/// patch launchers inject the full ANSI DLL path into the target process's PE
/// import table, and Wine's `ntdll` `build_import_name()` converts PE import
/// descriptors with `ascii_to_unicode()` (7-bit ASCII only), causing
/// `STATUS_DLL_NOT_FOUND` (`c0000135`). Bridging every non-ASCII directory
/// through a pure-ASCII symlink avoids both failure modes.
public enum ASCIILaunchPathBridge {
    /// Resolves the executable URL to pass to Wine.
    ///
    /// The ASCII compatibility preference only controls encoding workarounds.
    /// Win32-reserved characters require a link regardless of that preference.
    public static func resolve(
        executableURL: URL,
        bottleURL: URL,
        locale: String?,
        enabled: Bool = true,
        fileManager: FileManager = .default
    ) -> URL {
        let directoryURL = executableURL.deletingLastPathComponent().standardizedFileURL
        let directoryPath = directoryURL.path
        guard containsReservedCharacters(directoryPath) || (enabled && !isPureASCII(directoryPath)) else {
            return executableURL
        }

        let canonicalDir = directoryURL.resolvingSymlinksInPath().path
        let linksRoot = linksRootDirectory(bottleURL: bottleURL)
        let hash = String(LibraryStorageLayout.sha256(Data(canonicalDir.utf8)).prefix(16))
        let linkURL = linksRoot.appendingPathComponent(hash, isDirectory: true)

        do {
            try fileManager.createDirectory(at: linksRoot, withIntermediateDirectories: true)
            if let existingTarget = try? fileManager.destinationOfSymbolicLink(atPath: linkURL.path) {
                if existingTarget == canonicalDir {
                    return linkURL.appendingPathComponent(executableURL.lastPathComponent)
                }
                try? fileManager.removeItem(at: linkURL)
            } else if fileManager.fileExists(atPath: linkURL.path) {
                return executableURL
            }
            try fileManager.createSymbolicLink(atPath: linkURL.path, withDestinationPath: canonicalDir)
            return linkURL.appendingPathComponent(executableURL.lastPathComponent)
        } catch {
            return executableURL
        }
    }

    /// Unix allows literal wildcards such as the star in "eden*". Wine's
    /// start /unix passes the converted path to Win32 shell APIs, where these
    /// and other reserved characters cannot name ordinary directory entries.
    public static func needsBridge(directoryPath: String, locale _: String?) -> Bool {
        !isPureASCII(directoryPath) || containsReservedCharacters(directoryPath)
    }

    private static func containsReservedCharacters(_ directoryPath: String) -> Bool {
        directoryPath.rangeOfCharacter(
            from: CharacterSet(charactersIn: #"<>:"\|?*"#).union(.controlCharacters)
        ) != nil
    }

    /// Returns `true` when every UTF-8 byte of `path` is 7-bit ASCII.
    public static func isPureASCII(_ path: String) -> Bool {
        path.utf8.allSatisfy { $0 < 0x80 }
    }

    private static func linksRootDirectory(bottleURL: URL) -> URL {
        let preferred = bottleURL
            .appendingPathComponent("drive_c", isDirectory: true)
            .appendingPathComponent("MaltoriaLinks", isDirectory: true)
        if !needsBridge(directoryPath: preferred.path, locale: nil) {
            return preferred
        }
        return URL(fileURLWithPath: "/tmp/maltoria-launch-links", isDirectory: true)
    }
}
