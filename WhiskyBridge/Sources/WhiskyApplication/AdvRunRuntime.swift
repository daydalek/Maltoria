//
//  AdvRunRuntime.swift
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

#if canImport(CryptoKit)
import CryptoKit
#endif
import Foundation
import WhiskyBridgeProtocol
import WhiskyCore

/// First-class execution backend selector persisted per program.
public enum ExecutionBackend: String, Codable, Equatable, Sendable {
    case wine
    case advRun = "adv-run"
    case native
}

/// Platform capability gate and constants for the Hitode `adv-run` backend.
public enum AdvRunPlatform {
    public static let backendID = ExecutionBackend.advRun.rawValue
    public static let displayName = "Hitode (adv-run)"
    public static let capability = "adv_run.backend"

    /// User-selected native installations on either ARM64 host.
    public static var supportsLocalDirectory: Bool {
        #if (os(Linux) || os(macOS)) && arch(arm64)
        return true
        #else
        return false
        #endif
    }

    public static var canLaunch: Bool { isSupported || supportsLocalDirectory }

    /// The managed distribution is only available on Apple Silicon macOS.
    public static var isSupported: Bool {
        #if os(macOS) && arch(arm64)
        return true
        #else
        return false
        #endif
    }
}

/// Download/install endpoint configuration for the GitHub-built `adv-run`
/// CLI artifact (`Hitode-<version>-adv-run-macos-arm64.tar.gz`) and stripped Wine 11
/// companion runtime published by `daydalek/hitode`.
public enum AdvRunDownloadPlaceholder {
    public static let repository = "daydalek/hitode"
    public static let channelBranch = "runtime-channel"
    public static let manifestAssetName = "adv-run-manifest.json"
    public static let releaseTagPrefix = "adv-run-v"
    public static let releasesBaseURL = "https://github.com/\(repository)/releases/download"
    /// Public static manifest URL maintained by `daydalek/hitode`'s `adv-run-runtime.yml`.
    public static let manifestURL: URL? = URL(
        string: "https://raw.githubusercontent.com/\(repository)/\(channelBranch)/\(manifestAssetName)"
    )
    /// Optional pinned release tag override (nil = follow `manifestURL`).
    public static let pinnedTag: String? = nil
    public static let wineRuntimeAssetName = "wine11-sse-strip.tar.xz"

    public static var isConfigured: Bool {
        manifestURL != nil || pinnedTag != nil
    }

    public static func cliArchiveName(version: String) -> String {
        let clean = normalizedVersion(version)
        return "Hitode-\(clean)-adv-run-macos-arm64.tar.gz"
    }

    public static func cliDownloadURL(version: String, tag: String? = nil) -> URL? {
        let clean = normalizedVersion(version)
        guard !clean.isEmpty,
              !clean.contains(".."),
              !clean.contains("/"),
              !clean.contains("?"),
              !clean.contains("#")
        else { return nil }
        let asset = cliArchiveName(version: clean)
        let effectiveTag = tag ?? "\(releaseTagPrefix)\(clean)"
        let raw = "\(releasesBaseURL)/\(effectiveTag)/\(asset)"
        guard let url = URL(string: raw),
              url.scheme == "https",
              url.host == "github.com",
              url.user == nil,
              url.password == nil,
              url.query == nil,
              url.fragment == nil,
              url.path.hasPrefix("/\(repository)/releases/download/"),
              url.lastPathComponent == asset
        else {
            return nil
        }
        return url
    }

    private static func normalizedVersion(_ raw: String) -> String {
        if raw.hasPrefix(releaseTagPrefix) {
            return String(raw.dropFirst(releaseTagPrefix.count))
        }
        if raw.hasPrefix("v") {
            return String(raw.dropFirst())
        }
        return raw
    }
}

/// Per-program Hitode `adv-run` runtime settings.
/// Only stores options that genuinely diverge from Wine's Run Settings;
/// shared settings (locale, launch arguments, environment variables,
/// translation preset, run history, shortcuts) reuse Wine's storage and UI.
public struct AdvRunSettings: Codable, Equatable, Sendable {
    public static let validCodepages: Set<String> = ["auto", "932", "936", "950"]
    public static let validCpuBackends: Set<String> = ["jit", "interpreter"]
    public static let validCompileStrategies: Set<String> = ["speed", "fast"]
    public static let validCodecKernels: Set<String> = ["native", "guest", "verify"]
    public static let validUpscalers: Set<String> = ["off", "anime4k", "cunny", "artcnn", "k7"]
    public static let validScalings: Set<String> = ["fit", "integer", "stretch"]

    public var codepage: String
    public var cpuBackend: String
    public var compileStrategy: String
    public var audioEnabled: Bool
    public var timeSkipEnabled: Bool
    public var codecKernels: String
    public var gpuSoftware: Bool
    public var d3d9Sm3: Bool
    public var upscaler: String
    public var scaling: String
    public var windowWidth: Int?
    public var windowHeight: Int?
    public var dataDirectory: String?
    public var cdromImage: String?

    public init(
        codepage: String = "auto",
        cpuBackend: String = "jit",
        compileStrategy: String = "speed",
        audioEnabled: Bool = true,
        timeSkipEnabled: Bool = true,
        codecKernels: String = "native",
        gpuSoftware: Bool = false,
        d3d9Sm3: Bool = false,
        upscaler: String = "off",
        scaling: String = "fit",
        windowWidth: Int? = nil,
        windowHeight: Int? = nil,
        dataDirectory: String? = nil,
        cdromImage: String? = nil
    ) {
        self.codepage = codepage
        self.cpuBackend = cpuBackend
        self.compileStrategy = compileStrategy
        self.audioEnabled = audioEnabled
        self.timeSkipEnabled = timeSkipEnabled
        self.codecKernels = codecKernels
        self.gpuSoftware = gpuSoftware
        self.d3d9Sm3 = d3d9Sm3
        self.upscaler = upscaler
        self.scaling = scaling
        self.windowWidth = windowWidth
        self.windowHeight = windowHeight
        self.dataDirectory = dataDirectory
        self.cdromImage = cdromImage
    }

