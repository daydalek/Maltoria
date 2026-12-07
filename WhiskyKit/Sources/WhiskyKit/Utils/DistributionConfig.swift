//
//  DistributionConfig.swift
//  WhiskyKit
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

public enum DistributionConfig {
    public static let projectRepository = "daydalek/Maltoria"
    public static let projectURL = "https://github.com/\(projectRepository)"
    public static let issuesURL = "\(projectURL)/issues"

    /// Base URL for GitHub Pages distribution
    public static let baseURL = "https://daydalek.github.io/Maltoria"

    /// Public static manifest maintained by the Wine release CI.
    public static let versionPlistURL =
        "https://raw.githubusercontent.com/daydalek/ge-proton-macos-wine/runtime-channel/WhiskyWineVersion.plist"

    /// GE-patched macOS Wine releases used by this fork.
    public static let wineRepository = "daydalek/ge-proton-macos-wine"

    /// Base URL for the Wine runtime assets.
    public static let releasesBaseURL = "https://github.com/\(wineRepository)/releases/download"

    /// URL for the Sparkle appcast feed
    public static let appcastURL = "\(baseURL)/appcast.xml"

    /// Constructs the download URL for Wine Libraries from GitHub Releases
    /// - Parameter version: The version string (e.g., "2.5.0")
    /// - Returns: The full URL to download Libraries.tar.gz from GitHub Releases
    public static func librariesURL(version: String) -> String {
        "\(releasesBaseURL)/v\(version)/Libraries.tar.gz"
    }

    public enum WineManifestError: LocalizedError, Equatable {
        case invalidManifest
        case httpStatus(Int)

        public var errorDescription: String? {
            switch self {
            case .invalidManifest:
                "The Wine version manifest has an invalid archive URL or SHA-256."
            case let .httpStatus(status):
                "Wine version manifest download returned HTTP \(status)."
            }
        }
    }

    private static let manifestCache = WineManifestCache()

    /// Normal checks share a one-hour cache. Setup and explicit retries fetch fresh metadata.
    public static func fetchWineManifest(
        session: URLSession = .shared, useCache: Bool = true
    ) async throws -> WhiskyWineVersion {
        try NetworkSettings.requireNetwork()
        let data = try await manifestCache.fetch(session: session, useCache: useCache)
        return try PropertyListDecoder().decode(WhiskyWineVersion.self, from: data)
    }

    public static func librariesURL(for manifest: WhiskyWineVersion) throws -> URL {
        let value = manifest.downloadURL ?? librariesURL(version: manifest.version.description)
        guard let url = URL(string: value), url.scheme == "https", url.host == "github.com",
              url.user == nil, url.password == nil, url.query == nil,
              url.path.hasPrefix("/\(wineRepository)/releases/download/"),
              url.lastPathComponent == "Libraries.tar.gz"
        else { throw WineManifestError.invalidManifest }
        return url
    }
}

/// Code-only download configuration placeholder for the standalone Hitode `adv-run`
/// CLI release built by GitHub Actions for Apple Silicon macOS.
///
/// Intentionally not exposed in the UI: once `daydalek/hitode` publishes a stable
/// release channel manifest, populate ``versionManifestURL`` (or ``pinnedReleaseTag``)
/// and wire `AdvRunInstaller` in `WhiskyApplication` to download and verify it.
public enum AdvRunDistribution {
    /// Upstream repository that builds the standalone `adv-run` CLI archive.
    public static let repository = "daydalek/hitode"

    /// Base URL for GitHub Release asset downloads.
    public static let releasesBaseURL = "https://github.com/\(repository)/releases/download"

    /// Placeholder manifest URL for automated `adv-run` CLI version discovery.
    /// Set to the published raw/Pages manifest URL once the release channel is live.
    public static let versionManifestURL: String? = nil

    /// Optional pinned release tag placeholder (e.g. `"v0.1.0"`) for direct downloads.
    public static let pinnedReleaseTag: String? = nil

