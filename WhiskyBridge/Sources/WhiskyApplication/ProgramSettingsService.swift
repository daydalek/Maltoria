//
//  ProgramSettingsService.swift
//  WhiskyBridge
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

/// Shared storage for the complete GPUI program-settings sheet.
@MainActor
public enum ProgramSettingsService {
    public static let methods = ["programs.settings.read", "programs.settings.set"]

    public static func call(
        _ method: String, params: [String: JSONValue], workspace: ApplicationWorkspace,
        defaults: JSONValue? = nil
    ) async throws -> JSONValue {
        guard methods.contains(method) else { throw BridgeFailure(
            "method_unavailable",
            "Unknown program settings method"
        ) }
        let container = try workspace.resolve(params)
        let executable = try params.path("executable")
        guard executable.pathExtension.lowercased() == "exe" else {
            throw BridgeFailure("invalid_params", "Expected an .exe path: executable")
        }
        let defaultValues: JSONValue = if let defaults {
            defaults
        } else {
            try await containerDefaults(container)
        }
        let locations = ProgramStorageLayout.locations(for: executable, containerURL: container)
        let raw = try HostFileLock().withExclusiveLock(at: locations.identity.appendingPathExtension("lock")) {
            let source = FileManager.default.fileExists(atPath: locations.identity.path) ? locations
                .identity : locations.legacy
            var raw = try load(source)
            try validateStored(raw)
            if method == "programs.settings.set" {
                guard let patch = params["patch"]?.object else { throw BridgeFailure(
                    "invalid_params",
                    "Expected patch object"
                ) }
                try ProgramSettingsCodec.patch(patch, into: &raw)
                let data = try PropertyListSerialization.data(fromPropertyList: raw, format: .xml, options: 0)
                try data.write(to: locations.identity, options: .atomic)
            }
            return raw
        }
        let metadataIdentity = params["metadataIdentity"]?.string
        let resolution = ExecutionBackendPolicy.resolve(
            raw: raw,
            defaultBackend: DefaultExecutionBackend.current(),
            hasBeenRun: ExecutionBackendPolicy.hasBeenRun(
                executable: executable,
                containerURL: container,
                metadataIdentity: metadataIdentity
            ),
            executableIs64Bit: ExecutionBackendPolicy.is64BitExecutable(at: executable)
        )
        let backend = resolution.backend
        let advRunSettings = (raw["advRunSettings"] as? [String: Any]).map(AdvRunSettings.from(plist:))
        var payload: [String: JSONValue] = try [
            "container": .string(container.path), "executable": .string(executable.path),
            "programName": .string(executable.lastPathComponent),
            "locale": .string(ContainerConfiguration.locales.first { $0.0 == raw["locale"] as? String }?.0 ?? ""),
            "arguments": .string(raw["arguments"] as? String ?? ""),
            "environment": .object((raw["environment"] as? [String: String] ?? [:]).mapValues(JSONValue.string)),
            "defaults": defaultValues, "available": .bool(FileManager.default.fileExists(atPath: executable.path)),
            "overrides": (raw["overrides"] as? [String: Any]).map(ProgramSettingsCodec.overrides) ?? .null,
            "executionBackend": .string(backend.rawValue),
            "advRunSettings": advRunSettings?.wireValue() ?? .null
        ]
        if let storedURL = raw["lastLogFileURL"] {
            let data = try PropertyListSerialization.data(fromPropertyList: storedURL, format: .binary, options: 0)
            let url = try PropertyListDecoder().decode(URL.self, from: data)
            payload["lastLogFile"] = .string(url.path)
        }
        if let date = raw["lastDiagnosisDate"] as? Date {
            payload["lastDiagnosisDate"] = .integer(Int64(date.timeIntervalSince1970))
        }
        payload["legacyFullscreenDismissed"] = .bool(raw["legacyFullscreenDismissed"] as? Bool ?? false)
        payload["displayModeChangeFailed"] = .bool(
            backend == .wine
                ? ((try? displayModeChangeFailed(executable: executable, containerURL: container)) ?? false)
                : false
        )
        let containerMetadata = (try? load(container.appendingPathComponent("Metadata.plist"))) ?? [:]
        let shareHitodeUserData = (containerMetadata["wineConfig"] as? [String: Any])?["shareHitodeUserData"] as? Bool
            ?? false
        let nativeD3dx9Dlls: [String]
        let directDrawGdiSuggested: Bool
        if backend == .wine {
            nativeD3dx9Dlls = NativeD3DX9Detector.detect(
                executable: executable,
                containerURL: container,
                programRaw: raw,
                containerMetadata: containerMetadata
            )
            directDrawGdiSuggested = DirectDrawGDIDetector.detect(
                executable: executable,
                programRaw: raw,
                containerMetadata: containerMetadata
            )
        } else {
            nativeD3dx9Dlls = []
            directDrawGdiSuggested = false
        }
        payload["nativeEngineID"] = resolution.nativeEngineID.map(JSONValue.string) ?? .null
        payload["executionBackendInherited"] = .bool(resolution.inherited)
        payload["hitodeBitnessFallback"] = .bool(resolution.hitodeBitnessFallback)
        payload["shareHitodeUserData"] = .bool(shareHitodeUserData)
        payload["nativeD3dx9Dismissed"] = .bool(raw["nativeD3dx9Dismissed"] as? Bool ?? false)
        payload["nativeD3dx9Dlls"] = .array(nativeD3dx9Dlls.map(JSONValue.string))
        payload["directDrawGdiDismissed"] = .bool(raw["directDrawGdiDismissed"] as? Bool ?? false)
        payload["directDrawGdiSuggested"] = .bool(directDrawGdiSuggested)
        return .object(payload)
    }