    /// Returns an explicit codepage (`932`/`936`/`950`) when configured, or `"auto"`
    /// so `adv-run` can run its built-in executable/directory codepage detection
    /// instead of overriding Chinese-patched games with `ja_JP`'s Shift-JIS.
    public func resolvedCodepage(programLocale: String) -> String {
        _ = programLocale
        if codepage != "auto", Self.validCodepages.contains(codepage) {
            return codepage
        }
        return "auto"
    }

    public func wireValue() -> JSONValue {
        .object([
            "codepage": .string(codepage),
            "cpuBackend": .string(cpuBackend),
            "compileStrategy": .string(compileStrategy),
            "audioEnabled": .bool(audioEnabled),
            "timeSkipEnabled": .bool(timeSkipEnabled),
            "codecKernels": .string(codecKernels),
            "gpuSoftware": .bool(gpuSoftware),
            "d3d9Sm3": .bool(d3d9Sm3),
            "upscaler": .string(upscaler),
            "scaling": .string(scaling),
            "windowWidth": windowWidth.map { .integer(Int64($0)) } ?? .null,
            "windowHeight": windowHeight.map { .integer(Int64($0)) } ?? .null,
            "dataDirectory": dataDirectory.map(JSONValue.string) ?? .null,
            "cdromImage": cdromImage.map(JSONValue.string) ?? .null
        ])
    }

    public func plistDictionary() -> [String: Any] {
        var dict: [String: Any] = [
            "codepage": codepage,
            "cpuBackend": cpuBackend,
            "compileStrategy": compileStrategy,
            "audioEnabled": audioEnabled,
            "timeSkipEnabled": timeSkipEnabled,
            "codecKernels": codecKernels,
            "gpuSoftware": gpuSoftware,
            "d3d9Sm3": d3d9Sm3,
            "upscaler": upscaler,
            "scaling": scaling
        ]
        if let windowWidth {
            dict["windowWidth"] = windowWidth
        }
        if let windowHeight {
            dict["windowHeight"] = windowHeight
        }
        if let dataDirectory, !dataDirectory.isEmpty {
            dict["dataDirectory"] = dataDirectory
        }
        if let cdromImage, !cdromImage.isEmpty {
            dict["cdromImage"] = cdromImage
        }
        return dict
    }

    public static func from(plist raw: [String: Any]) -> AdvRunSettings {
        var result = AdvRunSettings()
        if let value = raw["codepage"] as? String, validCodepages.contains(value) {
            result.codepage = value
        }
        if let value = raw["cpuBackend"] as? String, validCpuBackends.contains(value) {
            result.cpuBackend = value
        }
        if let value = raw["compileStrategy"] as? String, validCompileStrategies.contains(value) {
            result.compileStrategy = value
        }
        if let value = raw["audioEnabled"] as? Bool {
            result.audioEnabled = value
        }
        if let value = raw["timeSkipEnabled"] as? Bool {
            result.timeSkipEnabled = value
        }
        if let value = raw["codecKernels"] as? String, validCodecKernels.contains(value) {
            result.codecKernels = value
        }
        if let value = raw["gpuSoftware"] as? Bool {
            result.gpuSoftware = value
        }
        if let value = raw["d3d9Sm3"] as? Bool {
            result.d3d9Sm3 = value
        }
        if let value = raw["upscaler"] as? String, validUpscalers.contains(value) {
            result.upscaler = value
        }
        if let value = raw["scaling"] as? String, validScalings.contains(value) {
            result.scaling = value
        }
        if let value = raw["windowWidth"] as? Int, (200 ... Self.maxWindowSize).contains(value) {
            result.windowWidth = value
        } else if let value = raw["windowWidth"] as? NSNumber {
            let intValue = value.intValue
            if (200 ... Self.maxWindowSize).contains(intValue) {
                result.windowWidth = intValue
            }
        }
        if let value = raw["windowHeight"] as? Int, (200 ... Self.maxWindowSize).contains(value) {
            result.windowHeight = value
        } else if let value = raw["windowHeight"] as? NSNumber {
            let intValue = value.intValue
            if (200 ... Self.maxWindowSize).contains(intValue) {
                result.windowHeight = intValue
            }
        }
        if let value = raw["dataDirectory"] as? String {
            let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, !trimmed.contains("\0") {
                result.dataDirectory = trimmed
            }
        }
        if let value = raw["cdromImage"] as? String {
            let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, !trimmed.contains("\0") {
                result.cdromImage = trimmed
            }
        }
        return result
    }

    private static func parseAllowedString(
        _ object: [String: JSONValue],
        key: String,
        allowed: Set<String>,
        default fallback: String
    ) throws -> String {
        guard let value = object[key], value != .null else { return fallback }
        guard let text = value.string, allowed.contains(text) else {
            throw BridgeFailure("invalid_params", "Invalid advRunSettings.\(key)")
        }
        return text
    }

    private static func parseBool(
        _ object: [String: JSONValue],
        key: String,
        default fallback: Bool
    ) throws -> Bool {
        guard let value = object[key], value != .null else { return fallback }
        guard let flag = value.bool else {
            throw BridgeFailure("invalid_params", "Invalid advRunSettings.\(key)")
        }
        return flag
    }

    private static let maxWindowSize: Int = {
        #if os(Linux)
        return 8_192
        #else
        return 16_384
        #endif
    }()

    private static func parseWindowDimension(_ object: [String: JSONValue], key: String) throws -> Int? {
        guard let value = object[key], value != .null else { return nil }
        guard let dimension = value.integer, (200 ... Int64(Self.maxWindowSize)).contains(dimension) else {
            throw BridgeFailure("invalid_params", "Invalid advRunSettings.\(key)")
        }
        return Int(dimension)
    }

