import Foundation
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyMetadata
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif
#if canImport(Darwin)
import Darwin
#else
import Glibc
#endif

extension LibraryMetadataService {
    static let cloudPresentationMethod = "metadata.configuration.cloud-details"

    private struct CloudSelection: Codable, Sendable {
        let source: GameMetadataSource
        let sourceID: String
        let language: String

        var valid: Bool {
            guard !sourceID.isEmpty, sourceID.utf8.count <= 80,
                  ["zh-Hans", "en", "ja", "ko", "fr", "es", "it", "de", "ru"].contains(language)
            else { return false }
            func decimal(_ id: some StringProtocol) -> Bool {
                !id.isEmpty && id.utf8.count <= 18 && id.utf8.allSatisfy { (48...57).contains($0) }
            }
            switch source {
            case .steam, .bangumi: return decimal(sourceID)
            case .vndb: return sourceID.hasPrefix("v") && decimal(sourceID.dropFirst())
            case .ymgal, .nextmoe:
                return sourceID.utf8.allSatisfy {
                    (48...57).contains($0) || (65...90).contains($0) ||
                        (97...122).contains($0) || $0 == 45 || $0 == 95
                }
            case .hikarinagi: return false
            }
        }
    }

    private struct CloudPresentationRequest: Decodable, Sendable {
        let selection: CloudSelection
        let thumbnailID: String?
    }

    private struct CloudPresentationReply: Encodable {
        let workID: String
        let selection: CloudSelection
        let metadata: GameMetadata
        let coverID: String?
        let characterImages: [String: String]
    }

    /// Standalone catalogue work: no local entry, no automatic metadata apply,
    /// no arbitrary URLs, and no requests to any other provider or title search.
    func cloudPresentation(
        params: [String: JSONValue], workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        guard let entry = params["entryID"]?.string, entry.hasPrefix("cloud:"),
              let work = UUID(uuidString: String(entry.dropFirst("cloud:".count))),
              entry == "cloud:" + work.uuidString.lowercased(),
              let record = params["record"],
              let request = try? record.decoded(CloudPresentationRequest.self),
              request.selection.valid
        else { throw BridgeFailure("invalid_params", "Invalid selected cloud catalogue work") }
        let bottle = try workspace.resolve(params)
        let selection = request.selection
        if selection.source == .bangumi {
            bangumiAccessToken = await loadBangumiAccessToken()
        }
        let language = MetadataDisplayLanguage.resolve(selection.language)
        let provider = metadataProvider(selection.source, language: language)
        let directory = bottle.appendingPathComponent("Game Metadata", isDirectory: true)
        let store = GameMetadataStore(directory: directory, networkAccess: networkAccess)
        let session = self.session
        return try jobs.start(name: Self.cloudPresentationMethod, guarding: bottle) { progress in
            progress(.object(["stage": .string("fetching")]))
            var metadata = GameMetadata(source: selection.source, sourceID: selection.sourceID, title: "")
            if let resolved = try? await provider.refresh(sourceID: selection.sourceID, includeCharacters: true) {
                guard resolved.source == selection.source && resolved.sourceID == selection.sourceID,
                      resolved.displayLanguage == nil || resolved.displayLanguage == language.code
                else { throw BridgeFailure("operation_failed", "The selected catalogue identity has changed") }
                metadata = resolved
            }
            try Task.checkCancellation()
            let coverID = try await Self.keepWorkCover(
                for: entry, metadata: metadata, thumbnailID: request.thumbnailID,
                directory: directory, store: store, session: session
            )
            try Task.checkCancellation()
            var characterImages = await Self.keepCharacterImages(
                metadata: metadata, directory: directory, store: store, session: session
            )
            // Only the selected text/provenance snapshot and generated cover/portrait
            // receipts cross the bridge. Nothing in the reply can trigger a URL
            // fetch later, including on install or while drawing the library.
            metadata.coverURL = nil
            metadata.thumbnailURL = nil
            metadata.pageURL = nil
            metadata.characters = metadata.characters?.map {
                var character = $0
                character.imageURL = nil
                character.pageURL = nil
                return character
            }
            if try JSONEncoder().encode(metadata).count > 512 * 1024 {
                metadata.characters = nil
                characterImages = [:]
            }
            if try JSONEncoder().encode(metadata).count > 512 * 1024 {
                metadata = GameMetadata(source: selection.source, sourceID: selection.sourceID, title: "")
                characterImages = [:]
            }
            return try .encoded(CloudPresentationReply(
                workID: work.uuidString.lowercased(), selection: selection,
                metadata: metadata, coverID: coverID, characterImages: characterImages
            ))
        }
    }

