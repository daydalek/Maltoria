// SPDX-License-Identifier: GPL-3.0-or-later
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
        var backend = "wine"
        var scope: String?
        if let settings {
            backend = settings.executionBackend.rawValue
            if settings.executionBackend == .native {
                backend = "native:" + (settings.nativeEngineID ?? "unknown")
            } else if settings.executionBackend == .advRun {
                if let custom = settings.advRunSettings.dataDirectory, !custom.isEmpty {
                    scope = URL(fileURLWithPath: (custom as NSString).expandingTildeInPath).standardizedFileURL.path
                    backend = "adv-run-custom"
                } else {
                    scope = AdvRunCommandBuilder.defaultDataDirectory(
                        containerURL: entry.bottleURL,
                        entryID: entry.id
                    ).path
                    if (bottle["wineConfig"] as? [String: Any])?["shareHitodeUserData"] as? Bool == true {
                        // Describes configured sharing, not proof of a physical link.
                        backend = "adv-run-shared"
                    }
                }
            }
        } else if entry.source == .folder {
            backend = "unknown"
        }
        let steamID: String? = if case let .steam(appID) = entry.launch { String(appID) } else { nil }
        func optional(_ s: String?) -> JSONValue {
            guard let s, !s.isEmpty else { return .null }
            return .string(s)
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
            "backend": .string(backend), "scope_path": optional(scope), "account": .null
        ])
    }
}

private extension String {
    var nonemptySaveValue: String? { isEmpty ? nil : self }
}