    private static func parsePath(_ object: [String: JSONValue], key: String) throws -> String? {
        guard let value = object[key], value != .null else { return nil }
        guard let text = value.string, !text.contains("\0"), text.utf8.count <= 4_096 else {
            throw BridgeFailure("invalid_params", "Invalid advRunSettings.\(key)")
        }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    public static func parse(json object: [String: JSONValue]) throws -> AdvRunSettings {
        let allowedKeys: Set = [
            "codepage",
            "cpuBackend",
            "compileStrategy",
            "audioEnabled",
            "timeSkipEnabled",
            "codecKernels",
            "gpuSoftware",
            "d3d9Sm3",
            "upscaler",
            "scaling",
            "windowWidth",
            "windowHeight",
            "dataDirectory",
            "cdromImage"
        ]
        guard object.keys.allSatisfy({ allowedKeys.contains($0) }) else {
            throw BridgeFailure("invalid_params", "Unknown advRunSettings field")
        }

        var result = AdvRunSettings()
        result.codepage = try parseAllowedString(
            object, key: "codepage", allowed: validCodepages, default: result.codepage
        )
        result.cpuBackend = try parseAllowedString(
            object, key: "cpuBackend", allowed: validCpuBackends, default: result.cpuBackend
        )
        result.compileStrategy = try parseAllowedString(
            object, key: "compileStrategy", allowed: validCompileStrategies, default: result.compileStrategy
        )
        result.audioEnabled = try parseBool(object, key: "audioEnabled", default: result.audioEnabled)
        result.timeSkipEnabled = try parseBool(object, key: "timeSkipEnabled", default: result.timeSkipEnabled)
        result.codecKernels = try parseAllowedString(
            object, key: "codecKernels", allowed: validCodecKernels, default: result.codecKernels
        )
        result.gpuSoftware = try parseBool(object, key: "gpuSoftware", default: result.gpuSoftware)
        result.d3d9Sm3 = try parseBool(object, key: "d3d9Sm3", default: result.d3d9Sm3)
        result.upscaler = try parseAllowedString(
            object, key: "upscaler", allowed: validUpscalers, default: result.upscaler
        )
        result.scaling = try parseAllowedString(
            object, key: "scaling", allowed: validScalings, default: result.scaling
        )
        result.windowWidth = try parseWindowDimension(object, key: "windowWidth")
        result.windowHeight = try parseWindowDimension(object, key: "windowHeight")
        result.dataDirectory = try parsePath(object, key: "dataDirectory")
        result.cdromImage = try parsePath(object, key: "cdromImage")
        return result
    }
}

/// Resolved local installation of the `adv-run` CLI binary and optional stripped Wine 11 dist.
public struct AdvRunInstallation: Equatable, Sendable {
    public let executableURL: URL
    public let wineDistURL: URL?
    public let wine64DistURL: URL?
    /// Keep single-architecture paths for old runners and disabled Win64.
    public var sharedWineRoot: URL? {
        guard let wineDistURL, let wine64DistURL else { return nil }
        let root = wineDistURL.deletingLastPathComponent()
        guard root.path == wine64DistURL.deletingLastPathComponent().path,
              ["win32", "i386", "wine11-sse-strip"].contains(wineDistURL.lastPathComponent),
              ["win64", "amd64", "x86_64", "wine64-dist"].contains(wine64DistURL.lastPathComponent)
        else { return nil }
        return root
    }

    public let source: String

    public init(executableURL: URL, wineDistURL: URL?, wine64DistURL: URL? = nil, source: String) {
        self.executableURL = executableURL
        self.wineDistURL = wineDistURL
        self.wine64DistURL = wine64DistURL
        self.source = source
    }
}

/// Locates an installed `adv-run` binary and optional stripped Wine 11 runtime dist
/// on Apple Silicon macOS.
public enum AdvRunRuntimeLocator {
    public static func defaultInstallRoot() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(
                "Library/Application Support",
                isDirectory: true
            )
        return base
            .appendingPathComponent("com.daydalek.Maltoria", isDirectory: true)
            .appendingPathComponent("Runtimes", isDirectory: true)
            .appendingPathComponent("adv-run", isDirectory: true)
    }

    public static func locate(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        managedRoot: URL = defaultInstallRoot()
    ) -> AdvRunInstallation? {
        guard AdvRunPlatform.isSupported else { return nil }
        let fileManager = FileManager.default

        let envWineDist = environment["MALTORIA_ADV_RUN_WINE_DIST"]
            .map { URL(fileURLWithPath: $0).standardizedFileURL }
            .flatMap { isDirectory($0, fileManager: fileManager) ? $0 : nil }

        // 1. Explicit environment override (useful for local Hitode dev builds).
        if let explicitBin = environment["MALTORIA_ADV_RUN_BIN"], !explicitBin.isEmpty {
            let url = URL(fileURLWithPath: explicitBin).standardizedFileURL
            if fileManager.isExecutableFile(atPath: url.path) {
                let siblingWine = envWineDist ?? discoverWineDist(near: url, fileManager: fileManager)
                return AdvRunInstallation(executableURL: url, wineDistURL: siblingWine, source: "env")
            }
        }

        // 2. App bundle embedded runtime (`Contents/Resources/adv-run/bin/adv-run`).
        if let resourceURL = Bundle.main.resourceURL {
            let bundleRoot = resourceURL.appendingPathComponent("adv-run", isDirectory: true)
            if let found = locate(
                inRoot: bundleRoot,
                envWineDist: envWineDist,
                source: "bundle",
                fileManager: fileManager
            ) {
                return found
            }
        }

        // 3. Managed Application Support runtime directory (populated by future GitHub downloader).
        if let found = locate(
            inRoot: managedRoot,
            envWineDist: envWineDist,
            source: "application-support",
            fileManager: fileManager
        ) {
            return found
        }

        // 4. Fallback to PATH lookup.
        if let pathValue = environment["PATH"] {
            for dir in pathValue.split(separator: ":") where !dir.isEmpty {
                let candidate = URL(fileURLWithPath: String(dir), isDirectory: true)
                    .appendingPathComponent("adv-run")
                if fileManager.isExecutableFile(atPath: candidate.path) {
                    let wineDist = envWineDist ?? discoverWineDist(near: candidate, fileManager: fileManager)
                    return AdvRunInstallation(executableURL: candidate, wineDistURL: wineDist, source: "path")
                }
            }
        }

        return nil
    }

