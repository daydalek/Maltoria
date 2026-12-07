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

import Foundation
import WhiskyBridgeProtocol
import WhiskyCore

/// First-class execution backend selector persisted per program.
public enum ExecutionBackend: String, Codable, Equatable, Sendable {
    case wine = "wine"
    case advRun = "adv-run"
    case native = "native"
}

/// Platform capability gate and constants for the Hitode `adv-run` backend.
public enum AdvRunPlatform {
    public static let backendID = ExecutionBackend.advRun.rawValue
    public static let displayName = "Hitode (adv-run)"
    public static let capability = "adv_run.backend"

    /// `adv-run` is strictly enabled on Apple Silicon macOS.
    public static var isSupported: Bool {
        #if os(macOS) && arch(arm64)
        return true
        #else
        return false
        #endif
    }
}

/// Code-only download/install endpoint placeholder for the GitHub-built `adv-run`
/// CLI artifact (`Hitode-<version>-adv-run-macos-arm64.tar.gz`) and stripped Wine 11
/// companion runtime. Kept strictly in code (never surfaced in UI).
public enum AdvRunDownloadPlaceholder {
    public static let repository = "daydalek/hitode"
    public static let releasesBaseURL = "https://github.com/\(repository)/releases/download"
    /// Populate with the published manifest URL once GitHub Releases publishes `adv-run`.
    public static let manifestURL: URL? = nil
    /// Populate with a pinned tag (e.g. `"v0.1.0"`) for direct release downloads.
    public static let pinnedTag: String? = nil
    public static let wineRuntimeAssetName = "wine11-sse-strip.tar.xz"

    public static var isConfigured: Bool {
        manifestURL != nil || pinnedTag != nil
    }

    public static func cliArchiveName(version: String) -> String {
        let clean = version.hasPrefix("v") ? String(version.dropFirst()) : version
        return "Hitode-\(clean)-adv-run-macos-arm64.tar.gz"
    }

    public static func cliDownloadURL(version: String) -> URL? {
        let clean = version.hasPrefix("v") ? String(version.dropFirst()) : version
        guard !clean.isEmpty else { return nil }
        return URL(string: "\(releasesBaseURL)/v\(clean)/\(cliArchiveName(version: clean))")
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

    public var codepage: String
    public var cpuBackend: String
    public var compileStrategy: String
    public var audioEnabled: Bool
    public var timeSkipEnabled: Bool
    public var codecKernels: String
    public var gpuSoftware: Bool
    public var d3d9Sm3: Bool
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
        self.windowWidth = windowWidth
        self.windowHeight = windowHeight
        self.dataDirectory = dataDirectory
        self.cdromImage = cdromImage
    }

