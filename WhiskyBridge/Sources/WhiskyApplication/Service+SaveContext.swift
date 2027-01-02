//
//  Service+SaveContext.swift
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

extension ApplicationService {
    /// A read-only projection for an explicit save operation, not extra work
    /// on library scans. Never return launch environment, arguments or scraping caches.
    func saveContext(_ params: [String: JSONValue]) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        let file = LibraryStorageLayout.metadata(for: entry)
        let record: GameMetadataRecord? = if FileManager.default.fileExists(atPath: file.path) {
            try GameMetadataRecord.decode(ApplicationWorkspace.read(file))
        } else {
            nil
        }
        let metadata = record?.resolved().metadata
        let launchOptions = try LibraryLaunchOptions.load(bottleURL: entry.bottleURL)
        let selected = launchOptions.options(for: entry).multiExecutable
            ? launchOptions.resolvedLastExecutable(for: entry) : nil
        let executable = CompositeRuntimeDriver.targetExecutableURL(for: entry, override: selected)
        let settings = try executable.map {
            try ProgramSettingsService.saveContextSettings(
                executable: $0,
                containerURL: entry.bottleURL,
                metadataIdentity: entry.metadataIdentity
            )
        }
        let bottle = try ProgramSettingsService.load(entry.bottleURL.appendingPathComponent("Metadata.plist"))
        let containerName = (bottle["info"] as? [String: Any])?["name"] as? String
        let machine = executable.flatMap { ExecutionBackendPolicy.pe64Machine(at: $0) }
        let (backend, scope) = try Self.saveScope(
            for: entry, settings: settings,
            sharing: (bottle["wineConfig"] as? [String: Any])?["shareHitodeUserData"] as? Bool == true
                && machine == nil
        )
        let activePrefix: String?
        if backend == "wine" {
            activePrefix = entry.bottleURL.path
        } else if backend.hasPrefix("adv-run"), let scope {
            let data = URL(fileURLWithPath: scope, isDirectory: true)
            activePrefix = machine == 0x8664 ? data.appendingPathComponent("wine64-prefix").path
                : data.deletingLastPathComponent().appendingPathComponent("wine").path
        } else { activePrefix = nil }
        let profileUser: String? = if backend == "wine" {
            HitodeUserDataSharing.detectWineUserName(bottleURL: entry.bottleURL)
        } else if backend.hasPrefix("adv-run") { "Player" } else { nil }
        let steamID: String? = if case let .steam(appID) = entry.launch { String(appID) } else { nil }
        func optional(_ value: String?) -> JSONValue {
            guard let value, !value.isEmpty else { return .null }
            return .string(value)
        }
        return .object([
            "key": .object(["container": .string(entry.bottleURL.path), "entry": .string(entry.id)]),
            "work": .object([
                "title": .string(metadata?.title.nonemptySaveValue ?? entry.name),
                "original_title": optional(metadata?.originalTitle),
                "developer": optional(metadata?.developer),
                "bindings": .object((record?.bindings ?? [:]).mapValues(JSONValue.string)),
                "launch_steam_app_id": optional(steamID), "source": .string(entry.source.rawValue)
            ]),
            "container_name": .string(containerName ?? entry.bottleURL.lastPathComponent),
            "executable": optional(executable?.path), "game_directory": optional(entry.gameDirectoryURL?.path),
            "profile_user": optional(profileUser), "active_prefix": optional(activePrefix), "backend": .string(backend), "scope_path": optional(scope), "account": .null
        ])
    }

    private static func saveScope(
        for entry: LibraryEntry,
        settings: ProgramSettingsService.NativeLaunchSettings?,
        sharing: Bool
    ) throws -> (String, String?) {
        guard let settings else {
            let hasGameDir = entry.gameDirectoryURL.map { FileManager.default.fileExists(atPath: $0.path) } ?? false
            let hasContext = hasGameDir || FileManager.default.fileExists(atPath: entry.bottleURL.path)
            return (entry.source == .folder && !hasContext ? "unknown" : "wine", nil)
        }
        switch settings.executionBackend {
        case .wine: return ("wine", nil)
        case .native:
            guard let engine = settings.nativeEngineID,
                  DefaultExecutionBackend.isValidPreference("native:" + engine)
            else {
                throw BridgeFailure("invalid_settings", "Unknown native save engine")
            }
            return ("native:" + engine, nil)
        case .advRun:
            if let custom = settings.advRunSettings.dataDirectory, !custom.isEmpty {
                let path = URL(fileURLWithPath: (custom as NSString).expandingTildeInPath).standardizedFileURL.path
                return ("adv-run-custom", path)
            }
            // Describes configured sharing, not proof of a physical link.
            let path = AdvRunCommandBuilder.defaultDataDirectory(containerURL: entry.bottleURL, entryID: entry.id)
            return (sharing ? "adv-run-shared" : "adv-run", path.path)
        }
    }
}

private extension String {
    var nonemptySaveValue: String? { isEmpty ? nil : self }
}
