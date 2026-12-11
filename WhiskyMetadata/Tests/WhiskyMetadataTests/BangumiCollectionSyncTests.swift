//
//  BangumiCollectionSyncTests.swift
//  WhiskyMetadataTests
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
import WhiskyCore
@testable import WhiskyMetadata
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

@Suite(.serialized)
struct BangumiCollectionSyncTests {
    class StubURLProtocol: URLProtocol, @unchecked Sendable {
        nonisolated(unsafe) static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

        override class func canInit(with request: URLRequest) -> Bool { true }
        override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

        override func startLoading() {
            guard let handler = Self.handler else {
                client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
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

    private func makeSession(_ handler: @escaping (URLRequest) throws -> (HTTPURLResponse, Data)) -> URLSession {
        StubURLProtocol.handler = handler
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [StubURLProtocol.self]
        return URLSession(configuration: config)
    }

    private func httpResponse(
        _ request: URLRequest,
        status: Int,
        headers: [String: String] = [:]
    ) throws -> HTTPURLResponse {
        let url = try #require(request.url)
        return try #require(HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: headers))
    }

    @Test
    func threeWayMergeCoversAllBidirectionalCases() {
        #expect(BangumiStatusMerger.merge(local: nil, synced: nil, remote: nil) == .noChange)
        #expect(BangumiStatusMerger.merge(local: .playing, synced: nil, remote: nil) == .pushLocal(.playing))
        #expect(BangumiStatusMerger.merge(local: nil, synced: nil, remote: .played) == .pullRemote(.played))
        #expect(BangumiStatusMerger.merge(local: .played, synced: .playing, remote: .played) == .inSync(.played))
        // Only remote changed since last sync
        #expect(BangumiStatusMerger.merge(local: .playing, synced: .playing, remote: .played) == .pullRemote(.played))
        // Only local changed since last sync
        #expect(BangumiStatusMerger.merge(local: .played, synced: .playing, remote: .playing) == .pushLocal(.played))
        // Both sides diverged -> conflict
        #expect(
            BangumiStatusMerger.merge(local: .onHold, synced: .playing, remote: .played)
                == .conflict(local: .onHold, remote: .played)
        )
        // Never synced before and both differ -> conflict
        #expect(
            BangumiStatusMerger.merge(local: .wish, synced: nil, remote: .dropped)
                == .conflict(local: .wish, remote: .dropped)
        )
    }

    @Test
    func missingTokenFailsLocallyWithoutNetwork() async {
        let client = BangumiCollectionClient(token: "   ", networkAccess: {})
        await #expect(throws: BangumiSyncError.tokenMissing) {
            _ = try await client.verifyToken()
        }
    }