    /// Expected stripped Wine 11 runtime archive companion asset name.
    public static let wineRuntimeAssetName = "wine11-sse-strip.tar.xz"

    /// Whether a GitHub download endpoint has been configured in code.
    public static var isDownloadConfigured: Bool {
        versionManifestURL != nil || pinnedReleaseTag != nil
    }

    /// Expected standalone CLI archive filename produced by `hitode/.github/workflows/release.yml`.
    public static func cliArchiveName(version: String) -> String {
        "Hitode-\(version)-adv-run-macos-arm64.tar.gz"
    }

    /// Constructs and validates the GitHub Release URL for the `adv-run` CLI tarball.
    public static func cliDownloadURL(version: String) -> URL? {
        let normalized = version.hasPrefix("v") ? String(version.dropFirst()) : version
        guard !normalized.isEmpty else { return nil }
        let asset = cliArchiveName(version: normalized)
        let raw = "\(releasesBaseURL)/v\(normalized)/\(asset)"
        guard let url = URL(string: raw),
              url.scheme == "https",
              url.host == "github.com",
              url.user == nil,
              url.password == nil,
              url.query == nil,
              url.path.hasPrefix("/\(repository)/releases/download/"),
              url.lastPathComponent == asset
        else {
            return nil
        }
        return url
    }

    /// Constructs and validates the GitHub Release URL for the stripped Wine 11 companion archive.
    public static func wineRuntimeDownloadURL(version: String) -> URL? {
        let normalized = version.hasPrefix("v") ? String(version.dropFirst()) : version
        guard !normalized.isEmpty else { return nil }
        let raw = "\(releasesBaseURL)/v\(normalized)/\(wineRuntimeAssetName)"
        guard let url = URL(string: raw),
              url.scheme == "https",
              url.host == "github.com",
              url.user == nil,
              url.password == nil,
              url.query == nil,
              url.path.hasPrefix("/\(repository)/releases/download/"),
              url.lastPathComponent == wineRuntimeAssetName
        else {
            return nil
        }
        return url
    }

    /// Metadata schema reserved for the future GitHub release manifest.
    public struct ReleaseManifest: Codable, Equatable, Sendable {
        public let version: String
        public let cliDownloadURL: String?
        public let cliSHA256: String?
        public let wineRuntimeDownloadURL: String?
        public let wineRuntimeSHA256: String?

        public init(
            version: String,
            cliDownloadURL: String? = nil,
            cliSHA256: String? = nil,
            wineRuntimeDownloadURL: String? = nil,
            wineRuntimeSHA256: String? = nil
        ) {
            self.version = version
            self.cliDownloadURL = cliDownloadURL
            self.cliSHA256 = cliSHA256
            self.wineRuntimeDownloadURL = wineRuntimeDownloadURL
            self.wineRuntimeSHA256 = wineRuntimeSHA256
        }
    }
}

private actor WineManifestCache {
    private var data: Data?
    private var checkedAt: Date?

    func fetch(session: URLSession, useCache: Bool) async throws -> Data {
        if useCache, let data, let checkedAt, Date().timeIntervalSince(checkedAt) < 3_600 {
            return data
        }
        guard let url = URL(string: DistributionConfig.versionPlistURL) else {
            throw DistributionConfig.WineManifestError.invalidManifest
        }
        var request = URLRequest(url: url)
        request.cachePolicy = .reloadRevalidatingCacheData
        request.timeoutInterval = 30
        try NetworkSettings.requireNetwork()
        let (fresh, response) = try await session.data(for: request)
        if let http = response as? HTTPURLResponse, !(200 ... 299).contains(http.statusCode) {
            throw DistributionConfig.WineManifestError.httpStatus(http.statusCode)
        }
        let manifest = try PropertyListDecoder().decode(WhiskyWineVersion.self, from: fresh)
        _ = try DistributionConfig.librariesURL(for: manifest)
        guard manifest.sha256 != nil else { throw DistributionConfig.WineManifestError.invalidManifest }
        data = fresh
        checkedAt = Date()
        return fresh
    }
}
