//
//  BangumiAccessTokenTests.swift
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
@testable import WhiskyMetadata
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

@Suite("Bangumi access token")
struct BangumiAccessTokenTests {
    @Test func bangumiTokenAuthMarkOmitsTheSecret() {
        let configuration = URLSessionConfiguration.ephemeral
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let anonymous = PublicGameMetadataProvider(source: .bangumi, session: session, networkAccess: {})
        let blank = PublicGameMetadataProvider(
            source: .bangumi, session: session, networkAccess: {}, bangumiAccessToken: " \n"
        )
        let signed = PublicGameMetadataProvider(
            source: .bangumi, session: session, networkAccess: {}, bangumiAccessToken: "secret-token"
        )
        let other = PublicGameMetadataProvider(
            source: .bangumi, session: session, networkAccess: {}, bangumiAccessToken: "other-token"
        )
        #expect(anonymous.bangumiAuthMark() == "anon")
        #expect(blank.bangumiAuthMark() == "anon")
        #expect(signed.bangumiAuthMark() != "anon")
        #expect(signed.bangumiAuthMark() != other.bangumiAuthMark())
        let key = signed.searchCacheKey(for: "作品")
        #expect(key.contains(signed.bangumiAuthMark()))
        #expect(!key.contains("secret-token"))
        #expect(key != anonymous.searchCacheKey(for: "作品"))
    }

    @Test func bangumiTokenSendsBearerAndIncludesRestrictedEntries() async throws {
        BangumiTokenProtocol.reset()
        defer { BangumiTokenProtocol.reset() }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiTokenProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }

        let anonymous = PublicGameMetadataProvider(source: .bangumi, session: session, networkAccess: {})
        _ = try await anonymous.search("作品")

        let signed = PublicGameMetadataProvider(
            source: .bangumi,
            session: session,
            networkAccess: {},
            bangumiAccessToken: "  secret-token\n"
        )
        let games = try await signed.search("作品")
        #expect(games.count == 1)
        _ = try await signed.refresh(sourceID: "1", includeCharacters: true)

        let vndb = PublicGameMetadataProvider(
            source: .vndb,
            session: session,
            networkAccess: {},
            bangumiAccessToken: "secret-token"
        )
        _ = try await vndb.search("作品")

        let calls = BangumiTokenProtocol.calls
        let bangumi = calls.filter { $0.host == "api.bgm.tv" }
        #expect(bangumi.count == 4)
        #expect(bangumi[0].path.contains("/search/"))
        #expect(bangumi[0].authorization == nil)
        #expect(!bangumi[0].includesRestricted)
        #expect(bangumi[1].authorization == "Bearer secret-token")
        #expect(bangumi[1].includesRestricted)
        #expect(bangumi[2].path == "/v0/subjects/1")
        #expect(bangumi[2].authorization == "Bearer secret-token")
        #expect(!bangumi[2].includesRestricted)
        #expect(bangumi[3].path == "/v0/subjects/1/characters")
        #expect(bangumi[3].authorization == "Bearer secret-token")
        let vndbCall = try #require(calls.first { $0.host == "api.vndb.org" })
        #expect(vndbCall.authorization == nil)
        #expect(!vndbCall.includesRestricted)
    }

    @Test func bangumiRefreshToleratesEmptyImageURLStrings() async throws {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiEmptyImageURLProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }

        let provider = PublicGameMetadataProvider(source: .bangumi, session: session, networkAccess: {})
        let refreshed = try await provider.refresh(sourceID: "1385", includeCharacters: true)
        #expect(refreshed.sourceID == "1385")
        #expect(refreshed.coverURL == nil)
        #expect(refreshed.characters?.count == 1)
        #expect(refreshed.characters?.first?.name == "浅井京介")
        #expect(refreshed.characters?.first?.imageURL == nil)
    }

    @Test func bangumiRefreshMapsInfoboxDeveloperAndFallsBackToPublisher() async throws {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiInfoboxProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let provider = PublicGameMetadataProvider(source: .bangumi, session: session, networkAccess: {})

        let developed = try await provider.refresh(sourceID: "1385", includeCharacters: false)
        #expect(developed.developer == "Key, Visual Arts")

        let published = try await provider.refresh(sourceID: "2", includeCharacters: false)
        #expect(published.developer == "5pb.")

        let malformed = try await provider.refresh(sourceID: "3", includeCharacters: false)
        #expect(malformed.developer == "")
    }

    @Test func bangumiDetailsFetchesInfoboxDeveloper() async throws {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [BangumiInfoboxProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let provider = PublicGameMetadataProvider(source: .bangumi, session: session, networkAccess: {})
        let candidate = try #require(try await provider.search("G線上の魔王").first)
        let details = try await provider.details(for: candidate, includeCharacters: false)
        #expect(details.developer == "Key, Visual Arts")
        #expect(details.sourceID == candidate.sourceID)
    }
}

