//
//  HitodeDirectory.swift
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

import Foundation
import WhiskyBridgeProtocol
import WhiskyCore

/// A local runner and its guest userland are selected and cleared together.
/// Inspection never runs the executable or changes files in the selection.
public enum HitodeDirectory {
    #if os(Linux)
    static let key = "linuxHitodeDirectory"
    #else
    static let key = "macHitodeDirectory"
    #endif
    static let win64Key = "hitodeWin64Directory"

    public static let requiredWine64Files = [
        "lib/wine/x86_64-windows/ntdll.dll", "lib/wine/x86_64-unix/ntdll.so",
        "lib/wine/x86_64-unix/win32u.so", "share/wine/nls/l_intl.nls"
    ]

    static func installation(at path: String) throws -> AdvRunInstallation {
        let files = FileManager.default
        func invalid() -> BridgeFailure {
            BridgeFailure(
                "invalid_hitode_directory",
                "Select a directory containing an executable native ARM64 adv-run and its Hitode Wine userland."
            )
        }
        guard path.hasPrefix("/"), !path.contains("\0"), path.utf8.count <= 4_096 else { throw invalid() }
        let root = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL
        var directory: ObjCBool = false
        guard files.fileExists(atPath: root.path, isDirectory: &directory), directory.boolValue else { throw invalid() }
        #if os(macOS)
        let target = "aarch64-apple-darwin"
        #else
        let target = "aarch64-unknown-linux-gnu"
        #endif
        let binaries = ["bin/adv-run", "adv-run", "target/release/adv-run", "target/\(target)/release/adv-run"]
        let wineRoots = [
            "wine11-sse-strip",
            "wine/win32",
            "win32",
            "wine",
            "share/adv-run/wine",
            "target/wine/wine11-sse-strip"
        ]
        let executable = binaries.lazy.map { root.appendingPathComponent($0).resolvingSymlinksInPath() }
            .first { url in
                guard (try? url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true,
                      files.isExecutableFile(atPath: url.path)
                else { return false }
                #if os(macOS)
                return isArmExecutable(url)
                #else
                guard let elf = LinuxWineHost.inspectELF(url) else { return false }
                return elf.isExecutableType && elf.is64Bit && elf.architecture == "aarch64"
                #endif
            }
        func userland(_ roots: [String], files: [String]) -> URL? {
            roots.lazy.map { root.appendingPathComponent($0, isDirectory: true).resolvingSymlinksInPath() }
                .first { dist in
                    files.allSatisfy {
                        let file = dist.appendingPathComponent($0).resolvingSymlinksInPath()
                        return (try? file.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true &&
                            FileManager.default.isReadableFile(atPath: file.path)
                    }
                }
        }
        guard let executable,
              let wine = userland(wineRoots, files: AdvRunInstaller.requiredWineFiles)
        else { throw invalid() }
        let wine64 = userland(
            ["wine64-dist", "wine/win64", "win64", "target/wine/wine64-dist"] + wineRoots,
            files: requiredWine64Files
        )
        return AdvRunInstallation(executableURL: executable, wineDistURL: wine, wine64DistURL: wine64, source: "custom")
    }

    #if os(macOS)
    // Accept a thin arm64 Mach-O or an arm64 executable slice in a universal binary.
    private static func isArmExecutable(_ url: URL) -> Bool {
        guard let file = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? file.close() }
        func executable(at offset: UInt64) throws -> Bool {
            try file.seek(toOffset: offset)
            guard let header = try file.read(upToCount: 32), header.count == 32 else { return false }
            return header.starts(with: [0xCF, 0xFA, 0xED, 0xFE, 12, 0, 0, 1])
                && header[12 ..< 16].elementsEqual([2, 0, 0, 0])
        }
        do {
            if try executable(at: 0) { return true }
            try file.seek(toOffset: 0)
            guard let header = try file.read(upToCount: 8), header.count == 8,
                  header.starts(with: [0xCA, 0xFE, 0xBA, 0xBE])
            else { return false }
            let count = header.suffix(4).reduce(0) { ($0 << 8) | Int($1) }
            guard (1 ... 64).contains(count), let table = try file.read(upToCount: count * 20),
                  table.count == count * 20
            else { return false }
            for index in stride(from: 0, to: table.count, by: 20) {
                guard table[index ..< index + 4].elementsEqual([1, 0, 0, 12]) else { continue }
                let offset = table[index + 8 ..< index + 12].reduce(UInt64(0)) { ($0 << 8) | UInt64($1) }
                if try executable(at: offset) { return true }
            }
        } catch { return false }
        return false
    }
    #endif

    // Policy also runs outside the main actor, alongside DefaultExecutionBackend.current().
    private static func selectionPreferences() -> (path: String?, win64: String?) {
        #if os(Linux)
        guard let data = try? Data(contentsOf: HostPaths.preferences()),
              let values = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        else { return (nil, nil) }
        return (values[key] as? String, values[win64Key] as? String)
        #else
        let values = UserDefaults(suiteName: DefaultExecutionBackend.preferencesDomain) ?? .standard
        return (values.string(forKey: key), values.string(forKey: win64Key))
        #endif
    }

    static func currentSelection() -> (path: String, win64: Bool)? {
        let values = selectionPreferences()
        guard let path = values.path, !path.isEmpty else { return nil }
        return (path, values.win64 == path)
    }

    public static var managedWin64Requested: Bool {
        AdvRunPlatform.isSupported && selectionPreferences().win64 == "managed"
    }

    public static func win64Enabled() -> Bool {
        guard AdvRunPlatform.canLaunch else { return false }
        if let selection = currentSelection() {
            return selection.win64 && (try? installation(at: selection.path).wine64DistURL) != nil
        }
        return managedWin64Requested && AdvRunRuntimeLocator.locate()?.wine64DistURL != nil
    }

    @MainActor static func savedPath(_ preferences: PreferencesService) throws -> String? {
        let values = try preferences.call("preferences.read", params: [:])
        return values.object?[key]?.string.flatMap { $0.isEmpty ? nil : $0 }
    }

    @MainActor public static func selectedInstallation(preferences: PreferencesService) throws -> AdvRunInstallation? {
        try savedPath(preferences).map { try installation(at: $0) }
    }

    @MainActor public static func call(
        _ method: String,
        params: [String: JSONValue],
        preferences: PreferencesService
    ) throws -> JSONValue {
        if method == "setup.advrun.setDirectory" {
            guard let raw = params["path"], raw == .null || raw.string != nil else {
                throw BridgeFailure("invalid_params", "Expected a directory path or null")
            }
            // Do not interpret an empty or missing string as an explicit reset.
            if raw.string == "" { throw BridgeFailure("invalid_hitode_directory", "Empty Hitode directory") }
            let path = raw.string ?? ""
            #if os(macOS)
            if raw == .null, let enabled = params["win64"]?.bool {
                guard try savedPath(preferences) == nil else {
                    throw BridgeFailure("invalid_params", "A custom Hitode directory is active")
                }
                _ = try preferences.call("preferences.setMany", params: ["values": .object([
                    win64Key: .string(enabled ? "managed" : "")
                ])])
                return try call("setup.advrun.status", params: [:], preferences: preferences)
            }
            #endif
            if let flag = params["win64"] {
                guard flag.bool != nil, !path.isEmpty, try savedPath(preferences) == path else {
                    throw BridgeFailure("invalid_params", "Expected the selected Hitode directory")
                }
            }
            let enabled = params["win64"]?.bool == true
            if enabled, try installation(at: path).wine64DistURL == nil {
                throw BridgeFailure(
                    "invalid_hitode_directory",
                    "The selected Hitode directory lacks a Wine64 distribution."
                )
            }
            _ = try preferences.call("preferences.setMany", params: ["values": .object([
                key: .string(path), win64Key: .string(enabled ? path : "")
            ])])
        }
        let values = try preferences.call("preferences.read", params: [:]).object
        let path = values?[key]?.string.flatMap { $0.isEmpty ? nil : $0 }
        let selected = path.flatMap { try? installation(at: $0) }
        return .object([
            "win64": .bool(path == nil ? values?[win64Key]?.string == "managed"
                : selected?.wine64DistURL != nil && values?[win64Key]?.string == path),
            "supported": .bool(true), "installed": .bool(selected != nil),
            "customDirectory": path.map(JSONValue.string) ?? .null,
            "path": selected.map { .string($0.executableURL.path) } ?? .null,
            "source": selected.map { .string($0.source) } ?? .null, "version": .null,
            "managed": .bool(false), "managedInstalled": .bool(false),
            "downloadConfigured": .bool(false), "repository": .string(AdvRunDownloadPlaceholder.repository)
        ])
    }
}
