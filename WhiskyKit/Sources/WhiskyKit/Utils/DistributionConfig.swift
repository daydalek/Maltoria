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

/// Download configuration and static manifest discovery for the standalone
/// Hitode `adv-run` CLI + stripped Wine 11 companion runtime built by
/// `daydalek/hitode/.github/workflows/adv-run-runtime.yml` for Apple Silicon macOS.
public enum AdvRunDistribution {
    /// Upstream repository that builds the standalone `adv-run` CLI and Wine 11 runtime archives.
    public static let repository = "daydalek/hitode"

    /// Static branch holding the latest validated manifest.
    public static let channelBranch = "runtime-channel"

    /// Manifest filename published on ``channelBranch`` and attached to each release.
    public static let manifestAssetName = "adv-run-manifest.json"

    /// Tag prefix used by `adv-run-runtime.yml` releases (e.g. `adv-run-v0.3.1`).
    public static let releaseTagPrefix = "adv-run-v"

    /// Base URL for GitHub Release asset downloads.
    public static let releasesBaseURL = "https://github.com/\(repository)/releases/download"

    /// Public static manifest URL maintained by `adv-run-runtime.yml`.
    public static let versionManifestURL: String? =
        "https://raw.githubusercontent.com/\(repository)/\(channelBranch)/\(manifestAssetName)"

    /// Optional pinned release tag override for direct downloads (nil = follow manifest channel).
    public static let pinnedReleaseTag: String? = nil

    /// Expected stripped Wine 11 runtime archive companion asset name.
    public static let wineRuntimeAssetName = "wine11-sse-strip.tar.xz"
    public static let wine64RuntimeAssetName = "wine11-win64.tar.xz"

    /// Whether a GitHub download endpoint has been configured in code.
    public static var isDownloadConfigured: Bool {
        versionManifestURL != nil || pinnedReleaseTag != nil
    }

    public enum ManifestError: LocalizedError, Equatable {
        case notConfigured
        case invalidManifest
        case httpStatus(Int)

        public var errorDescription: String? {
            switch self {
            case .notConfigured:
                "Hitode runtime manifest URL is not configured."
            case .invalidManifest:
                "The Hitode runtime manifest has an invalid version, archive URL, or SHA-256."
            case let .httpStatus(status):
                "Hitode runtime manifest download returned HTTP \(status)."
            }
        }
    }

    /// Expected standalone CLI archive filename produced by `hitode/.github/workflows/adv-run-runtime.yml`.
    public static func cliArchiveName(version: String) -> String {
        let normalized = normalizedVersion(version)
        return "Hitode-\(normalized)-adv-run-macos-arm64.tar.gz"
    }

    /// Normalizes a version string by stripping an optional `adv-run-v` or `v` prefix.
    public static func normalizedVersion(_ raw: String) -> String {
        if raw.hasPrefix(releaseTagPrefix) {
            return String(raw.dropFirst(releaseTagPrefix.count))
        }
        if raw.hasPrefix("v") {
            return String(raw.dropFirst())
        }
        return raw
    }

    /// Validates canonical `X.Y.Z` or `X.Y.Z-suffix` version strings.
    public static func isValidVersion(_ raw: String) -> Bool {
        parseVersion(raw) != nil
    }

    /// Compares two Hitode runtime versions (`X.Y.Z` / `X.Y.Z-prerelease`),
    /// ordering stable releases above prereleases with the same base version.
    public static func compareVersions(_ lhs: String, _ rhs: String) -> ComparisonResult {
        guard let left = parseVersion(lhs), let right = parseVersion(rhs) else {
            return lhs.compare(rhs, options: .numeric)
        }
        let leftCore = (left.major, left.minor, left.patch)
        let rightCore = (right.major, right.minor, right.patch)
        if leftCore != rightCore {
            return leftCore < rightCore ? .orderedAscending : .orderedDescending
        }
        return comparePrerelease(left.prerelease, right.prerelease)
    }