private class BangumiInfoboxProtocol: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url else { return }
        let body: String
        if url.path.hasSuffix("/characters") {
            body = "[]"
        } else if url.path.contains("/search/") {
            body = """
            {"data":[{"id":1385,"name":"G線上の魔王","name_cn":"G弦上的魔王","summary":"简介"}]}
            """
        } else if url.path.hasSuffix("/3") {
            body = """
            {"id":3,"name":"Malformed","infobox":"not-an-array"}
            """
        } else if url.path.hasSuffix("/2") {
            body = """
            {"id":2,"name":"Published","infobox":[
              {"key":"发行","value":"5pb."},
              {"key":"别名","value":[{"k":"日文名","v":"G線上の魔王"}]}
            ]}
            """
        } else {
            body = """
            {"id":1385,"name":"G線上の魔王","name_cn":"G弦上的魔王","summary":"简介",
             "infobox":[
               {"key":"中文名","value":"G弦上的魔王"},
               {"key":"开发","value":[{"v":"Key"},{"v":"Visual Arts"}]},
               {"key":"发行","value":"5pb."},
               {"key":"官方网站","value":"https://example.org"}
             ]}
            """
        }
        guard let response = HTTPURLResponse(
            url: url, statusCode: 200, httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )
        else { return }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

private class BangumiEmptyImageURLProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url else { return }
        let body = if url.path.hasSuffix("/characters") {
            """
            [{
              "id": 10,
              "name": "浅井京介",
              "relation": "主角",
              "images": {"large": "", "medium": "", "common": "", "grid": ""},
              "actors": [{"id": 1, "name": "福山润"}]
            }]
            """
        } else {
            """
            {
              "id": 1385,
              "name": "G線上の魔王",
              "name_cn": "G弦上的魔王",
              "summary": "简介",
              "images": {"large": "", "medium": "", "common": "", "grid": ""}
            }
            """
        }
        guard let response = HTTPURLResponse(
            url: url, statusCode: 200, httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )
        else { return }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

private struct RecordedBangumiRequest: Equatable {
    var host: String
    var path: String
    var authorization: String?
    var includesRestricted: Bool
}

private class BangumiTokenProtocol: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var recorded: [RecordedBangumiRequest] = []
    static var calls: [RecordedBangumiRequest] { lock.withLock { recorded } }
    static func reset() { lock.withLock { recorded = [] } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let url = request.url
        let host = url?.host ?? ""
        let path = url?.path ?? ""
        let body = Self.body(of: request)
        var includesRestricted = false
        if let body,
           let payload = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
           let filter = payload["filter"] as? [String: Any] {
            includesRestricted = filter["nsfw"] as? Bool == true
        }
        if host == "api.bgm.tv" || host == "api.vndb.org" {
            let call = RecordedBangumiRequest(
                host: host,
                path: path,
                authorization: request.value(forHTTPHeaderField: "Authorization"),
                includesRestricted: includesRestricted
            )
            Self.lock.withLock { Self.recorded.append(call) }
        }
        let responseBody = if host == "api.vndb.org" {
            #"{"results":[]}"#
        } else if path.hasSuffix("/characters") {
            "[]"
        } else if path.contains("/search/") {
            """
            {"data":[{"id":1,"name":"Original","name_cn":"作品","summary":"简介"}]}
            """
        } else if host == "api.bgm.tv" {
            #"{"id":1,"name":"Original","name_cn":"作品","summary":"简介"}"#
        } else {
            "{}"
        }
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