    private static func locate(
        inRoot root: URL,
        envWineDist: URL?,
        source: String,
        fileManager: FileManager
    ) -> AdvRunInstallation? {
        let candidates = [
            root.appendingPathComponent("bin/adv-run"),
            root.appendingPathComponent("adv-run")
        ]
        for bin in candidates where fileManager.isExecutableFile(atPath: bin.path) {
            let wineDist = envWineDist ?? discoverWineDist(near: bin, fileManager: fileManager) ?? discoverWineDist(
                inRoot: root,
                fileManager: fileManager
            )
            let wine64 = envWineDist == nil && source == "application-support"
                ? AdvRunInstaller.managedWine64(in: root) : nil
            return AdvRunInstallation(executableURL: bin, wineDistURL: wineDist, wine64DistURL: wine64, source: source)
        }
        return nil
    }

    private static func discoverWineDist(near binaryURL: URL, fileManager: FileManager) -> URL? {
        let binDir = binaryURL.deletingLastPathComponent()
        let parentDir = binDir.deletingLastPathComponent()
        return discoverWineDist(inRoot: binDir, fileManager: fileManager) ?? discoverWineDist(
            inRoot: parentDir,
            fileManager: fileManager
        )
    }

    private static func discoverWineDist(inRoot root: URL, fileManager: FileManager) -> URL? {
        let candidates = [
            root.appendingPathComponent("wine11-sse-strip", isDirectory: true),
            root.appendingPathComponent("wine", isDirectory: true),
            root.appendingPathComponent("share/adv-run/wine", isDirectory: true)
        ]
        for dir in candidates where isDirectory(dir, fileManager: fileManager) {
            return dir
        }
        return nil
    }

    private static func isDirectory(_ url: URL, fileManager: FileManager) -> Bool {
        var isDir: ObjCBool = false
        return fileManager.fileExists(atPath: url.path, isDirectory: &isDir) && isDir.boolValue
    }
}

/// Local metadata written alongside a managed Hitode `adv-run` installation
/// so updates can verify whether the `adv-run` binary or companion Wine 11
/// runtime changed without re-downloading unchanged archives.
public struct AdvRunInstalledManifest: Codable, Equatable, Sendable {
    public let version: String
    public let tag: String?
    public let cliSHA256: String
    public let wineRuntimeSHA256: String?
    public let wine64RuntimeSHA256: String?

    public init(
        version: String,
        tag: String? = nil,
        cliSHA256: String,
        wineRuntimeSHA256: String? = nil,
        wine64RuntimeSHA256: String? = nil
    ) {
        self.version = version
        self.tag = tag
        self.cliSHA256 = cliSHA256
        self.wineRuntimeSHA256 = wineRuntimeSHA256
        self.wine64RuntimeSHA256 = wine64RuntimeSHA256
    }
}

/// Manages local staging, atomic activation, version inspection, and cleanup for
/// the managed Hitode `adv-run` runtime under Application Support.
public enum AdvRunInstaller {
    public enum InstallError: LocalizedError, Equatable {
        case unsupportedPlatform
        case downloadPlaceholderNotConfigured(repository: String)
        case missingBinaryAfterExtraction
        case incompleteWineRuntime(missing: String)
        case activationFailed(String)

        public var errorDescription: String? {
            switch self {
            case .unsupportedPlatform:
                "Hitode (adv-run) is only supported on Apple Silicon macOS."
            case let .downloadPlaceholderNotConfigured(repository):
                "Automatic download for adv-run from \(repository) is unavailable until GitHub Releases publishes the CLI artifact."
            case .missingBinaryAfterExtraction:
                "Extracted Hitode archive did not contain an executable adv-run binary."
            case let .incompleteWineRuntime(missing):
                "Extracted Hitode Wine 11 runtime is incomplete (missing \(missing))."
            case let .activationFailed(detail):
                "Failed to activate staged Hitode runtime: \(detail)"
            }
        }
    }

    /// Files required inside `wine11-sse-strip/` for `adv-run --wine` to launch games.
    public static let requiredWineFiles = [
        "lib/wine/i386-windows/ntdll.dll",
        "lib/wine/i386-unix/win32u.so",
        "share/hitode/prefix/system.reg"
    ]

    public static let wineDistDirectoryName = "wine11-sse-strip"
    public static let wine64DirectoryName = "wine64-dist"

    private static func missingWine64(in dir: URL) -> String? {
        let files = HitodeDirectory.requiredWine64Files + [
            "lib/wine/x86_64-windows/kernel32.dll", "lib/wine/x86_64-windows/kernelbase.dll",
            "lib/wine/x86_64-windows/win32u.dll", "share/hitode/win64-dist.json"
        ]
        return files.first { path in
            let file = dir.appendingPathComponent(path)
            return (try? file.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) != true
                || !FileManager.default.isReadableFile(atPath: file.path)
        }
    }

    public static func managedWine64(in root: URL, matching digest: String? = nil) -> URL? {
        guard let hash = installedManifest(in: root)?.wine64RuntimeSHA256,
              digest == nil || hash == digest
        else { return nil }
        let dir = root.appendingPathComponent(wine64DirectoryName, isDirectory: true)
        return missingWine64(in: dir) == nil ? dir : nil
    }