    private static func keepCharacterImages(
        metadata: GameMetadata, directory: URL, store: GameMetadataStore, session: URLSession
    ) async -> [String: String] {
        for folder in [directory, directory.appendingPathComponent("Covers")] {
            if let flags = try? folder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
               flags.isSymbolicLink == true || flags.isDirectory != true {
                return [:]
            }
        }
        let characters = metadata.characters ?? []
        guard !characters.isEmpty else { return [:] }
        var seen = Set<URL>()
        let urls = characters.compactMap(\.imageURL).filter { url in
            url.scheme == "https" && seen.insert(url).inserted && store.cachedCoverURL(for: url) == nil
        }
        if !urls.isEmpty && !Task.isCancelled {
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
        let coversDir = directory.appendingPathComponent("Covers").standardizedFileURL
        var result: [String: String] = [:]
        for character in characters {
            guard !character.id.isEmpty, result[character.id] == nil,
                  let remote = character.imageURL, remote.scheme == "https",
                  let cached = store.cachedCoverURL(for: remote)
            else { continue }
            let leaf = cached.lastPathComponent
            guard cached.deletingLastPathComponent().standardizedFileURL.path == coversDir.path,
                  leaf.utf8.count == 64,
                  leaf.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
            else { continue }
            result[character.id] = leaf
        }
        return result
    }

    private static func keepWorkCover(
        for identity: String, metadata: GameMetadata, thumbnailID: String?,
        directory: URL, store: GameMetadataStore, session: URLSession
    ) async throws -> String? {
        // Never pass an inherited symlink for the metadata/image namespaces
        // into the shared ownership store. An absent directory is normal.
        for folder in [directory, directory.appendingPathComponent("Covers"), directory.appendingPathComponent("Custom Covers")] {
            if let flags = try? folder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
               flags.isSymbolicLink == true || flags.isDirectory != true {
                return nil
            }
        }
        if let settings = try? await store.loadCoverSettings(for: identity),
           settings.useCustomCover, store.customCoverURL(for: settings) != nil {
            return settings.customFileName
        }
        // From the already resolved provider only. Do not construct a URL
        // from the IPC request or accept one from the file Picker.
        var candidates: [URL] = []
        var seenRemotes: Set<URL> = []
        for remote in [metadata.coverURL, metadata.thumbnailURL].compactMap({ $0 }) {
            guard remote.scheme == "https", seenRemotes.insert(remote).inserted else { continue }
            try? await store.cacheCover(from: remote, session: session)
            if let cached = store.cachedCoverURL(for: remote), !candidates.contains(cached) {
                candidates.append(cached)
            }
        }
        if let id = thumbnailID, id.utf8.count == 64,
           id.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) {
            candidates.append(directory.appendingPathComponent("Covers").appendingPathComponent(id))
        }
        for candidate in candidates {
            try Task.checkCancellation()
            guard let data = await Task.detached(priority: .utility, operation: {
                Self.boundedCachedCover(candidate, directory: directory)
            }).value else { continue }
            try Task.checkCancellation()
            if let result = try? await store.importCover(data, for: identity) {
                return result.customFileName
            }
        }
        return nil
    }

    nonisolated private static func boundedCachedCover(_ file: URL, directory: URL) -> Data? {
        let covers = directory.appendingPathComponent("Covers").standardizedFileURL
        let leaf = file.lastPathComponent
        let limit = 30 * 1024 * 1024
        guard file.deletingLastPathComponent().standardizedFileURL.path == covers.path,
              leaf.utf8.count == 64,
              leaf.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
        else { return nil }

        // Anchor both cache ancestors and the file by descriptor. The fallback
        // may only import a regular image cache entry, never a named pipe,
        // symbolic link, or a caller-supplied absolute file path.
        let dirFlags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC
        let bottleFD = open(directory.deletingLastPathComponent().path, dirFlags)
        guard bottleFD >= 0 else { return nil }
        defer { _ = close(bottleFD) }
        let metadataFD = openat(bottleFD, "Game Metadata", dirFlags)
        guard metadataFD >= 0 else { return nil }
        defer { _ = close(metadataFD) }
        let coversFD = openat(metadataFD, "Covers", dirFlags)
        guard coversFD >= 0 else { return nil }
        defer { _ = close(coversFD) }
        let fd = openat(coversFD, leaf, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        guard fd >= 0 else { return nil }
        let input = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        var info = stat()
        guard fstat(fd, &info) == 0,
              (info.st_mode & mode_t(S_IFMT)) == mode_t(S_IFREG)
        else { return nil }
        let length = Int64(info.st_size)
        guard (1...Int64(limit)).contains(length) else { return nil }
        let expected = Int(length)
        var result = Data()
        while result.count <= expected {
            let chunkSize = min(64 * 1024, expected + 1 - result.count)
            guard let chunk = try? input.read(upToCount: chunkSize), !chunk.isEmpty else { break }
            result.append(chunk)
        }
        return result.count == expected ? result : nil
    }
}