    public struct NativeLaunchSettings: Sendable {
        public let executionBackend: ExecutionBackend
        public let nativeEngineID: String?
        public let locale: String
        public let arguments: String
        public let environment: [String: String]
        public let advRunSettings: AdvRunSettings
        /// The backend was filled in from the app default and is not stored yet.
        public let inheritedDefault: Bool
        /// Hitode was the default and the executable is 64-bit, so Wine is used.
        public let hitodeBitnessFallback: Bool

        public init(
            executionBackend: ExecutionBackend = .wine,
            nativeEngineID: String?,
            locale: String = "",
            arguments: String,
            environment: [String: String],
            advRunSettings: AdvRunSettings = AdvRunSettings(),
            inheritedDefault: Bool = false,
            hitodeBitnessFallback: Bool = false
        ) {
            self.executionBackend = executionBackend
            self.nativeEngineID = nativeEngineID
            self.locale = locale
            self.arguments = arguments
            self.environment = environment
            self.advRunSettings = advRunSettings
            self.inheritedDefault = inheritedDefault
            self.hitodeBitnessFallback = hitodeBitnessFallback
        }
    }

    public nonisolated static func nativeLaunchSettings(
        executable: URL,
        containerURL: URL,
        metadataIdentity: String? = nil,
        defaultBackend: DefaultExecutionBackend? = nil
    ) -> NativeLaunchSettings {
        let locations = ProgramStorageLayout.locations(for: executable, containerURL: containerURL)
        let source = FileManager.default.fileExists(atPath: locations.identity.path)
            ? locations.identity : locations.legacy
        let raw = (try? load(source)) ?? [:]
        return resolveNativeSettings(
            raw: raw, executable: executable, containerURL: containerURL,
            metadataIdentity: metadataIdentity, defaultBackend: defaultBackend
        )
    }

    /// Unlike a launch fallback, save ownership cannot silently treat an
    /// unreadable or future backend configuration as Wine.
    static func saveContextSettings(
        executable: URL, containerURL: URL, metadataIdentity: String
    ) throws -> NativeLaunchSettings {
        let paths = ProgramStorageLayout.locations(for: executable, containerURL: containerURL)
        let raw = try load(FileManager.default.fileExists(atPath: paths.identity.path) ? paths.identity : paths.legacy)
        try validateStored(raw)
        // Ordinary launch tolerates malformed legacy settings; save ownership may not
        // silently switch a configured external directory to the managed default.
        if let directory = (raw["advRunSettings"] as? [String: Any])?["dataDirectory"] {
            guard let value = directory as? String, value.utf8.count <= 4_096,
                  !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, !value.contains("\0")
            else { throw BridgeFailure("invalid_settings", "Invalid stored advRunSettings.dataDirectory") }
        }
        if let backend = raw["executionBackend"] as? String, ExecutionBackend(rawValue: backend) == nil {
            throw BridgeFailure("invalid_settings", "Unknown save backend")
        }
        return resolveNativeSettings(
            raw: raw, executable: executable, containerURL: containerURL,
            metadataIdentity: metadataIdentity, defaultBackend: nil
        )
    }

    private nonisolated static func resolveNativeSettings(
        raw: [String: Any], executable: URL, containerURL: URL,
        metadataIdentity: String?, defaultBackend: DefaultExecutionBackend?
    ) -> NativeLaunchSettings {
        let resolution = ExecutionBackendPolicy.resolve(
            raw: raw,
            defaultBackend: defaultBackend ?? DefaultExecutionBackend.current(),
            hasBeenRun: ExecutionBackendPolicy.hasBeenRun(
                executable: executable,
                containerURL: containerURL,
                metadataIdentity: metadataIdentity
            ),
            executableIs64Bit: ExecutionBackendPolicy.is64BitExecutable(at: executable)
        )
        let advRun = (raw["advRunSettings"] as? [String: Any]).map(AdvRunSettings.from(plist:)) ?? AdvRunSettings()
        return NativeLaunchSettings(
            executionBackend: resolution.backend,
            nativeEngineID: resolution.nativeEngineID,
            locale: raw["locale"] as? String ?? "",
            arguments: raw["arguments"] as? String ?? "",
            environment: raw["environment"] as? [String: String] ?? [:],
            advRunSettings: advRun,
            inheritedDefault: resolution.inherited,
            hitodeBitnessFallback: resolution.hitodeBitnessFallback
        )
    }

