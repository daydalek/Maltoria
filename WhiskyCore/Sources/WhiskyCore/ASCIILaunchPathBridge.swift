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
#if canImport(CoreFoundation)
    import CoreFoundation
#endif

/// Bridges non-ASCII game directories through a stable, pure-ASCII symlink when
/// the active Wine locale's ANSI codepage cannot represent the real path.
///
/// Older Win32 games (such as KiriKiri 2) resolve their own directory via ANSI
/// APIs (`GetModuleFileNameA`, `CreateFileA`). When launched with a mismatched
/// locale—for example `ja_JP.UTF-8` (CP932 / Shift-JIS) on a Simplified Chinese
/// folder path—unrepresentable characters turn into `?` and startup fails.
public enum ASCIILaunchPathBridge {
    /// Resolves the executable URL to pass to Wine.
    ///
    /// Returns `executableURL` unchanged when bridging is disabled, when the
    /// parent directory is already representable in the active locale's ANSI
    /// codepage, or if symlink creation fails.
    public static func resolve(
        executableURL: URL,
        bottleURL: URL,
        locale: String?,
        enabled: Bool = true,
        fileManager: FileManager = .default
    ) -> URL {
        guard enabled else { return executableURL }
        let directoryURL = executableURL.deletingLastPathComponent().standardizedFileURL
        let directoryPath = directoryURL.path
        guard !isPureASCII(directoryPath) else { return executableURL }
        guard needsBridge(directoryPath: directoryPath, locale: locale) else {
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

    /// Returns `true` when `directoryPath` contains characters that cannot be
    /// losslessly encoded in the Windows ANSI codepage implied by `locale`.
    public static func needsBridge(directoryPath: String, locale: String?) -> Bool {
        guard !isPureASCII(directoryPath) else { return false }
        let effectiveLocale = normalizedLocale(locale)
        #if canImport(CoreFoundation)
            guard let encoding = windowsANSIEncoding(for: effectiveLocale) else {
                return false
            }
            return directoryPath.data(using: encoding, allowLossyConversion: false) == nil
        #else
            // On Linux, Foundation lacks CoreFoundation's DOS/Windows codepage
            // tables. Bridge whenever a locale override is explicitly set on a
            // non-ASCII path so cross-locale launches stay safe.
            return !effectiveLocale.isEmpty
        #endif
    }

    /// Returns `true` when every UTF-8 byte of `path` is 7-bit ASCII.
    public static func isPureASCII(_ path: String) -> Bool {
        path.utf8.allSatisfy { $0 < 0x80 }
    }

    private static func normalizedLocale(_ locale: String?) -> String {
        let trimmed = (locale ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            return trimmed
        }
        return Locale.current.identifier
    }

    private static func linksRootDirectory(bottleURL: URL) -> URL {
        let preferred = bottleURL
            .appendingPathComponent("drive_c", isDirectory: true)
            .appendingPathComponent("MaltoriaLinks", isDirectory: true)
        if isPureASCII(preferred.path) {
            return preferred
        }
        return URL(fileURLWithPath: "/tmp/maltoria-launch-links", isDirectory: true)
    }

    #if canImport(CoreFoundation)
        private static func windowsANSIEncoding(for locale: String) -> String.Encoding? {
            let lowered = locale
                .replacingOccurrences(of: "-", with: "_")
                .lowercased()
            if lowered.hasPrefix("ru") || lowered.hasPrefix("uk") || lowered.hasPrefix("be") {
                return .windowsCP1251
            }
            if lowered.hasPrefix("en") || lowered.hasPrefix("de") || lowered.hasPrefix("fr")
                || lowered.hasPrefix("es") || lowered.hasPrefix("it") || lowered == "c"
                || lowered.hasPrefix("c.") || lowered == "posix" {
                return .windowsCP1252
            }
            let cfEncoding: CFStringEncoding?
            if lowered.hasPrefix("ja") {
                cfEncoding = CFStringEncoding(CFStringEncodings.dosJapanese.rawValue)
            } else if lowered.hasPrefix("zh_tw") || lowered.hasPrefix("zh_hk") || lowered.hasPrefix("zh_hant") {
                cfEncoding = CFStringEncoding(CFStringEncodings.dosChineseTrad.rawValue)
            } else if lowered.hasPrefix("zh") {
                cfEncoding = CFStringEncoding(CFStringEncodings.dosChineseSimplif.rawValue)
            } else if lowered.hasPrefix("ko") {
                cfEncoding = CFStringEncoding(CFStringEncodings.dosKorean.rawValue)
            } else {
                cfEncoding = nil
            }
            guard let cfEncoding else { return nil }
            let nsEncoding = CFStringConvertEncodingToNSStringEncoding(cfEncoding)
            guard nsEncoding != UInt(kCFStringEncodingInvalidId) else { return nil }
            return String.Encoding(rawValue: nsEncoding)
        }
    #endif
}