    public static let manifestFileName = "manifest.json"

    /// Verifies that a `wine11-sse-strip` directory contains all essential userland files.
    public static func firstMissingWineFile(in wineDistRoot: URL) -> String? {
        let fileManager = FileManager.default
        for rel in requiredWineFiles {
            let file = wineDistRoot.appendingPathComponent(rel)
            if !fileManager.fileExists(atPath: file.path) {
                return rel
            }
        }
        return nil
    }

    public static func isWineDistComplete(at wineDistRoot: URL) -> Bool {
        firstMissingWineFile(in: wineDistRoot) == nil
    }

    /// Reads the stored managed manifest from `<managedRoot>/manifest.json`, if present and valid.
    public static func installedManifest(
        in managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot()
    ) -> AdvRunInstalledManifest? {
        let file = managedRoot.appendingPathComponent(manifestFileName)
        guard let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(AdvRunInstalledManifest.self, from: data)
    }

    /// Returns `true` when the managed installation already has a complete `wine11-sse-strip`
    /// directory matching `expectedSHA256`, allowing CLI-only updates to skip re-downloading Wine.
    public static func canReuseWineDist(
        in managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        expectedSHA256: String
    ) -> Bool {
        guard let existing = installedManifest(in: managedRoot),
              existing.wineRuntimeSHA256 == expectedSHA256
        else {
            return false
        }
        let wineDir = managedRoot.appendingPathComponent(wineDistDirectoryName, isDirectory: true)
        return isWineDistComplete(at: wineDir)
    }

    /// Compares two Hitode version strings (`X.Y.Z` or `X.Y.Z-prerelease`),
    /// ordering stable releases above prereleases with the same base version.
    public static func compareVersions(_ lhs: String, _ rhs: String) -> ComparisonResult {
        guard let left = parseVersion(lhs), let right = parseVersion(rhs) else {
            return lhs.compare(rhs, options: .numeric)
        }
        if left.major != right.major {
            return left.major < right.major ? .orderedAscending : .orderedDescending
        }
        if left.minor != right.minor {
            return left.minor < right.minor ? .orderedAscending : .orderedDescending
        }
        if left.patch != right.patch {
            return left.patch < right.patch ? .orderedAscending : .orderedDescending
        }
        if left.prerelease.isEmpty, right.prerelease.isEmpty {
            return .orderedSame
        }
        if left.prerelease.isEmpty {
            return .orderedDescending
        }
        if right.prerelease.isEmpty {
            return .orderedAscending
        }
        for (lPart, rPart) in zip(left.prerelease, right.prerelease) {
            if lPart == rPart {
                continue
            }
            if let lNum = UInt64(lPart), let rNum = UInt64(rPart) {
                return lNum < rNum ? .orderedAscending : .orderedDescending
            }
            if UInt64(lPart) != nil {
                return .orderedAscending
            }
            if UInt64(rPart) != nil {
                return .orderedDescending
            }
            return lPart < rPart ? .orderedAscending : .orderedDescending
        }
        if left.prerelease.count == right.prerelease.count {
            return .orderedSame
        }
        return left.prerelease.count < right.prerelease.count ? .orderedAscending : .orderedDescending
    }

    /// Determines whether a managed installation at `managedRoot` should be updated
    /// to match the remote release manifest.
    public static func isUpdateAvailable(
        managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        remoteVersion: String,
        remoteCLISHA256: String,
        remoteWineSHA256: String?,
        remoteWine64SHA256: String? = nil
    ) -> Bool {
        let managed = AdvRunRuntimeLocator.locate(environment: ["PATH": ""], managedRoot: managedRoot)
        guard let managed else { return false }
        let localManifest = installedManifest(in: managedRoot)
        if let localVersion = localManifest?.version ?? readVersionFile(in: managedRoot) {
            let order = compareVersions(localVersion, remoteVersion)
            if order == .orderedAscending {
                return true
            }
            if order == .orderedDescending {
                return false
            }
        }
        if let localManifest {
            if localManifest.cliSHA256 != remoteCLISHA256 {
                return true
            }
            if let remoteWineSHA256, localManifest.wineRuntimeSHA256 != remoteWineSHA256 {
                return true
            }
        }
        if let remoteWine64SHA256, managedWine64(in: managedRoot, matching: remoteWine64SHA256) == nil {
            return true
        }
        if let wineDir = managed.wineDistURL {
            return !isWineDistComplete(at: wineDir)
        }
        return remoteWineSHA256 != nil
    }

    /// Returns `true` when the managed installation already matches the remote
    /// manifest's version, CLI digest, and complete Wine 11 runtime digest.
    public static func isManagedCurrent(
        managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        remoteVersion: String,
        remoteCLISHA256: String,
        remoteWineSHA256: String,
        remoteWine64SHA256: String? = nil
    ) -> Bool {
        guard let managed = AdvRunRuntimeLocator.locate(environment: ["PATH": ""], managedRoot: managedRoot),
              managed.wineDistURL != nil,
              let localManifest = installedManifest(in: managedRoot)
        else {
            return false
        }
        return compareVersions(localManifest.version, remoteVersion) != .orderedAscending
            && localManifest.cliSHA256 == remoteCLISHA256
            && canReuseWineDist(in: managedRoot, expectedSHA256: remoteWineSHA256)
            && (remoteWine64SHA256 == nil || managedWine64(in: managedRoot, matching: remoteWine64SHA256) != nil)
    }