    /// Maps `"auto"` codepage from Maltoria's shared program `locale` setting.
    public func resolvedCodepage(programLocale: String) -> String {
        if codepage != "auto", Self.validCodepages.contains(codepage) {
            return codepage
        }
        let lowered = programLocale.lowercased()
        if lowered.hasPrefix("ja") {
            return "932"
        }
        if lowered.hasPrefix("zh_cn") || lowered.hasPrefix("zh-cn") || lowered.hasPrefix("zh_hans") {
            return "936"
        }
        if lowered.hasPrefix("zh_tw") || lowered.hasPrefix("zh-tw")
            || lowered.hasPrefix("zh_hk") || lowered.hasPrefix("zh_hant") {
            return "950"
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
            "d3d9Sm3": d3d9Sm3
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
        if let value = raw["windowWidth"] as? Int, (200 ... 16_384).contains(value) {
            result.windowWidth = value
        } else if let value = raw["windowWidth"] as? NSNumber {
            let intValue = value.intValue
            if (200 ... 16_384).contains(intValue) {
                result.windowWidth = intValue
            }
        }
        if let value = raw["windowHeight"] as? Int, (200 ... 16_384).contains(value) {
            result.windowHeight = value
        } else if let value = raw["windowHeight"] as? NSNumber {
            let intValue = value.intValue
            if (200 ... 16_384).contains(intValue) {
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

    public static func parse(json object: [String: JSONValue]) throws -> AdvRunSettings {
        let allowedKeys: Set<String> = [
            "codepage",
            "cpuBackend",
            "compileStrategy",
            "audioEnabled",
            "timeSkipEnabled",
            "codecKernels",
            "gpuSoftware",
            "d3d9Sm3",
            "windowWidth",
            "windowHeight",
            "dataDirectory",
            "cdromImage"
        ]
        guard object.keys.allSatisfy({ allowedKeys.contains($0) }) else {
            throw BridgeFailure("invalid_params", "Unknown advRunSettings field")
        }

        var result = AdvRunSettings()
        if let value = object["codepage"], value != .null {
            guard let text = value.string, validCodepages.contains(text) else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.codepage")
            }
            result.codepage = text
        }
        if let value = object["cpuBackend"], value != .null {
            guard let text = value.string, validCpuBackends.contains(text) else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.cpuBackend")
            }
            result.cpuBackend = text
        }
        if let value = object["compileStrategy"], value != .null {
            guard let text = value.string, validCompileStrategies.contains(text) else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.compileStrategy")
            }
            result.compileStrategy = text
        }
        if let value = object["audioEnabled"], value != .null {
            guard let flag = value.bool else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.audioEnabled")
            }
            result.audioEnabled = flag
        }
        if let value = object["timeSkipEnabled"], value != .null {
            guard let flag = value.bool else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.timeSkipEnabled")
            }
            result.timeSkipEnabled = flag
        }
        if let value = object["codecKernels"], value != .null {
            guard let text = value.string, validCodecKernels.contains(text) else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.codecKernels")
            }
            result.codecKernels = text
        }
        if let value = object["gpuSoftware"], value != .null {
            guard let flag = value.bool else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.gpuSoftware")
            }
            result.gpuSoftware = flag
        }
        if let value = object["d3d9Sm3"], value != .null {
            guard let flag = value.bool else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.d3d9Sm3")
            }
            result.d3d9Sm3 = flag
        }
        if let value = object["windowWidth"], value != .null {
            guard let width = value.integer, (200 ... 16_384).contains(width) else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.windowWidth")
            }
            result.windowWidth = Int(width)
        }
        if let value = object["windowHeight"], value != .null {
            guard let height = value.integer, (200 ... 16_384).contains(height) else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.windowHeight")
            }
            result.windowHeight = Int(height)
        }
        if let value = object["dataDirectory"], value != .null {
            guard let text = value.string, !text.contains("\0"), text.utf8.count <= 4_096 else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.dataDirectory")
            }
            let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
            result.dataDirectory = trimmed.isEmpty ? nil : trimmed
        }
        if let value = object["cdromImage"], value != .null {
            guard let text = value.string, !text.contains("\0"), text.utf8.count <= 4_096 else {
                throw BridgeFailure("invalid_params", "Invalid advRunSettings.cdromImage")
            }
            let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
            result.cdromImage = trimmed.isEmpty ? nil : trimmed
        }
        return result
    }
}

/// Resolved local installation of the `adv-run` CLI binary and optional stripped Wine 11 dist.
public struct AdvRunInstallation: Equatable, Sendable {
    public let executableURL: URL
    public let wineDistURL: URL?
    public let source: String

    public init(executableURL: URL, wineDistURL: URL?, source: String) {
        self.executableURL = executableURL
        self.wineDistURL = wineDistURL
        self.source = source
    }
}

