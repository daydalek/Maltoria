//
//  AdvRunManifestFetchTests.swift
//  WhiskyKitTests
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
@testable import WhiskyKit
import XCTest

private final class AdvRunManifestStubState: @unchecked Sendable {
    private let lock = NSLock()
    private var data = Data()
    private var status = 200
    private var v2Status: Int?
    private var requests: [URL] = []

    func set(data: Data, status: Int = 200, v2Status: Int? = nil) {
        lock.lock()
        defer { lock.unlock() }
        self.data = data
        self.status = status
        self.v2Status = v2Status
    }

    func resetRequests() {
        lock.lock()
        defer { lock.unlock() }
        requests.removeAll()
    }

    func response(for url: URL) -> (Data, Int) {
        lock.lock()
        defer { lock.unlock() }
        requests.append(url)
        if let v2Status, url.pathComponents.contains("runtime-channel-v2") {
            return (Data(), v2Status)
        }
        return (data, status)
    }

    func requestedURLs() -> [URL] {
        lock.lock()
        defer { lock.unlock() }
        return requests
    }
}

private final class AdvRunManifestStubProtocol: URLProtocol, @unchecked Sendable {
    static let state = AdvRunManifestStubState()

    override static func canInit(with request: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let (data, status) = Self.state.response(for: url)
        guard let response = HTTPURLResponse(
            url: url,
            statusCode: status,
            httpVersion: nil,
            headerFields: nil
        )
        else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

final class AdvRunManifestFetchTests: XCTestCase {
    private func makeStubSession() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AdvRunManifestStubProtocol.self]
        return URLSession(configuration: config)
    }

    private func encodedManifest(version: String) throws -> Data {
        let tag = "adv-run-v\(version)"
        let base = "https://github.com/daydalek/hitode/releases/download/\(tag)"
        let cliURL = "\(base)/Hitode-\(version)-adv-run-macos-arm64.tar.gz"
        let wineURL = "\(base)/wine11-sse-strip.tar.xz"
        let manifest = AdvRunDistribution.ReleaseManifest(
            schemaVersion: 1,
            version: version,
            tag: tag,
            cliDownloadURL: cliURL,
            cliSHA256: String(repeating: "a", count: 64),
            wineRuntimeDownloadURL: wineURL,
            wineRuntimeSHA256: String(repeating: "b", count: 64),
            publishedAt: "2026-12-09T09:30:00Z"
        )
        return try JSONEncoder().encode(manifest)
    }

    func testWine64RequiresCoherentV2Release() throws {
        let base = "https://github.com/daydalek/hitode/releases/download/adv-run-v0.3.4/"
        let hash = String(repeating: "b", count: 64)
        func manifest(_ schema: Int, _ name: String?) -> AdvRunDistribution.ReleaseManifest {
            .init(
                schemaVersion: schema,
                version: "0.3.4",
                tag: "adv-run-v0.3.4",
                cliDownloadURL: base + "Hitode-0.3.4-adv-run-macos-arm64.tar.gz",
                cliSHA256: hash,
                wineRuntimeDownloadURL: base + "wine11-sse-strip.tar.xz",
                wineRuntimeSHA256: hash,
                wine64RuntimeDownloadURL: name.map { base + $0 },
                wine64RuntimeSHA256: hash
            )
        }
        try AdvRunDistribution.validateManifest(manifest(2, "wine11-win64.tar.xz"))
        XCTAssertThrowsError(try AdvRunDistribution.validateManifest(manifest(1, "wine11-win64.tar.xz")))
        XCTAssertThrowsError(try AdvRunDistribution.validateManifest(manifest(2, nil)))
        XCTAssertThrowsError(try AdvRunDistribution.validateManifest(manifest(2, "../wrong/wine11-win64.tar.xz")))
        XCTAssertThrowsError(try AdvRunDistribution.validateManifest(manifest(3, "wine11-win64.tar.xz")))
    }

    func testOnlyMissingStableV2FallsBackToLegacyChannel() async throws {
        let session = makeStubSession()
        defer { session.invalidateAndCancel() }
        let stub = AdvRunManifestStubProtocol.state
        stub.resetRequests()
        try stub.set(data: encodedManifest(version: "0.3.3"), v2Status: 404)
        let legacy = try await AdvRunDistribution.fetchCompatibleManifest(session: session, useCache: false)
        XCTAssertEqual(legacy.version, "0.3.3")
        XCTAssertEqual(
            stub.requestedURLs().map { $0.deletingLastPathComponent().lastPathComponent },
            ["runtime-channel-v2", "runtime-channel"]
        )
        stub.resetRequests()
        try stub.set(data: encodedManifest(version: "0.3.3"), v2Status: 503)
        do {
            _ = try await AdvRunDistribution.fetchCompatibleManifest(session: session, useCache: false)
            XCTFail("Unexpected downgrade")
        } catch {
            XCTAssertEqual(error as? AdvRunDistribution.ManifestError, .httpStatus(503))
        }
        XCTAssertEqual(stub.requestedURLs().count, 1)
    }