    /// Stages a new managed runtime next to `managedRoot`, validates both the `adv-run`
    /// binary and `wine11-sse-strip` userland, writes `version` and `manifest.json`, and
    /// atomically swaps the staged tree into place. Any failure leaves an existing
    /// managed installation untouched.
    ///
    /// - Parameters:
    ///   - managedRoot: Destination directory (typically `AdvRunRuntimeLocator.defaultInstallRoot()`).
    ///   - manifest: Metadata describing the staged runtime.
    ///   - populateCLI: Closure that extracts/places `adv-run` inside the provided `bin/` URL.
    ///   - populateWine: Closure that extracts `wine11-sse-strip/` into the provided staging root URL,
    ///     or `nil` to copy/clone the already-verified `wine11-sse-strip/` from `managedRoot`.
    @discardableResult
    public static func stageAndActivate(
        managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        manifest: AdvRunInstalledManifest,
        populateCLI: (URL) throws -> Void,
        populateWine: ((URL) throws -> Void)?,
        populateWine64: ((URL) throws -> Void)? = nil
    ) throws -> AdvRunInstallation {
        guard AdvRunPlatform.isSupported else {
            throw InstallError.unsupportedPlatform
        }
        let fileManager = FileManager.default
        let parent = managedRoot.deletingLastPathComponent()
        try fileManager.createDirectory(at: parent, withIntermediateDirectories: true)

        let stagingRoot = parent.appendingPathComponent(".adv-run-staging-\(UUID().uuidString)", isDirectory: true)
        try fileManager.createDirectory(at: stagingRoot, withIntermediateDirectories: true)
        defer { try? fileManager.removeItem(at: stagingRoot) }

        let binDir = stagingRoot.appendingPathComponent("bin", isDirectory: true)
        try fileManager.createDirectory(at: binDir, withIntermediateDirectories: true)
        try populateCLI(binDir)

        let stagedBinary = binDir.appendingPathComponent("adv-run")
        guard fileManager.fileExists(atPath: stagedBinary.path) else {
            throw InstallError.missingBinaryAfterExtraction
        }
        try fileManager.setAttributes([.posixPermissions: 0o755], ofItemAtPath: stagedBinary.path)
        guard fileManager.isExecutableFile(atPath: stagedBinary.path) else {
            throw InstallError.missingBinaryAfterExtraction
        }

        let stagedWine = stagingRoot.appendingPathComponent(wineDistDirectoryName, isDirectory: true)
        if let populateWine {
            try populateWine(stagingRoot)
        } else {
            let existingWine = managedRoot.appendingPathComponent(wineDistDirectoryName, isDirectory: true)
            if let missing = firstMissingWineFile(in: existingWine) {
                throw InstallError.incompleteWineRuntime(missing: missing)
            }
            // On APFS, copyItem clones files copy-on-write without disturbing
            // the live managed directory if a later step fails.
            try fileManager.copyItem(at: existingWine, to: stagedWine)
        }

        if let missing = firstMissingWineFile(in: stagedWine) {
            throw InstallError.incompleteWineRuntime(missing: missing)
        }

        if let digest = manifest.wine64RuntimeSHA256 {
            let dir = stagingRoot.appendingPathComponent(wine64DirectoryName, isDirectory: true)
            if let populateWine64 {
                try populateWine64(stagingRoot)
            } else if let existing = managedWine64(in: managedRoot, matching: digest) {
                try fileManager.copyItem(at: existing, to: dir)
            } else {
                throw InstallError.incompleteWineRuntime(missing: wine64DirectoryName)
            }
            if let missing = missingWine64(in: dir) {
                throw InstallError.incompleteWineRuntime(missing: "\(wine64DirectoryName)/\(missing)")
            }
        }

        let versionURL = stagingRoot.appendingPathComponent("version")
        try Data("\(manifest.version)\n".utf8).write(to: versionURL, options: .atomic)

        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let manifestData = try encoder.encode(manifest)
        try manifestData.write(to: stagingRoot.appendingPathComponent(manifestFileName), options: .atomic)

        if pathExistsOrSymlink(managedRoot) {
            _ = try fileManager.replaceItemAt(
                managedRoot,
                withItemAt: stagingRoot,
                backupItemName: nil,
                options: [.usingNewMetadataOnly]
            )
        } else {
            try fileManager.moveItem(at: stagingRoot, to: managedRoot)
        }

        guard let installed = AdvRunRuntimeLocator.locate(
            environment: ["PATH": ""],
            managedRoot: managedRoot
        ), installed.wineDistURL != nil
        else {
            throw InstallError.activationFailed("Staged runtime could not be located after activation.")
        }
        return installed
    }

    /// Compatibility entrypoint for callers that do not pass concrete downloaders.
    /// Production macOS installs run through `MacOSApplicationServices` (`setup.advrun.install`).
    public static func downloadAndInstall(
        targetDirectory: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        downloadConfigured: Bool = AdvRunDownloadPlaceholder.isConfigured,
        repository: String = AdvRunDownloadPlaceholder.repository
    ) async throws -> AdvRunInstallation {
        _ = targetDirectory
        guard AdvRunPlatform.isSupported else {
            throw InstallError.unsupportedPlatform
        }
        throw InstallError.downloadPlaceholderNotConfigured(
            repository: repository
        )
    }

    private static func readVersionFile(in managedRoot: URL) -> String? {
        let url = managedRoot.appendingPathComponent("version")
        guard let raw = try? String(contentsOf: url, encoding: .utf8) else { return nil }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty || trimmed.count > 64 ? nil : trimmed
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
                guard !part.isEmpty else { return nil }
            }
            pre = parts
        }
        return ParsedVersion(major: major, minor: minor, patch: patch, prerelease: pre)
    }
}

/// Status snapshot for the Settings Hitode runtime entry.
public struct AdvRunRuntimeStatus: Sendable, Equatable {
    public var supported: Bool
    public var installed: Bool
    public var version: String?
    public var path: String?
    public var source: String?
    public var managed: Bool
    public var managedInstalled: Bool
    public var downloadConfigured: Bool
    public var repository: String