    private static func comparePrerelease(_ lhs: [String], _ rhs: [String]) -> ComparisonResult {
        if lhs.isEmpty || rhs.isEmpty {
            if lhs.isEmpty, rhs.isEmpty {
                return .orderedSame
            }
            return lhs.isEmpty ? .orderedDescending : .orderedAscending
        }
        for (lPart, rPart) in zip(lhs, rhs) where lPart != rPart {
            switch (UInt64(lPart), UInt64(rPart)) {
            case let (.some(lNum), .some(rNum)):
                return lNum < rNum ? .orderedAscending : .orderedDescending
            case (.some, .none):
                return .orderedAscending
            case (.none, .some):
                return .orderedDescending
            case (.none, .none):
                return lPart < rPart ? .orderedAscending : .orderedDescending
            }
        }
        if lhs.count == rhs.count {
            return .orderedSame
        }
        return lhs.count < rhs.count ? .orderedAscending : .orderedDescending
    }

    public static func isValidSHA256(_ value: String?) -> Bool {
        guard let value, value.count == 64 else { return false }
        return value.unicodeScalars.allSatisfy { scalar in
            (scalar >= "0" && scalar <= "9") || (scalar >= "a" && scalar <= "f")
        }
    }

    /// Constructs and validates the GitHub Release URL for the `adv-run` CLI tarball.
    public static func cliDownloadURL(version: String, tag: String? = nil) -> URL? {
        let normalized = normalizedVersion(version)
        guard isValidVersion(normalized) else { return nil }
        let effectiveTag = tag ?? "\(releaseTagPrefix)\(normalized)"
        let asset = cliArchiveName(version: normalized)
        return validatedReleaseAssetURL("\(releasesBaseURL)/\(effectiveTag)/\(asset)", expectedFilename: asset)
    }

    /// Constructs and validates the GitHub Release URL for the stripped Wine 11 companion archive.
    public static func wineRuntimeDownloadURL(version: String, tag: String? = nil) -> URL? {
        let normalized = normalizedVersion(version)
        guard isValidVersion(normalized) else { return nil }
        let effectiveTag = tag ?? "\(releaseTagPrefix)\(normalized)"
        return validatedReleaseAssetURL(
            "\(releasesBaseURL)/\(effectiveTag)/\(wineRuntimeAssetName)",
            expectedFilename: wineRuntimeAssetName
        )
    }

    /// Validates and returns the CLI archive URL from a decoded release manifest.
    public static func cliDownloadURL(for manifest: ReleaseManifest) throws -> URL {
        guard isValidVersion(manifest.version) else { throw ManifestError.invalidManifest }
        let asset = cliArchiveName(version: manifest.version)
        let candidate = manifest.cliDownloadURL
            ?? "\(releasesBaseURL)/\(manifest.tag ?? "\(releaseTagPrefix)\(manifest.version)")/\(asset)"
        guard let url = validatedReleaseAssetURL(candidate, expectedFilename: asset) else {
            throw ManifestError.invalidManifest
        }
        return url
    }

    /// Validates and returns the Wine 11 companion archive URL from a decoded release manifest.
    public static func wineRuntimeDownloadURL(for manifest: ReleaseManifest) throws -> URL {
        guard isValidVersion(manifest.version) else { throw ManifestError.invalidManifest }
        let candidate = manifest.wineRuntimeDownloadURL
            ?? "\(releasesBaseURL)/\(manifest.tag ?? "\(releaseTagPrefix)\(manifest.version)")/\(wineRuntimeAssetName)"
        guard let url = validatedReleaseAssetURL(candidate, expectedFilename: wineRuntimeAssetName) else {
            throw ManifestError.invalidManifest
        }
        return url
    }