    func testManifestCacheAndManualRefresh() async throws {
        let session = makeStubSession()
        defer { session.invalidateAndCancel() }
        AdvRunManifestStubProtocol.state.resetRequests()

        try AdvRunManifestStubProtocol.state.set(data: encodedManifest(version: "0.3.1"))
        let first = try await AdvRunDistribution.fetchManifest(session: session, useCache: false)
        XCTAssertEqual(first.version, "0.3.1")
        let cliAsset = try AdvRunDistribution.cliDownloadURL(for: first).lastPathComponent
        XCTAssertEqual(cliAsset, "Hitode-0.3.1-adv-run-macos-arm64.tar.gz")
        let wineAsset = try AdvRunDistribution.wineRuntimeDownloadURL(for: first).lastPathComponent
        XCTAssertEqual(wineAsset, "wine11-sse-strip.tar.xz")

        try AdvRunManifestStubProtocol.state.set(data: encodedManifest(version: "0.3.2"))
        let cached = try await AdvRunDistribution.fetchManifest(session: session, useCache: true)
        XCTAssertEqual(cached.version, "0.3.1")
        XCTAssertEqual(AdvRunManifestStubProtocol.state.requestedURLs().count, 1)

        let fresh = try await AdvRunDistribution.fetchManifest(session: session, useCache: false)
        XCTAssertEqual(fresh.version, "0.3.2")

        AdvRunManifestStubProtocol.state.set(data: Data(), status: 404)
        do {
            _ = try await AdvRunDistribution.fetchManifest(session: session, useCache: false)
            XCTFail("Expected HTTP 404 failure")
        } catch {
            XCTAssertEqual(error as? AdvRunDistribution.ManifestError, .httpStatus(404))
        }
        let retained = try await AdvRunDistribution.fetchManifest(session: session, useCache: true)
        XCTAssertEqual(retained.version, "0.3.2")
    }

    func testManifestRejectsExternalDownloadURL() async throws {
        let session = makeStubSession()
        defer { session.invalidateAndCancel() }
        let wineURL = "https://github.com/daydalek/hitode/releases/download/adv-run-v0.3.3/wine11-sse-strip.tar.xz"
        let evil = AdvRunDistribution.ReleaseManifest(
            version: "0.3.3",
            tag: "adv-run-v0.3.3",
            cliDownloadURL: "https://evil.example/Hitode-0.3.3-adv-run-macos-arm64.tar.gz",
            cliSHA256: String(repeating: "a", count: 64),
            wineRuntimeDownloadURL: wineURL,
            wineRuntimeSHA256: String(repeating: "b", count: 64)
        )
        try AdvRunManifestStubProtocol.state.set(data: JSONEncoder().encode(evil), status: 200)
        do {
            _ = try await AdvRunDistribution.fetchManifest(session: session, useCache: false)
            XCTFail("Expected invalidManifest error")
        } catch {
            XCTAssertEqual(error as? AdvRunDistribution.ManifestError, .invalidManifest)
        }
    }

    func testTarUntarSupportsXZArchives() throws {
        let fileManager = FileManager.default
        let temp = fileManager.temporaryDirectory
            .appendingPathComponent("tar-xz-test-\(UUID().uuidString)", isDirectory: true)
        defer { try? fileManager.removeItem(at: temp) }

        let srcDir = temp.appendingPathComponent("src/wine11-sse-strip", isDirectory: true)
        try fileManager.createDirectory(at: srcDir, withIntermediateDirectories: true)
        try Data("hello-xz\n".utf8).write(to: srcDir.appendingPathComponent("marker.txt"))

        let archive = temp.appendingPathComponent("wine11-sse-strip.tar.xz")
        let tar = Process()
        tar.executableURL = URL(fileURLWithPath: "/usr/bin/tar")
        tar.arguments = [
            "-cJf", archive.path, "-C", temp.appendingPathComponent("src").path, "wine11-sse-strip"
        ]
        try tar.run()
        tar.waitUntilExit()
        XCTAssertEqual(tar.terminationStatus, 0)

        let outDir = temp.appendingPathComponent("out", isDirectory: true)
        try fileManager.createDirectory(at: outDir, withIntermediateDirectories: true)
        try Tar.untar(tarBall: archive, toURL: outDir)

        let extracted = try String(
            contentsOf: outDir.appendingPathComponent("wine11-sse-strip/marker.txt"),
            encoding: .utf8
        )
        XCTAssertEqual(extracted, "hello-xz\n")
    }
}