    public init(
        supported: Bool,
        installed: Bool,
        version: String?,
        path: String?,
        source: String?,
        managed: Bool,
        managedInstalled: Bool = false,
        downloadConfigured: Bool,
        repository: String
    ) {
        self.supported = supported
        self.installed = installed
        self.version = version
        self.path = path
        self.source = source
        self.managed = managed
        self.managedInstalled = managedInstalled
        self.downloadConfigured = downloadConfigured
        self.repository = repository
    }
}

extension AdvRunInstaller {
    public static func status(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        downloadConfigured: Bool = AdvRunDownloadPlaceholder.isConfigured,
        repository: String = AdvRunDownloadPlaceholder.repository
    ) -> AdvRunRuntimeStatus {
        let supported = AdvRunPlatform.isSupported
        let installation = supported
            ? AdvRunRuntimeLocator.locate(environment: environment, managedRoot: managedRoot)
            : nil
        let source = installation?.source
        let managedExists = supported && pathExistsOrSymlink(managedRoot)
        return AdvRunRuntimeStatus(
            supported: supported,
            installed: installation != nil,
            version: installedVersion(for: installation, managedRoot: managedRoot),
            path: installation?.executableURL.path,
            source: source,
            managed: source == "application-support",
            managedInstalled: managedExists,
            downloadConfigured: downloadConfigured,
            repository: repository
        )
    }

    /// Removes only the managed Application Support copy (even when shadowed by
    /// an environment override or bundle, or left incomplete on disk).
    /// Environment, bundle, and PATH installs are left untouched.
    @discardableResult
    public static func removeManagedInstallation(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        managedRoot: URL = AdvRunRuntimeLocator.defaultInstallRoot(),
        downloadConfigured: Bool = AdvRunDownloadPlaceholder.isConfigured,
        repository: String = AdvRunDownloadPlaceholder.repository
    ) throws -> AdvRunRuntimeStatus {
        guard AdvRunPlatform.isSupported else {
            throw InstallError.unsupportedPlatform
        }
        if pathExistsOrSymlink(managedRoot) {
            try FileManager.default.removeItem(at: managedRoot)
        }
        return status(
            environment: environment,
            managedRoot: managedRoot,
            downloadConfigured: downloadConfigured,
            repository: repository
        )
    }

    private static func pathExistsOrSymlink(_ url: URL) -> Bool {
        let fileManager = FileManager.default
        if fileManager.fileExists(atPath: url.path) {
            return true
        }
        return (try? fileManager.attributesOfItem(atPath: url.path)) != nil
    }

    private static func installedVersion(
        for installation: AdvRunInstallation?,
        managedRoot: URL
    ) -> String? {
        guard let installation else { return nil }
        // Only read companion `version` files inside controlled runtime trees
        // (`application-support` or `bundle`). Never fall back to the managed
        // directory for `env`/`path` installs, and never scan parent system
        // directories such as `/usr/local/version`.
        let fileManager = FileManager.default
        let binaryDir = installation.executableURL.deletingLastPathComponent()
        let candidates: [URL]
        switch installation.source {
        case "application-support":
            candidates = [
                binaryDir.appendingPathComponent("version"),
                binaryDir.deletingLastPathComponent().appendingPathComponent("version"),
                managedRoot.appendingPathComponent("version")
            ]
        case "bundle":
            candidates = [
                binaryDir.appendingPathComponent("version"),
                binaryDir.deletingLastPathComponent().appendingPathComponent("version")
            ]
        default:
            return nil
        }
        for url in candidates where fileManager.isReadableFile(atPath: url.path) {
            guard let raw = try? String(contentsOf: url, encoding: .utf8) else { continue }
            let version = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if !version.isEmpty, version.count <= 64 {
                return version
            }
        }
        return nil
    }
}

/// Builds a concrete `NativeEngineLaunchPlan` for launching a Windows game through `adv-run`.
public enum AdvRunCommandBuilder {
    private static let maxSafeDataDirComponentBytes = 96
    private static let maxLegacyDataDirComponentBytes = 240

    public static func defaultDataDirectory(containerURL: URL, entryID: String) -> URL {
        let base = containerURL.appendingPathComponent("AdvRun Data", isDirectory: true)
        let legacyName = sanitizeComponent(entryID)
        if legacyName.utf8.count <= maxSafeDataDirComponentBytes {
            return base.appendingPathComponent(legacyName, isDirectory: true)
        }
        if legacyName.utf8.count <= maxLegacyDataDirComponentBytes {
            let legacyURL = base.appendingPathComponent(legacyName, isDirectory: true)
            if FileManager.default.fileExists(atPath: legacyURL.path) {
                return legacyURL
            }
        }
        let boundedName = boundedHashedComponent(for: entryID, sanitized: legacyName)
        return base.appendingPathComponent(boundedName, isDirectory: true)
    }

    public static func buildLaunchPlan(
        installation: AdvRunInstallation,
        settings: AdvRunSettings,
        programLocale: String,
        gameDirectory: URL,
        executableURL: URL,
        defaultDataDirectory: URL,
        extraArguments: String,
        extraEnvironment: [String: String],
        textLogURL: URL? = nil,
        baseEnvironment: [String: String] = ProcessInfo.processInfo.environment
    ) throws -> NativeEngineLaunchPlan {
        guard AdvRunPlatform.canLaunch else {
            throw BridgeFailure(
                "capability_unavailable",
                "Hitode (adv-run) requires an ARM64 Linux or macOS host."
            )
        }

        let resolvedDataDir: URL = if let custom = settings.dataDirectory, !custom.isEmpty {
            URL(fileURLWithPath: expandTilde(custom)).standardizedFileURL
        } else {
            defaultDataDirectory.standardizedFileURL
        }
        try FileManager.default.createDirectory(at: resolvedDataDir, withIntermediateDirectories: true)

        #if !os(Linux)
        let shaderCacheDir = resolvedDataDir.appendingPathComponent("shader-cache", isDirectory: true)
        try FileManager.default.createDirectory(at: shaderCacheDir, withIntermediateDirectories: true)
        #endif
        let args = arguments(
            installation: installation, settings: settings, programLocale: programLocale, dataDir: resolvedDataDir,
            executableURL: executableURL, extraArguments: extraArguments, textLogURL: textLogURL
        )

        var mergedEnv = baseEnvironment
        for (key, value) in extraEnvironment {
            mergedEnv[key] = value
        }

        return NativeEngineLaunchPlan(
            executableURL: installation.executableURL.standardizedFileURL,
            arguments: args,
            workingDirectoryURL: gameDirectory.standardizedFileURL,
            environment: mergedEnv
        )
    }