    /// Validates every required field of a decoded release manifest.
    public static func validateManifest(_ manifest: ReleaseManifest) throws {
        guard isValidVersion(manifest.version),
              isValidSHA256(manifest.cliSHA256),
              isValidSHA256(manifest.wineRuntimeSHA256)
        else {
            throw ManifestError.invalidManifest
        }
        _ = try cliDownloadURL(for: manifest)
        _ = try wineRuntimeDownloadURL(for: manifest)
        switch manifest.schemaVersion ?? 1 {
        case 1:
            guard manifest.wine64RuntimeDownloadURL == nil, manifest.wine64RuntimeSHA256 == nil
            else { throw ManifestError.invalidManifest }
        case 2:
            let tag = releaseTagPrefix + manifest.version
            let base = "\(releasesBaseURL)/\(tag)/"
            guard manifest.tag == tag,
                  manifest.cliDownloadURL == base + cliArchiveName(version: manifest.version),
                  manifest.wineRuntimeDownloadURL == base + wineRuntimeAssetName,
                  manifest.wine64RuntimeDownloadURL == base + wine64RuntimeAssetName,
                  isValidSHA256(manifest.wine64RuntimeSHA256)
            else { throw ManifestError.invalidManifest }
        default: throw ManifestError.invalidManifest
        }
    }

    /// Keep the original channel readable until the first dual-architecture release.
    /// Never fall back on transport, integrity or decoding errors.
    public static func fetchCompatibleManifest(
        session: URLSession = .shared, useCache: Bool = true, beta: Bool = false
    ) async throws -> ReleaseManifest {
        let branch = beta ? "runtime-channel-beta" : "runtime-channel-v2"
        let url = "https://raw.githubusercontent.com/\(repository)/\(branch)/\(manifestAssetName)"
        do {
            let manifest = try await fetchManifest(session: session, useCache: useCache, manifestURL: url)
            guard manifest.schemaVersion == 2 else { throw ManifestError.invalidManifest }
            return manifest
        } catch ManifestError.httpStatus(404) where !beta {
            return try await fetchManifest(session: session, useCache: useCache)
        }
    }

    private static let manifestCache = AdvRunManifestCache()

    /// Fetches and validates `adv-run-manifest.json` from the static `runtime-channel` branch.
    /// Normal checks share a one-hour cache; explicit checks and installs pass `useCache: false`.
    public static func fetchManifest(
        session: URLSession = .shared,
        useCache: Bool = true,
        manifestURL: String? = versionManifestURL
    ) async throws -> ReleaseManifest {
        try NetworkSettings.requireNetwork()
        guard let manifestURL else {
            throw ManifestError.notConfigured
        }
        let data = try await manifestCache.fetch(
            session: session,
            useCache: useCache,
            manifestURL: manifestURL
        )
        let manifest = try JSONDecoder().decode(ReleaseManifest.self, from: data)
        try validateManifest(manifest)
        return manifest
    }

    private static func validatedReleaseAssetURL(_ raw: String, expectedFilename: String) -> URL? {
        guard !raw.contains(".."),
              let url = URL(string: raw),
              url.scheme == "https",
              url.host == "github.com",
              url.user == nil,
              url.password == nil,
              url.query == nil,
              url.fragment == nil,
              url.path.hasPrefix("/\(repository)/releases/download/"),
              url.lastPathComponent == expectedFilename
        else {
            return nil
        }
        let components = url.pathComponents
        // ["/", owner, repo, "releases", "download", tag, asset]
        guard components.count == 7, !components[5].isEmpty, components[5] != ".", components[5] != ".." else {
            return nil
        }
        return url
    }

    private struct ParsedVersion {
        let major: UInt64
        let minor: UInt64
        let patch: UInt64
        let prerelease: [String]
    }