    @Test
    func verifyTokenAndFetchSingleCollectionHandle404AsUncollected() async throws {
        let session = makeSession { request in
            let url = try #require(request.url)
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer secret-token")
            if url.path == "/v0/me" {
                let body = Data(#"{"id":42,"username":"alice","nickname":"Alice"}"#.utf8)
                return try (httpResponse(request, status: 200), body)
            }
            if url.path == "/v0/users/alice/collections/999" {
                return try (httpResponse(request, status: 404), Data(#"{"title":"Not Found"}"#.utf8))
            }
            if url.path == "/v0/users/alice/collections/123" {
                let body = Data(
                    #"{"subject_id":123,"type":3,"rate":8,"updated_at":"2026-12-01T10:00:00Z","private":false}"#
                        .utf8
                )
                return try (httpResponse(request, status: 200), body)
            }
            throw URLError(.badURL)
        }
        let client = BangumiCollectionClient(token: "secret-token", session: session, networkAccess: {})
        let profile = try await client.verifyToken()
        #expect(profile.username == "alice")
        #expect(profile.nickname == "Alice")

        let missing = try await client.fetchCollection(username: "alice", subjectID: "999")
        #expect(missing == nil)

        let existing = try await client.fetchCollection(username: "alice", subjectID: "123")
        #expect(existing?.status == .playing)
        #expect(existing?.rate == 8)
    }

    @Test
    func errorClassificationDistinguishesExpiredAndMissingScope() async {
        let expiredSession = makeSession { request in
            try (
                httpResponse(request, status: 401),
                Data(#"{"title":"Unauthorized","description":"token expired"}"#.utf8)
            )
        }
        let expiredClient = BangumiCollectionClient(token: "old", session: expiredSession, networkAccess: {})
        do {
            _ = try await expiredClient.verifyToken()
            Issue.record("Expected tokenInvalid")
        } catch let error as BangumiSyncError {
            #expect(error.code == "token_expired")
            #expect(error.isAuthFailure)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        let scopeSession = makeSession { request in
            try (
                httpResponse(request, status: 403),
                Data(#"{"title":"Forbidden","description":"missing scope write:collection"}"#.utf8)
            )
        }
        let scopeClient = BangumiCollectionClient(token: "ro", session: scopeSession, networkAccess: {})
        do {
            try await scopeClient.upsertCollectionStatus(subjectID: "123", status: .played)
            Issue.record("Expected missingScope")
        } catch let error as BangumiSyncError {
            #expect(error.code == "scope_missing_write")
            #expect(error.isAuthFailure)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
    }

    @Test
    func errorClassificationDistinguishesEmailUnverifiedAndRateLimit() async {
        let emailSession = makeSession { request in
            try (
                httpResponse(request, status: 403),
                Data(#"{"title":"Forbidden","description":"please verify your email"}"#.utf8)
            )
        }
        let emailClient = BangumiCollectionClient(token: "tok", session: emailSession, networkAccess: {})
        do {
            _ = try await emailClient.verifyToken()
            Issue.record("Expected emailUnverified")
        } catch let error as BangumiSyncError {
            #expect(error.code == "email_unverified")
            #expect(error.isAuthFailure)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        let rateLimitSession = makeSession { request in
            try (httpResponse(request, status: 429, headers: ["Retry-After": "12"]), Data())
        }
        let rateLimitClient = BangumiCollectionClient(token: "tok", session: rateLimitSession, networkAccess: {})
        do {
            try await rateLimitClient.upsertCollectionStatus(subjectID: "123", status: .playing)
            Issue.record("Expected rateLimited")
        } catch let error as BangumiSyncError {
            #expect(error.code == "rate_limited")
            #expect(!error.isAuthFailure)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
    }

    private func bodyData(from request: URLRequest) -> Data? {
        if let body = request.httpBody {
            return body
        }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 1_024)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            if count <= 0 { break }
            data.append(buffer, count: count)
        }
        return data
    }

    @Test
    func upsertCollectionStatusSendsOnlyTypeField() async throws {
        var capturedBody: Data?
        let session = makeSession { request in
            #expect(request.httpMethod == "POST")
            #expect(request.url?.path == "/v0/users/-/collections/456")
            capturedBody = bodyData(from: request)
            return try (httpResponse(request, status: 202), Data())
        }
        let client = BangumiCollectionClient(token: "tok", session: session, networkAccess: {})
        try await client.upsertCollectionStatus(subjectID: "456", status: .onHold)
        let json = try JSONSerialization.jsonObject(with: #require(capturedBody)) as? [String: Any]
        #expect(json?.count == 1)
        #expect(json?["type"] as? Int == 4)
    }

    @Test
    func ratingAndCommentThreeWayMergeCoverClearingAndConflicts() {
        #expect(BangumiRatingMerger.merge(local: nil, synced: nil, remote: nil) == .noChange)
        #expect(BangumiRatingMerger.merge(local: 9, synced: nil, remote: nil) == .pushLocal(9))
        #expect(BangumiRatingMerger.merge(local: nil, synced: nil, remote: 8) == .pullRemote(8))
        #expect(BangumiRatingMerger.merge(local: 8, synced: 8, remote: nil) == .pullRemote(nil))
        #expect(BangumiRatingMerger.merge(local: nil, synced: 8, remote: 8) == .pushLocal(nil))
        #expect(BangumiRatingMerger.merge(local: 9, synced: 8, remote: 7) == .conflict(local: 9, remote: 7))

        #expect(BangumiCommentMerger.merge(local: "  ", synced: nil, remote: nil) == .noChange)
        #expect(BangumiCommentMerger.merge(local: "神作", synced: nil, remote: nil) == .pushLocal("神作"))
        #expect(BangumiCommentMerger.merge(local: nil, synced: "旧评", remote: "旧评") == .pushLocal(nil))
        #expect(BangumiCommentMerger.merge(local: "新评A", synced: "旧评", remote: "新评B") == .conflict(
            local: "新评A",
            remote: "新评B"
        ))
    }

    @Test
    func upsertCollectionSupportsPatchRatingAndCommentPayload() async throws {
        var capturedMethod: String?
        var capturedBody: Data?
        let session = makeSession { request in
            capturedMethod = request.httpMethod
            capturedBody = bodyData(from: request)
            return try (httpResponse(request, status: 204), Data())
        }
        let client = BangumiCollectionClient(token: "tok", session: session, networkAccess: {})
        let applied = try await client.upsertCollection(
            subjectID: "789",
            status: nil,
            rating: 9,
            includeRating: true,
            comment: "  剧情很棒  ",
            includeComment: true
        )
        #expect(applied)
        #expect(capturedMethod == "PATCH")
        let json = try JSONSerialization.jsonObject(with: #require(capturedBody)) as? [String: Any]
        #expect(json?["type"] == nil)
        #expect(json?["rate"] as? Int == 9)
        #expect(json?["comment"] as? String == "剧情很棒")
    }
}