    static func arguments(
        installation: AdvRunInstallation, settings: AdvRunSettings, programLocale: String, dataDir: URL,
        executableURL: URL, extraArguments: String, textLogURL: URL? = nil
    ) -> [String] {
        var args: [String] = []
        let amd64 = installation.wine64DistURL != nil && ExecutionBackendPolicy.pe64Machine(at: executableURL) == 0x8664
        if let wineDistURL = installation
            .sharedWineRoot ?? (amd64 ? installation.wine64DistURL : installation.wineDistURL) {
            args.append(contentsOf: ["--wine", wineDistURL.standardizedFileURL.path])
        }
        args.append(contentsOf: ["--data-dir", dataDir.path])
        #if !os(Linux)
        args.append(contentsOf: ["--d3d9-shader-cache", dataDir.appendingPathComponent("shader-cache").path])
        #endif

        if settings.cpuBackend != "jit" {
            args.append(contentsOf: ["--backend", settings.cpuBackend])
        }
        #if os(Linux)
        // The Linux CLI's default is fast, while Maltoria's stored default is speed.
        args.append(contentsOf: ["--compile", settings.compileStrategy])
        #else
        if settings.compileStrategy != "speed" {
            args.append(contentsOf: ["--compile", settings.compileStrategy])
        }
        #endif

        let effectiveCodepage = settings.resolvedCodepage(programLocale: programLocale)
        if effectiveCodepage != "auto" {
            args.append(contentsOf: ["--codepage", effectiveCodepage])
        }

        if settings.audioEnabled {
            args.append("--audio")
        }
        if !settings.timeSkipEnabled {
            args.append("--no-time-skip")
        }
        if settings.codecKernels != "native" {
            args.append(contentsOf: ["--codec-kernels", settings.codecKernels])
        }
        if settings.gpuSoftware {
            args.append("--gpu-software")
        }
        if settings.d3d9Sm3 {
            args.append("--d3d9-sm3")
        }
        // Note: `adv-run` v0.3.x CLI does not accept `--upscaler` or `--scaling` flags;
        // keep them persisted on `AdvRunSettings` without emitting unsupported CLI options.
        if let width = settings.windowWidth {
            args.append(contentsOf: ["--width", String(width)])
        }
        if let height = settings.windowHeight {
            args.append(contentsOf: ["--height", String(height)])
        }
        if let cdrom = settings.cdromImage, !cdrom.isEmpty {
            let expanded = expandTilde(cdrom)
            args.append(contentsOf: ["--cdrom", "D=\(expanded)"])
        }
        if let textLogURL {
            args.append(contentsOf: ["--text-log", textLogURL.standardizedFileURL.path])
        }

        args.append(contentsOf: ["--exe", executableURL.standardizedFileURL.path])
        #if os(Linux)
        // adv-shell requires --program when --arguments is supplied. The guest
        // command line is one opaque Windows string, never runner switches.
        if !extraArguments.isEmpty {
            args.append(contentsOf: [
                "--program",
                executableURL.standardizedFileURL.path,
                "--arguments",
                extraArguments
            ])
        }
        #else
        if amd64 || installation.sharedWineRoot != nil {
            if !extraArguments.isEmpty {
                args.append(contentsOf: [
                    "--program",
                    executableURL.standardizedFileURL.path,
                    "--arguments",
                    extraArguments
                ])
            }
        } else {
            args.append(contentsOf: NativeEngineCommandBuilder.tokenize(extraArguments))
        }
        #endif
        return args
    }

    private static func expandTilde(_ raw: String) -> String {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if raw == "~" {
            return home
        }
        if raw.hasPrefix("~/") {
            return home + String(raw.dropFirst())
        }
        return raw
    }

    private static func sanitizeComponent(_ raw: String) -> String {
        let cleaned = raw.map { char -> Character in
            if char.isASCII, char.isLetter || char.isNumber || char == "-" || char == "_" || char == "." {
                return char
            }
            return "_"
        }
        let result = String(cleaned).trimmingCharacters(in: CharacterSet(charactersIn: "."))
        return result.isEmpty ? "default" : result
    }

    private static func boundedHashedComponent(for rawEntryID: String, sanitized: String) -> String {
        let prefix = String(sanitized.prefix(48)).trimmingCharacters(in: CharacterSet(charactersIn: "_."))
        let safePrefix = prefix.isEmpty ? "entry" : prefix
        let digestHex = shortStableHashHex(rawEntryID)
        return "\(safePrefix)_\(digestHex)"
    }

    private static func shortStableHashHex(_ input: String) -> String {
        #if canImport(CryptoKit)
        let digest = SHA256.hash(data: Data(input.utf8))
        return digest.prefix(8).map { String(format: "%02x", $0) }.joined()
        #else
        // 64-bit FNV-1a fallback on platforms without CryptoKit.
        var hash: UInt64 = 0xcbf29ce484222325
        for byte in input.utf8 {
            hash ^= UInt64(byte)
            hash &*= 0x100000001b3
        }
        return String(format: "%016llx", hash)
        #endif
    }
}
