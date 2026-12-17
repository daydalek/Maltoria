//
//  StartupLogFailureDetector.swift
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

/// Detects unambiguous immediate-death startup errors from a Wine launch log.
///
/// `wine start /unix <exe>` frequently exits with status `0` even when the
/// launched child process fails immediately (for example because Wine Mono is
/// missing or a required DLL cannot be imported). Without fast-fail detection,
/// ``LibraryRuntimeController`` waits for the full 120-second launch timeout
/// while the UI spins on "Launching…".
public enum StartupLogFailureDetector {
    /// Reads up to the last 64 KiB of `logFileURL` and returns a concise,
    /// actionable error message if a known fatal startup error is present.
    public static func detectFatalError(in logFileURL: URL) -> String? {
        let maxBytes = 64 * 1_024
        guard let handle = try? FileHandle(forReadingFrom: logFileURL) else { return nil }
        defer { try? handle.close() }

        guard let end = try? handle.seekToEnd() else { return nil }
        let start = end > UInt64(maxBytes) ? end - UInt64(maxBytes) : 0
        try? handle.seek(toOffset: start)

        guard let data = try? handle.readToEnd(), !data.isEmpty else { return nil }
        // swiftlint:disable:next optional_data_string_conversion
        let text = String(decoding: data, as: UTF8.self)

        return detectFatalError(inLogText: text)
    }

    /// Pure text-based detector (unit-testable without disk I/O).
    public static func detectFatalError(inLogText text: String) -> String? {
        // 1. Missing Wine Mono / .NET CLR runtime
        if text.contains("Wine Mono is not installed") {
            return "Wine Mono / .NET runtime is not installed in this bottle. "
                + "Install dotnet48 via Winetricks, "
                + "or launch the main game executable directly if this is a .NET launcher."
        }

        // 2. Missing required DLL import (e.g. err:module:import_dll Library foo.dll ... not found)
        if text.contains("import_dll") {
            for line in text.split(whereSeparator: \.isNewline) where line.contains("err:module:import_dll") {
                if let dll = extractMissingImportDLL(from: String(line)) {
                    return "Missing required DLL: \(dll). "
                        + "Check DLL overrides or install the required runtime via Winetricks."
                }
            }
        }

        // 3. Wine failed to load the binary itself (e.g. wine: could not load ..., status c0000135)
        if text.contains("wine: could not load ") {
            for line in text.split(whereSeparator: \.isNewline) where line.contains("wine: could not load ") {
                let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.contains("status c") {
                    return "Wine could not load the executable (\(trimmed))."
                }
            }
        }

        return nil
    }

    private static func extractMissingImportDLL(from line: String) -> String? {
        // Format: "00fc:err:module:import_dll Library MSVCR120.dll (which is needed by ...) not found"
        guard line.contains("not found"),
              let range = line.range(of: "Library ")
        else { return nil }
        let remainder = line[range.upperBound...]
        let dllToken = remainder.prefix { !$0.isWhitespace }
        return dllToken.isEmpty ? nil : String(dllToken)
    }
}
