//
//  BangumiTokenTests.swift
//  WhiskyBridgeTests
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
import Testing
@testable import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyMetadata
import WhiskyTranslation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

@Suite("Bangumi token bridge")
struct BangumiTokenTests {
    @Test @MainActor func bangumiTokenRequiresCredentialStore() async {
        let service = LibraryMetadataService(jobs: BridgeJobStore(), networkAccess: {})
        let workspace = ApplicationWorkspace(containers: [])
        do {
            _ = try await service.call(
                "metadata.bangumiToken.status", params: [:], workspace: workspace
            )
            Issue.record("Missing credential store should fail")
        } catch let error as BridgeFailure {
            #expect(error.code == "credential_unavailable")
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
    }

    @Test @MainActor func bangumiTokenRoundTripNeverReturnsTheSecret() async throws {
        let secret = "bgm-personal-token"
        BangumiTokenSearchProtocol.reset()
        defer { BangumiTokenSearchProtocol.reset() }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiTokenSearchProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let fixture = try MetadataFixture()
        defer { fixture.remove() }
        let jobs = BridgeJobStore()
        let store = SessionOnlyCredentialStore()
        let service = LibraryMetadataService(
            jobs: jobs,
            session: session,
            bangumiCredentials: store,
            networkAccess: {}
        )
        let workspace = fixture.workspace

        let missing = try await service.call(
            "metadata.bangumiToken.status", params: [:], workspace: workspace
        )
        #expect(missing.object?["hasToken"] == .bool(false))
        #expect(missing.object?["storage"] == .string("sessionOnly"))
        #expect(try encoded(missing).contains(secret) == false)

        do {
            _ = try await service.call(
                "metadata.bangumiToken.set",
                params: ["key": .string(" \n\t ")],
                workspace: workspace
            )
            Issue.record("Whitespace token was accepted")
        } catch let error as BridgeFailure {
            #expect(error.code == "invalid_params")
            #expect(!error.message.contains(secret))
        }

        let saved = try await service.call(
            "metadata.bangumiToken.set",
            params: ["key": .string("  \(secret)\n")],
            workspace: workspace
        )
        let savedText = try encoded(saved)
        #expect(saved.object?["hasToken"] == .bool(true))
        #expect(saved.object?["storage"] == .string("sessionOnly"))
        #expect(saved.object?["key"] == nil)
        #expect(!savedText.contains(secret))

        let present = try await service.call(
            "metadata.bangumiToken.status", params: [:], workspace: workspace
        )
        #expect(present.object?["hasToken"] == .bool(true))
        #expect(try encoded(present).contains(secret) == false)

        var params = fixture.params
        params["query"] = .string("CLANNAD")
        params["sources"] = .array([.string("bangumi")])
        let started = try await service.call("metadata.search", params: params, workspace: workspace)
        _ = try await waitForMetadataJob(started, jobs: jobs)
        let authed = try #require(BangumiTokenSearchProtocol.calls.last)
        #expect(authed.authorization == "Bearer \(secret)")
        #expect(authed.includesRestricted)

        BangumiTokenSearchProtocol.reset()
        let removed = try await service.call(
            "metadata.bangumiToken.delete", params: [:], workspace: workspace
        )
        let removedText = try encoded(removed)
        #expect(removed.object?["deleted"] == .bool(true))
        #expect(removed.object?["hasToken"] == .bool(false))
        #expect(!removedText.contains(secret))

        let again = try await service.call("metadata.search", params: params, workspace: workspace)
        _ = try await waitForMetadataJob(again, jobs: jobs)
        let anonymous = try #require(BangumiTokenSearchProtocol.calls.last)
        #expect(anonymous.authorization == nil)
        #expect(!anonymous.includesRestricted)

        let absent = try await service.call(
            "metadata.bangumiToken.delete", params: [:], workspace: workspace
        )
        #expect(absent.object?["deleted"] == .bool(false))
        #expect(try encoded(absent).contains(secret) == false)
    }

    @Test @MainActor func bangumiTokenSyncIncludesRestrictedCharacters() async throws {
        let secret = "bgm-personal-token"
        BangumiTokenSyncProtocol.reset()
        defer { BangumiTokenSyncProtocol.reset() }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiTokenSyncProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let fixture = try MetadataFixture()
        defer { fixture.remove() }
        let folder = fixture.bottle.appendingPathComponent("Games/RestrictedTitle")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var library = FolderGameLibrary()
        library.automaticMetadata = true
        library.roots = ["Games"]
        library.initializedRoots = ["Games"]
        library.knownFolders = ["Games/RestrictedTitle"]
        try library.save(bottleURL: fixture.bottle)

        let jobs = BridgeJobStore()
        let store = SessionOnlyCredentialStore()
        try await store.store(secret, for: BangumiAccessCredentials.reference)
        let service = LibraryMetadataService(
            jobs: jobs,
            session: session,
            bangumiCredentials: store,
            networkAccess: {}
        )
        var params = fixture.params
        params["automatic"] = .bool(false)
        params["includeCharacters"] = .bool(true)
        params["sources"] = .array([.string("bangumi")])
        let synced = try await waitForMetadataJob(
            service.call("metadata.sync", params: params, workspace: fixture.workspace),
            jobs: jobs
        )
        #expect(synced.object?["matched"] == .integer(1))
        #expect(synced.object?["failed"] == .integer(0))
        #expect(BangumiTokenSyncProtocol.characterAuthHeaders == ["Bearer \(secret)"])

        let folderEntry = try #require(try await fixture.workspace.entries(in: fixture.bottle)
            .first { $0.source == .folder })
        let metadataStore = GameMetadataStore(directory: folderEntry.metadataDirectory, networkAccess: {})
        let saved = try #require(await metadataStore.load(for: folderEntry.metadataIdentity))
        #expect(saved.sourceID == "999")
        #expect(saved.characters?.map(\.name) == ["Heroine"])
    }
}

