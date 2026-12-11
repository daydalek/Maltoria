//
//  BangumiSyncTests.swift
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

@Suite("Bangumi collection sync RPCs", .serialized)
struct BangumiSyncTests {
    @MainActor
    private func makeService(
        fixture: MetadataFixture,
        token: String = "sync-token",
        handler: @escaping (URLRequest) throws -> (HTTPURLResponse, Data)
    ) async throws -> (LibraryMetadataService, URLSession) {
        BangumiSyncStubProtocol.handler = handler
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiSyncStubProtocol.self]
        let session = URLSession(configuration: configuration)
        let store = SessionOnlyCredentialStore()
        let service = LibraryMetadataService(
            jobs: BridgeJobStore(),
            session: session,
            bangumiCredentials: store,
            networkAccess: {}
        )
        _ = try await service.call(
            "metadata.bangumiToken.set",
            params: ["key": .string(token)],
            workspace: fixture.workspace
        )
        return (service, session)
    }

    private func bindSubject(_ subjectID: String, fixture: MetadataFixture) async throws {
        let entry = try await fixture.workspace.entry(fixture.params)
        let store = GameMetadataStore(directory: entry.metadataDirectory, networkAccess: {})
        var record = GameMetadataRecord(defaultSource: .bangumi)
        record.bindings[GameMetadataSource.bangumi.rawValue] = subjectID
        try await store.saveRecord(record, for: entry.metadataIdentity)
    }

    private func httpResponse(_ request: URLRequest, status: Int) throws -> HTTPURLResponse {
        let url = try #require(request.url)
        return try #require(HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil))
    }

    @Test @MainActor func pushEntryHandlesUnboundAndPushesBoundStatusAndRating() async throws {
        let fixture = try MetadataFixture()
        defer { fixture.remove() }
        var postedPaths: [String] = []
        let (service, session) = try await makeService(fixture: fixture) { request in
            if request.httpMethod == "POST", let path = request.url?.path {
                postedPaths.append(path)
                return try (httpResponse(request, status: 202), Data())
            }
            throw URLError(.badURL)
        }
        defer {
            session.invalidateAndCancel()
            BangumiSyncStubProtocol.handler = nil
        }

        let unbound = try await service.call(
            "metadata.bangumiSync.pushEntry", params: fixture.params, workspace: fixture.workspace
        )
        #expect(unbound.object?["ok"] == .bool(false))
        #expect(unbound.object?["status"] == .string("not_bound"))

        try await bindSubject("456", fixture: fixture)
        let cleared = try await service.call(
            "metadata.bangumiSync.pushEntry", params: fixture.params, workspace: fixture.workspace
        )
        #expect(cleared.object?["ok"] == .bool(true))
        #expect(cleared.object?["status"] == .string("cleared_local_only"))

        let entry = try await fixture.workspace.entry(fixture.params)
        _ = try fixture.workspace.mutateActivity(for: entry) { activity in
            activity.playStatus = .playing
            activity.rating = 9
        }
        let pushed = try await service.call(
            "metadata.bangumiSync.pushEntry", params: fixture.params, workspace: fixture.workspace
        )
        #expect(pushed.object?["ok"] == .bool(true))
        #expect(pushed.object?["status"] == .string("pushed"))
        #expect(postedPaths == ["/v0/users/-/collections/456"])
        let presentation = try LibraryPresentation.load(for: entry)
        #expect(presentation.activity.bangumiSync?.syncedStatus == .playing)
        #expect(presentation.activity.bangumiSync?.syncedRating == 9)
    }

    @Test @MainActor func pullEntryPullsRemoteAndDetectsConflict() async throws {
        let fixture = try MetadataFixture()
        defer { fixture.remove() }
        try await bindSubject("789", fixture: fixture)
        let (service, session) = try await makeService(fixture: fixture) { request in
            if request.url?.path == "/v0/users/alice/collections/789" {
                let json = #"{"subject_id":789,"type":2,"rate":8,"comment":"Great VN","private":false}"#
                return try (httpResponse(request, status: 200), Data(json.utf8))
            }
            throw URLError(.badURL)
        }
        defer {
            session.invalidateAndCancel()
            BangumiSyncStubProtocol.handler = nil
        }

        var params = fixture.params
        params["username"] = .string("alice")
        params["syncComment"] = .bool(true)
        let pulled = try await service.call(
            "metadata.bangumiSync.pullEntry", params: params, workspace: fixture.workspace
        )
        #expect(pulled.object?["ok"] == .bool(true))
        #expect(pulled.object?["status"] == .string("pulled"))
        #expect(pulled.object?["notesUpdated"] == .bool(true))
        #expect(pulled.object?["notes"] == .string("Great VN"))

        let entry = try await fixture.workspace.entry(fixture.params)
        _ = try fixture.workspace.mutateActivity(for: entry) { activity in
            activity.playStatus = .onHold
            activity.bangumiSync?.syncedStatus = .playing
        }
        let conflicted = try await service.call(
            "metadata.bangumiSync.pullEntry", params: params, workspace: fixture.workspace
        )
        #expect(conflicted.object?["ok"] == .bool(true))
        #expect(conflicted.object?["status"] == .string("conflict"))
        #expect(try LibraryPresentation.load(for: entry).activity.bangumiSync?.conflict == true)
    }

    @Test @MainActor func resolveConflictSupportsUseRemoteAndKeepLocal() async throws {
        let fixture = try MetadataFixture()
        defer { fixture.remove() }
        try await bindSubject("321", fixture: fixture)
        var postedCount = 0
        let (service, session) = try await makeService(fixture: fixture) { request in
            if request.httpMethod == "POST", request.url?.path == "/v0/users/-/collections/321" {
                postedCount += 1
                return try (httpResponse(request, status: 202), Data())
            }
            throw URLError(.badURL)
        }
        defer {
            session.invalidateAndCancel()
            BangumiSyncStubProtocol.handler = nil
        }

        let entry = try await fixture.workspace.entry(fixture.params)
        _ = try fixture.workspace.mutateActivity(for: entry) { activity in
            activity.playStatus = .playing
            activity.rating = 7
            var sync = BangumiSyncState(subjectID: "321")
            sync.remoteStatus = .played
            sync.remoteRating = 10
            sync.conflict = true
            activity.bangumiSync = sync
        }

        var useRemoteParams = fixture.params
        useRemoteParams["resolution"] = .string("use_remote")
        let resolvedRemote = try await service.call(
            "metadata.bangumiSync.resolveConflict", params: useRemoteParams, workspace: fixture.workspace
        )
        #expect(resolvedRemote.object?["status"] == .string("resolved_remote"))
        let afterRemote = try LibraryPresentation.load(for: entry).activity
        #expect(afterRemote.playStatus == .played)
        #expect(afterRemote.rating == 10)
        #expect(afterRemote.bangumiSync?.conflict == false)

        _ = try fixture.workspace.mutateActivity(for: entry) { activity in
            activity.playStatus = .onHold
            activity.rating = 6
            activity.bangumiSync?.conflict = true
        }
        var keepLocalParams = fixture.params
        keepLocalParams["resolution"] = .string("keep_local")
        let resolvedLocal = try await service.call(
            "metadata.bangumiSync.resolveConflict", params: keepLocalParams, workspace: fixture.workspace
        )
        #expect(resolvedLocal.object?["status"] == .string("resolved_local"))
        #expect(postedCount == 1)
        let afterLocal = try LibraryPresentation.load(for: entry).activity
        #expect(afterLocal.bangumiSync?.syncedStatus == .onHold)
        #expect(afterLocal.bangumiSync?.conflict == false)
    }

    @Test @MainActor func syncAllPullsRemoteCollectionsAndReportsCounts() async throws {
        let fixture = try MetadataFixture()
        defer { fixture.remove() }
        try await bindSubject("555", fixture: fixture)
        let (service, session) = try await makeService(fixture: fixture) { request in
            if request.url?.path == "/v0/users/alice/collections" {
                let json = """
                {"total":1,"limit":50,"offset":0,"data":[
                    {"subject_id":555,"type":2,"rate":9,"private":false}
                ]}
                """
                return try (httpResponse(request, status: 200), Data(json.utf8))
            }
            throw URLError(.badURL)
        }
        defer {
            session.invalidateAndCancel()
            BangumiSyncStubProtocol.handler = nil
        }

        let result = try await service.call(
            "metadata.bangumiSync.syncAll",
            params: ["username": .string("alice")],
            workspace: fixture.workspace
        )
        #expect(result.object?["ok"] == .bool(true))
        #expect(result.object?["pulled"] == .integer(1))
        #expect(result.object?["pushed"] == .integer(0))
        #expect(result.object?["conflicts"] == .integer(0))
        let entry = try await fixture.workspace.entry(fixture.params)
        let activity = try LibraryPresentation.load(for: entry).activity
        #expect(activity.playStatus == .played)
        #expect(activity.rating == 9)
    }
}

private class BangumiSyncStubProtocol: URLProtocol, @unchecked Sendable {
    nonisolated(unsafe) static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.unknown))
            return
        }
        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}