/// Locates an installed `adv-run` binary and optional stripped Wine 11 runtime dist
/// on Apple Silicon macOS.
public enum AdvRunRuntimeLocator {
    public static func defaultInstallRoot() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support", isDirectory: true)
        return base
            .appendingPathComponent("com.daydalek.Maltoria", isDirectory: true)
            .appendingPathComponent("Runtimes", isDirectory: true)
            .appendingPathComponent("adv-run", isDirectory: true)
    }

    public static func locate(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> AdvRunInstallation? {
        guard AdvRunPlatform.isSupported else { return nil }
        let fm = FileManager.default

        let envWineDist = environment["MALTORIA_ADV_RUN_WINE_DIST"]
            .map { URL(fileURLWithPath: $0).standardizedFileURL }
            .flatMap { isDirectory($0, fm: fm) ? $0 : nil }

        // 1. Explicit environment override (useful for local Hitode dev builds).
        if let explicitBin = environment["MALTORIA_ADV_RUN_BIN"], !explicitBin.isEmpty {
            let url = URL(fileURLWithPath: explicitBin).standardizedFileURL
            if fm.isExecutableFile(atPath: url.path) {
                let siblingWine = envWineDist ?? discoverWineDist(near: url, fm: fm)
                return AdvRunInstallation(executableURL: url, wineDistURL: siblingWine, source: "env")
            }
        }

        // 2. App bundle embedded runtime (`Contents/Resources/adv-run/bin/adv-run`).
        if let resourceURL = Bundle.main.resourceURL {
            let bundleRoot = resourceURL.appendingPathComponent("adv-run", isDirectory: true)
            if let found = locate(inRoot: bundleRoot, envWineDist: envWineDist, source: "bundle", fm: fm) {
                return found
            }
        }

        // 3. Managed Application Support runtime directory (populated by future GitHub downloader).
        let managedRoot = defaultInstallRoot()
        if let found = locate(inRoot: managedRoot, envWineDist: envWineDist, source: "application-support", fm: fm) {
            return found
        }

        // 4. Fallback to PATH lookup.
        if let pathValue = environment["PATH"] {
            for dir in pathValue.split(separator: ":") where !dir.isEmpty {
                let candidate = URL(fileURLWithPath: String(dir), isDirectory: true)
                    .appendingPathComponent("adv-run")
                if fm.isExecutableFile(atPath: candidate.path) {
                    let wineDist = envWineDist ?? discoverWineDist(near: candidate, fm: fm)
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
        fm: FileManager
    ) -> AdvRunInstallation? {
        let candidates = [
            root.appendingPathComponent("bin/adv-run"),
            root.appendingPathComponent("adv-run")
        ]
        for bin in candidates where fm.isExecutableFile(atPath: bin.path) {
            let wineDist = envWineDist ?? discoverWineDist(near: bin, fm: fm) ?? discoverWineDist(inRoot: root, fm: fm)
            return AdvRunInstallation(executableURL: bin, wineDistURL: wineDist, source: source)
        }
        return nil
    }

    private static func discoverWineDist(near binaryURL: URL, fm: FileManager) -> URL? {
        let binDir = binaryURL.deletingLastPathComponent()
        let parentDir = binDir.deletingLastPathComponent()
        return discoverWineDist(inRoot: binDir, fm: fm) ?? discoverWineDist(inRoot: parentDir, fm: fm)
    }

    private static func discoverWineDist(inRoot root: URL, fm: FileManager) -> URL? {
        let candidates = [
            root.appendingPathComponent("wine11-sse-strip", isDirectory: true),
            root.appendingPathComponent("wine", isDirectory: true),
            root.appendingPathComponent("share/adv-run/wine", isDirectory: true)
        ]
        for dir in candidates where isDirectory(dir, fm: fm) {
            return dir
        }
        return nil
    }

    private static func isDirectory(_ url: URL, fm: FileManager) -> Bool {
        var isDir: ObjCBool = false
        return fm.fileExists(atPath: url.path, isDirectory: &isDir) && isDir.boolValue
    }
}

/// Code-only installer placeholder for fetching the GitHub Actions `adv-run` CLI
/// release artifact. Intentionally has no UI trigger until release URLs are live.
public enum AdvRunInstaller {
    public enum InstallError: LocalizedError, Equatable {
        case unsupportedPlatform
        case downloadPlaceholderNotConfigured(repository: String)

        public var errorDescription: String? {
            switch self {
            case .unsupportedPlatform:
                "Hitode (adv-run) is only supported on Apple Silicon macOS."
            case let .downloadPlaceholderNotConfigured(repository):
                "Automatic download for adv-run from \(repository) is reserved as a code-only placeholder until GitHub Releases publishes the CLI artifact."
            }
        }
    }

    /// Reserved entrypoint for downloading and extracting the GitHub-built `adv-run`
    /// tarball into `AdvRunRuntimeLocator.defaultInstallRoot()`.
    public static func downloadAndInstall(
        targetDirectory: URL = AdvRunRuntimeLocator.defaultInstallRoot()
    ) async throws -> AdvRunInstallation {
        _ = targetDirectory
        guard AdvRunPlatform.isSupported else {
            throw InstallError.unsupportedPlatform
        }
        guard AdvRunDownloadPlaceholder.isConfigured else {
            throw InstallError.downloadPlaceholderNotConfigured(
                repository: AdvRunDownloadPlaceholder.repository
            )
        }
        // Future implementation:
        // 1. Fetch manifest from `AdvRunDownloadPlaceholder.manifestURL` (or `pinnedTag`).
        // 2. Download `Hitode-<version>-adv-run-macos-arm64.tar.gz` and verify SHA-256.
        // 3. Extract `adv-run` + optional `wine11-sse-strip` atomically into `targetDirectory`.
        // 4. Return `AdvRunRuntimeLocator.locate()` result.
        throw InstallError.downloadPlaceholderNotConfigured(
            repository: AdvRunDownloadPlaceholder.repository
        )
    }
}

/// Builds a concrete `NativeEngineLaunchPlan` for launching a Windows game through `adv-run`.
public enum AdvRunCommandBuilder {
    public static func defaultDataDirectory(containerURL: URL, entryID: String) -> URL {
        let sanitized = sanitizeComponent(entryID)
        return containerURL
            .appendingPathComponent("AdvRun Data", isDirectory: true)
            .appendingPathComponent(sanitized, isDirectory: true)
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
        guard AdvRunPlatform.isSupported else {
            throw BridgeFailure(
                "capability_unavailable",
                "Hitode (adv-run) is only available on Apple Silicon macOS."
            )
        }

        let resolvedDataDir: URL = if let custom = settings.dataDirectory, !custom.isEmpty {
            URL(fileURLWithPath: expandTilde(custom)).standardizedFileURL
        } else {
            defaultDataDirectory.standardizedFileURL
        }
        try FileManager.default.createDirectory(at: resolvedDataDir, withIntermediateDirectories: true)

        let shaderCacheDir = resolvedDataDir.appendingPathComponent("shader-cache", isDirectory: true)
        try FileManager.default.createDirectory(at: shaderCacheDir, withIntermediateDirectories: true)

        var args: [String] = []
        if let wineDistURL = installation.wineDistURL {
            args.append(contentsOf: ["--wine", wineDistURL.standardizedFileURL.path])
        }
        args.append(contentsOf: ["--data-dir", resolvedDataDir.path])
        args.append(contentsOf: ["--d3d9-shader-cache", shaderCacheDir.path])

        if settings.cpuBackend != "jit" {
            args.append(contentsOf: ["--backend", settings.cpuBackend])
        }
        if settings.compileStrategy != "speed" {
            args.append(contentsOf: ["--compile", settings.compileStrategy])
        }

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
        args.append(contentsOf: NativeEngineCommandBuilder.tokenize(extraArguments))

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


    private static func expandTilde(_ raw: String) -> String {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if raw == "~" { return home }
        if raw.hasPrefix("~/") { return home + String(raw.dropFirst()) }
        return raw
    }

    private static func sanitizeComponent(_ raw: String) -> String {
        let cleaned = raw.map { ch -> Character in
            if ch.isASCII && (ch.isLetter || ch.isNumber || ch == "-" || ch == "_" || ch == ".") {
                return ch
            }
            return "_"
        }
        let result = String(cleaned).trimmingCharacters(in: CharacterSet(charactersIn: "."))
        return result.isEmpty ? "default" : result
    }
}