    private static func parseVersion(_ raw: String) -> ParsedVersion? {
        guard !raw.isEmpty, raw.count <= 64 else { return nil }
        let split = raw.split(separator: "-", maxSplits: 1, omittingEmptySubsequences: false)
        let coreParts = split[0].split(separator: ".", omittingEmptySubsequences: false)
        guard coreParts.count == 3,
              let major = UInt64(coreParts[0]),
              let minor = UInt64(coreParts[1]),
              let patch = UInt64(coreParts[2])
        else {
            return nil
        }
        var pre: [String] = []
        if split.count == 2 {
            let suffix = String(split[1])
            guard !suffix.isEmpty else { return nil }
            let parts = suffix.split(separator: ".", omittingEmptySubsequences: false).map(String.init)
            for part in parts {
                guard !part.isEmpty,
                      part.unicodeScalars.allSatisfy({
                          ($0 >= "0" && $0 <= "9") || ($0 >= "A" && $0 <= "Z")
                              || ($0 >= "a" && $0 <= "z") || $0 == "-"
                      })
                else {
                    return nil
                }
            }
            pre = parts
        }
        return ParsedVersion(major: major, minor: minor, patch: patch, prerelease: pre)
    }

    /// Metadata schema published at `runtime-channel/adv-run-manifest.json`.
    public struct ReleaseManifest: Codable, Equatable, Sendable {
        public let schemaVersion: Int?
        public let version: String
        public let tag: String?
        public let cliDownloadURL: String?
        public let cliSHA256: String?
        public let wineRuntimeDownloadURL: String?
        public let wineRuntimeSHA256: String?
        public let wine64RuntimeDownloadURL: String?
        public let wine64RuntimeSHA256: String?
        public let publishedAt: String?

        public init(
            schemaVersion: Int? = 1,
            version: String,
            tag: String? = nil,
            cliDownloadURL: String? = nil,
            cliSHA256: String? = nil,
            wineRuntimeDownloadURL: String? = nil,
            wineRuntimeSHA256: String? = nil,
            wine64RuntimeDownloadURL: String? = nil,
            wine64RuntimeSHA256: String? = nil,
            publishedAt: String? = nil
        ) {
            self.schemaVersion = schemaVersion
            self.version = version
            self.tag = tag
            self.cliDownloadURL = cliDownloadURL
            self.cliSHA256 = cliSHA256
            self.wineRuntimeDownloadURL = wineRuntimeDownloadURL
            self.wineRuntimeSHA256 = wineRuntimeSHA256
            self.wine64RuntimeDownloadURL = wine64RuntimeDownloadURL
            self.wine64RuntimeSHA256 = wine64RuntimeSHA256
            self.publishedAt = publishedAt
        }
    }
}

private actor AdvRunManifestCache {
    private var cachedURL: String?
    private var data: Data?
    private var checkedAt: Date?

    func fetch(session: URLSession, useCache: Bool, manifestURL: String) async throws -> Data {
        if useCache,
           cachedURL == manifestURL,
           let data,
           let checkedAt,
           Date().timeIntervalSince(checkedAt) < 3_600 {
            return data
        }
        guard let url = URL(string: manifestURL), url.scheme == "https" else {
            throw AdvRunDistribution.ManifestError.invalidManifest
        }
        var request = URLRequest(url: url)
        request.cachePolicy = .reloadRevalidatingCacheData
        request.timeoutInterval = 30
        try NetworkSettings.requireNetwork()
        let (fresh, response) = try await session.data(for: request)
        if let http = response as? HTTPURLResponse, !(200 ... 299).contains(http.statusCode) {
            throw AdvRunDistribution.ManifestError.httpStatus(http.statusCode)
        }
        guard fresh.count <= 65_536 else {
            throw AdvRunDistribution.ManifestError.invalidManifest
        }
        let manifest: AdvRunDistribution.ReleaseManifest
        do {
            manifest = try JSONDecoder().decode(AdvRunDistribution.ReleaseManifest.self, from: fresh)
        } catch {
            throw AdvRunDistribution.ManifestError.invalidManifest
        }
        try AdvRunDistribution.validateManifest(manifest)
        cachedURL = manifestURL
        data = fresh
        checkedAt = Date()
        return fresh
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
