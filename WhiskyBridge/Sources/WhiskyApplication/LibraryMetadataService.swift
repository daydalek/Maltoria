//
//  LibraryMetadataService.swift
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
import WhiskyMetadata
import WhiskyTranslation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

@MainActor
public final class LibraryMetadataService {
    public static let methods = [
        "metadata.search", "metadata.sync", "metadata.apply", "metadata.clear",
        "metadata.configuration.get", "metadata.configuration.save", "metadata.refresh",
        "metadata.cover.import", "metadata.cover.reset", cloudPresentationMethod
    ] + bangumiTokenMethods + bangumiSyncMethods
    private static let searchThumbnailLimit = 8
    let jobs: BridgeJobStore
    let session: URLSession
    let networkAccess: MetadataNetworkAccess
    let preferences: PreferencesService?
    let bangumiCredentials: (any CredentialStore)?
    /// Token loaded for the current call. Providers copy it; the value is never returned on the wire.
    var bangumiAccessToken: String?

    public init(
        jobs: BridgeJobStore,
        session: URLSession = .shared,
        preferences: PreferencesService? = nil,
        bangumiCredentials: (any CredentialStore)? = nil,
        networkAccess: @escaping MetadataNetworkAccess
    ) {
        self.jobs = jobs
        self.session = session
        self.networkAccess = networkAccess
        self.preferences = preferences
        self.bangumiCredentials = bangumiCredentials
    }

    /// Metadata operations are addressed by library entry, so the bridge reads
    /// the entry first and then uses its bottle-relative identity for storage.
    /// Network searches and opted-in metadata applications run as jobs.
    public func call(
        _ method: String,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        if Self.bangumiTokenMethods.contains(method) {
            return try await bangumiToken(method, params: params)
        }
        if Self.bangumiSyncMethods.contains(method) {
            return try await bangumiSync(method, params: params, workspace: workspace)
        }
        if method == Self.cloudPresentationMethod {
            return try await cloudPresentation(params: params, workspace: workspace)
        }
        bangumiAccessToken = await loadBangumiAccessToken()
        if method == "metadata.sync" {
            return try syncMetadata(params: params, workspace: workspace)
        }
        // A cloud-only work has no launch entry yet. Keep mutations entry-scoped.
        if method == "metadata.search", params["entryID"]?.string == "cloud:search" {
            let directory = try workspace.resolve(params).appendingPathComponent("Game Metadata", isDirectory: true)
            return try search(params: params, store: GameMetadataStore(directory: directory, networkAccess: networkAccess))
        }
        let entry = try await workspace.entry(params)
        let store = GameMetadataStore(directory: entry.metadataDirectory, networkAccess: networkAccess)
        if params["background"]?.bool == true,
           method == "metadata.refresh" || method == "metadata.configuration.save" {
            return try jobs.start(name: method, guarding: entry.bottleURL) { [self] progress in
                progress(.object(["stage": .string("fetching")]))
                return try await configuration(method, params: params, entry: entry, store: store)
            }
        }
        switch method {
        case "metadata.configuration.get", "metadata.configuration.save", "metadata.refresh":
            return try await configuration(method, params: params, entry: entry, store: store)
        case "metadata.search":
            return try search(params: params, store: store)
        case "metadata.apply":
            if params["background"]?.bool == true {
                return try jobs.start(name: "metadata.apply", guarding: entry.bottleURL) { [self] progress in
                    progress(.object(["stage": .string("applying")]))
                    _ = try await apply(params: params, entry: entry, store: store)
                    return .object(["applied": .bool(true)])
                }
            }
            return try await apply(params: params, entry: entry, store: store)
        case "metadata.clear":
            try await store.remove(for: entry.metadataIdentity)
            return .object(["cleared": .bool(true)])
        case "metadata.cover.import": return try await importCover(params: params, entry: entry, store: store)
        case "metadata.cover.reset":
            var settings = try await store.loadCoverSettings(for: entry.metadataIdentity)
            settings.useCustomCover = false
            try await store.saveCoverSettings(settings, for: entry.metadataIdentity)
            return .object(["cover": .string("")])
        default:
            throw BridgeFailure("method_unavailable", "Native method is unavailable")
        }
    }