    /// Record the backend a first launch actually used so a later change to
    /// the app default does not move a game that has already run.
    public nonisolated static func pinResolvedBackend(
        executable: URL,
        containerURL: URL,
        backend: ExecutionBackend,
        nativeEngineID: String?
    ) {
        let locations = ProgramStorageLayout.locations(for: executable, containerURL: containerURL)
        let url = locations.identity
        try? HostFileLock().withExclusiveLock(at: url.appendingPathExtension("lock")) {
            // A legacy `<exe>.plist` is still the settings document until the
            // identity file exists. Seeding from it keeps arguments, locale,
            // and overrides when the pin creates that file.
            let source = FileManager.default.fileExists(atPath: url.path) ? url : locations.legacy
            var raw = (try? load(source)) ?? [:]
            raw["executionBackendPinned"] = true
            switch backend {
            case .wine:
                raw.removeValue(forKey: "executionBackend")
                raw.removeValue(forKey: "nativeEngineID")
            case .advRun:
                raw["executionBackend"] = ExecutionBackend.advRun.rawValue
                raw.removeValue(forKey: "nativeEngineID")
            case .native:
                raw["executionBackend"] = ExecutionBackend.native.rawValue
                if let id = nativeEngineID?.trimmingCharacters(in: .whitespacesAndNewlines), !id.isEmpty {
                    raw["nativeEngineID"] = id
                }
            }
            let data = try PropertyListSerialization.data(fromPropertyList: raw, format: .xml, options: 0)
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
            try data.write(to: url, options: .atomic)
        }
    }

    nonisolated static func load(_ source: URL) throws -> [String: Any] {
        guard FileManager.default.fileExists(atPath: source.path) else { return [:] }
        guard try (source.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0) <= 16 * 1_024 * 1_024,
              let raw = try PropertyListSerialization
              .propertyList(from: Data(contentsOf: source), format: nil) as? [String: Any]
        else { throw BridgeFailure("invalid_settings", "Program storage is unreadable or too large") }
        return raw
    }

    /// The newest run-history entry's failed display-mode flag, stamped by the
    /// launch layer when `ChangeDisplaySettings` rejects a mode. A clean latest
    /// run clears the suggestion even when older runs failed.
    private static func displayModeChangeFailed(executable: URL, containerURL: URL) throws -> Bool {
        let url = containerURL.appendingPathComponent("Program Settings")
            .appendingPathComponent(executable.lastPathComponent)
            .appendingPathExtension("run-history.plist")
        let raw = try load(url)
        guard let entries = raw["entries"] as? [[String: Any]], let latest = entries.last else {
            return false
        }
        return latest["displayModeChangeFailed"] as? Bool ?? false
    }

    private static func validateStored(_ raw: [String: Any]) throws {
        for key in ["arguments", "locale", "executionBackend"] where raw[key] != nil {
            guard raw[key] is String else { throw BridgeFailure("invalid_settings", "Invalid stored \(key)") }
        }
        if let pinned = raw["executionBackendPinned"], !(pinned is Bool) {
            throw BridgeFailure("invalid_settings", "Invalid stored executionBackendPinned")
        }
        if let environment = raw["environment"], !(environment is [String: String]) {
            throw BridgeFailure("invalid_settings", "Invalid stored environment")
        }
        if let advRun = raw["advRunSettings"], !(advRun is [String: Any]) {
            throw BridgeFailure("invalid_settings", "Invalid stored advRunSettings")
        }
        if let overrides = raw["overrides"] {
            guard let object = overrides as? [String: Any] else { throw BridgeFailure(
                "invalid_settings",
                "Invalid stored overrides"
            ) }
            _ = try ProgramSettingsCodec.overrides(object)
        }
    }

    private static func containerDefaults(_ container: URL) async throws -> JSONValue {
        let fields = ContainerConfiguration.fields
        let file = ConfigurationFile(url: container.appendingPathComponent("Metadata.plist"), locking: HostFileLock())
        let values = try await file.values(for: fields)
        var payload: [String: JSONValue] = [:]
        for key in ProgramSettingsCodec.keys {
            guard let value = values[key] else { continue }
            switch value {
            case let .boolean(flag): payload[key] = .bool(flag)
            case let .text(text): payload[key] = .string(text)
            case let .integer(number): payload[key] = .integer(Int64(number))
            }
        }
        let metadata = try load(container.appendingPathComponent("Metadata.plist"))
        payload["dllOverrides"] = try ProgramSettingsCodec.wire(metadata["customDLLOverrides"] ?? [])
        return .object(payload)
    }
}