private class BangumiTokenSyncProtocol: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var recordedCharacterAuth: [String?] = []
    static var characterAuthHeaders: [String?] { lock.withLock { recordedCharacterAuth } }
    static func reset() { lock.withLock { recordedCharacterAuth = [] } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let url = request.url else { return }
        let auth = request.value(forHTTPHeaderField: "Authorization")
        if url.path.hasSuffix("/characters") {
            Self.lock.withLock { Self.recordedCharacterAuth.append(auth) }
            let status = auth == nil ? 404 : 200
            let body = status == 200
                ? #"[{"id":7,"name":"Heroine","relation":"主角"}]"#
                : #"{"title":"Not Found"}"#
            guard let response = HTTPURLResponse(
                url: url, statusCode: status, httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            else { return }
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(body.utf8))
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        let body = auth == nil
            ? #"{"data":[]}"#
            : #"{"data":[{"id":999,"name":"RestrictedTitle","name_cn":"RestrictedTitle","summary":"R18"}]}"#
        guard let response = HTTPURLResponse(
            url: url, statusCode: 200, httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )
        else { return }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private func encoded(_ value: JSONValue) throws -> String {
    try String(decoding: JSONEncoder().encode(value), as: UTF8.self)
}

private struct RecordedBangumiSearch: Equatable {
    var authorization: String?
    var includesRestricted: Bool
}

private class BangumiTokenSearchProtocol: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var recorded: [RecordedBangumiSearch] = []
    static var calls: [RecordedBangumiSearch] { lock.withLock { recorded } }
    static func reset() { lock.withLock { recorded = [] } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let url = request.url
        let host = url?.host ?? ""
        if host == "api.bgm.tv" {
            let body = Self.body(of: request)
            var includesRestricted = false
            if let body,
               let payload = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
               let filter = payload["filter"] as? [String: Any] {
                includesRestricted = filter["nsfw"] as? Bool == true
            }
            let call = RecordedBangumiSearch(
                authorization: request.value(forHTTPHeaderField: "Authorization"),
                includesRestricted: includesRestricted
            )
            Self.lock.withLock { Self.recorded.append(call) }
        }
        let responseBody = """
        {"data":[{"id":1,"name":"CLANNAD","name_cn":"CLANNAD","summary":"简介"}]}
        """
        guard let url,
              let response = HTTPURLResponse(
                  url: url, statusCode: 200, httpVersion: nil,
                  headerFields: ["Content-Type": "application/json"]
              )
        else { return }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(responseBody.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    private static func body(of request: URLRequest) -> Data? {
        if let data = request.httpBody { return data }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 2_048)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            guard count > 0 else { break }
            data.append(contentsOf: buffer.prefix(count))
        }
        return data
    }
}