    private func apply(
        params: [String: JSONValue], entry: LibraryEntry, store: GameMetadataStore
    ) async throws -> JSONValue {
        let session = self.session
        guard let value = params["metadata"] else {
            throw BridgeFailure("invalid_params", "Missing metadata snapshot")
        }
        var metadata = try value.decoded(GameMetadata.self)
        let refreshCharacters = value.object?["refreshCharacters"] == .bool(true)
        if refreshCharacters {
            guard let current = try await store.load(for: entry.metadataIdentity),
                  current.id == metadata.id
            else {
                throw BridgeFailure("operation_failed", "The linked game has changed")
            }
            metadata = current
            metadata.characters = nil
        }
        let includeCharacters = refreshCharacters || value.object?["includeCharacters"] != .bool(false)
        let language = metadataLanguage(params)
        if refreshCharacters {
            metadata.characters = try await metadataProvider(metadata.source, language: language)
                .fetchCharacters(for: metadata)
        } else if metadata.source == .steam || metadata.source == .nextmoe
            || metadata.source == .bangumi || includeCharacters {
            metadata = try await metadataProvider(metadata.source, language: language)
                .details(for: metadata, includeCharacters: includeCharacters)
        }
        if refreshCharacters {
            guard var current = try await store.load(for: entry.metadataIdentity),
                  current.id == metadata.id
            else {
                throw BridgeFailure("operation_failed", "The linked game has changed")
            }
            current.characters = metadata.characters
            metadata = current
        }
        if MetadataDisplayLanguage.multilingualSources.contains(metadata.source),
           metadata.displayLanguage == nil {
            metadata.displayLanguage = language.code
        }
        var record = try await store.loadRecord(for: entry.metadataIdentity) ?? defaultRecord(language: language)
        record.bindings[metadata.source.rawValue] = metadata.sourceID
        record.snapshots[metadata.source.rawValue] = metadata
        if let category = params["category"]?.string {
            guard ["basic", "summary", "cover", "characters"].contains(category) else {
                throw BridgeFailure("invalid_params", "Unknown metadata category")
            }
            record.categorySources[category] = metadata.source
        } else {
            record.defaultSource = metadata.source
        }
        try await store.saveRecord(record, for: entry.metadataIdentity)
        if let cover = metadata.coverURL {
            try? await store.cacheCover(from: cover, session: session)
        }
        if let resolved = record.resolved().metadata {
            await cacheCharacterImages(resolved, store: store)
        }
        return try .object([
            "metadata": .encoded(record.resolved().metadata),
            "cover": .string(
                metadata.coverURL.flatMap { store.cachedCoverURL(for: $0)?.path } ?? ""
            )
        ])
    }

    /// Cache unique portrait URLs concurrently (bounded to 4 tasks to match transport slots).
    func cacheCharacterImages(_ metadata: GameMetadata, store: GameMetadataStore) async {
        let urls = Array(Set((metadata.characters ?? []).compactMap(\.imageURL))).filter {
            store.cachedCoverURL(for: $0) == nil
        }
        guard !urls.isEmpty, !Task.isCancelled else { return }
        let session = self.session
        await withTaskGroup(of: Void.self) { group in
            var nextIndex = 0
            let limit = min(4, urls.count)
            while nextIndex < limit {
                let url = urls[nextIndex]
                nextIndex += 1
                group.addTask {
                    guard !Task.isCancelled else { return }
                    try? await store.cacheCover(from: url, session: session)
                }
            }
            for await _ in group {
                guard !Task.isCancelled else {
                    group.cancelAll()
                    break
                }
                if nextIndex < urls.count {
                    let url = urls[nextIndex]
                    nextIndex += 1
                    group.addTask {
                        guard !Task.isCancelled else { return }
                        try? await store.cacheCover(from: url, session: session)
                    }
                }
            }
        }
    }

    private func importCover(
        params: [String: JSONValue], entry: LibraryEntry, store: GameMetadataStore
    ) async throws -> JSONValue {
        let path = try params.path("path")
        let size = try path.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
        guard size > 0, size <= 30 * 1_024 * 1_024 else {
            throw BridgeFailure("invalid_params", "Cover image must be at most 30 MiB")
        }
        let data = try Data(contentsOf: path)
        let settings = try await store.importCover(data, for: entry.metadataIdentity)
        guard let cover = store.customCoverURL(for: settings) else {
            throw BridgeFailure("operation_failed", "Could not store the cover image")
        }
        return .object(["cover": .string(cover.path)])
    }

    private func search(params: [String: JSONValue], store: GameMetadataStore) throws -> JSONValue {
        let session = self.session
        let rawQuery = try params.text("query").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !rawQuery.isEmpty else { throw BridgeFailure("invalid_params", "Search text is required") }
        let cleaned = FolderGameMatching.query(rawQuery)
        let searchQuery = cleaned.isEmpty ? rawQuery : cleaned
        let sources = try enabledSources(params)
        let language = metadataLanguage(params)
        let providers = sources.filter { $0 != .hikarinagi }
            .map { metadataProvider($0, language: language) }
        return try jobs.start(name: "metadata.search") { progress in
            progress(.object(["stage": .string("searching")]))
            let results = await GameMetadataSearch.search(searchQuery, providers: providers)
            return try await .object([
                "results": .array(results.concurrentMap { result in
                    try await .object([
                        "source": .string(result.source.rawValue),
                        "error": result.error.map(JSONValue.string) ?? .null,
                        // Cache thumbnails for the first hits so the
                        // frontend can render picture rows without a
                        // second round-trip; failures leave the field
                        // empty and the row renders a placeholder.
                        "games": .array(FolderGameMatching.ranked(query: searchQuery, games: result.games)
                            .prefix(Self.searchThumbnailLimit)
                            .concurrentMap { game in
                                var object = try JSONValue.encoded(game).object ?? [:]
                                if let remote = game.thumbnailURL ?? game.coverURL {
                                    try? await store.cacheCover(from: remote, session: session)
                                    if let local = store.cachedCoverURL(for: remote) {
                                        object["thumbnail"] = .string(local.path)
                                    }
                                }
                                return .object(object)
                            })
                    ])
                })
            ])
        }
    }

    /// The scraper sources named by the caller, or all of them when the
    /// parameter is absent or names no known source.
    static func requestedSources(_ params: [String: JSONValue]) -> [GameMetadataSource] {
        if case let .array(items)? = params["sources"] {
            return items.compactMap { $0.string.flatMap(GameMetadataSource.init(rawValue:)) }
        }
        return GameMetadataSource.allCases
    }

    func metadataLanguage(_ params: [String: JSONValue]) -> MetadataDisplayLanguage {
        MetadataDisplayLanguage.resolve(params["language"]?.string)
    }

    func metadataProvider(
        _ source: GameMetadataSource,
        language: MetadataDisplayLanguage
    ) -> PublicGameMetadataProvider {
        PublicGameMetadataProvider(
            source: source,
            session: session,
            networkAccess: networkAccess,
            displayLanguage: language,
            bangumiAccessToken: source == .bangumi ? bangumiAccessToken : nil
        )
    }

    func enabledSources(_ params: [String: JSONValue]) throws -> [GameMetadataSource] {
        if params["sources"] != nil {
            return Self.requestedSources(params)
        }
        guard let text = try preferences?.call("preferences.read", params: [:])
            .object?["libraryMetadataEnabledSources"]?.string
        else {
            return [.bangumi, .vndb, .steam, .ymgal, .nextmoe]
        }
        return text.split(separator: ",").compactMap { GameMetadataSource(rawValue: String($0)) }
    }
}

extension Sequence {
    /// Order-preserving concurrent map for the small thumbnail fetches in
    /// `metadata.search`; one slow provider must not serialize the rest.
    func concurrentMap<T: Sendable>(
        _ transform: @escaping @Sendable (Element) async throws -> T
    ) async throws -> [T] where Element: Sendable {
        let elements = Array(self)
        return try await withThrowingTaskGroup(of: (Int, T).self) { group in
            for (index, element) in elements.enumerated() {
                group.addTask { try await (index, transform(element)) }
            }
            var results = [T?](repeating: nil, count: elements.count)
            for try await (index, value) in group {
                results[index] = value
            }
            return try results.map { value in
                guard let value else { throw BridgeFailure("operation_failed", "Missing thumbnail result") }
                return value
            }
        }
    }
}
