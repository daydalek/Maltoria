//
//  NativeEngineStore.swift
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
#if os(macOS)
import Darwin
#endif

public enum NativeEngineWorkingDirectoryMode: String, Codable, Equatable, Sendable {
    case gameDir
    case engineDir
}

public struct NativeEngineRecord: Codable, Equatable, Sendable {
    public var id: String
    public var name: String
    public var path: String
    public var argumentsTemplate: String
    public var workingDirectoryMode: NativeEngineWorkingDirectoryMode

    public static let defaultArgumentsTemplate = "--project-dir {game_dir}"

    public init(
        id: String = UUID().uuidString,
        name: String,
        path: String,
        argumentsTemplate: String = Self.defaultArgumentsTemplate,
        workingDirectoryMode: NativeEngineWorkingDirectoryMode = .gameDir
    ) {
        self.id = id
        self.name = name
        self.path = path
        self.argumentsTemplate = argumentsTemplate
        self.workingDirectoryMode = workingDirectoryMode
    }
}

public struct ResolvedNativeEngine: Equatable, Sendable {
    public let record: NativeEngineRecord
    public let resolvedExecutable: URL?
    public let available: Bool
    public let quarantined: Bool
    public let error: String?

    public func wireValue() -> JSONValue {
        .object([
            "id": .string(record.id),
            "name": .string(record.name),
            "path": .string(record.path),
            "resolvedExecutable": resolvedExecutable.map { .string($0.path) } ?? .null,
            "argumentsTemplate": .string(record.argumentsTemplate),
            "workingDirectoryMode": .string(record.workingDirectoryMode.rawValue),
            "available": .bool(available),
            "quarantined": .bool(quarantined),
            "error": error.map(JSONValue.string) ?? .null
        ])
    }
}

public struct NativeEngineLaunchPlan: Equatable, Sendable {
    public let executableURL: URL
    public let arguments: [String]
    public let workingDirectoryURL: URL
    public let environment: [String: String]
}

public enum NativeEngineCommandBuilder {
    /// Shell-style tokenization respecting single quotes, double quotes and backslash escapes.
    public static func tokenize(_ input: String) -> [String] {
        var tokens: [String] = []
        var current = ""
        var inToken = false
        var quote: Character?
        var escaping = false

        for character in input {
            if escaping {
                current.append(character)
                inToken = true
                escaping = false
                continue
            }
            if let activeQuote = quote {
                if activeQuote == "'", character == "'" {
                    quote = nil
                } else if activeQuote == "\"" {
                    if character == "\\" {
                        escaping = true
                    } else if character == "\"" {
                        quote = nil
                    } else {
                        current.append(character)
                    }
                } else {
                    current.append(character)
                }
                inToken = true
                continue
            }
            if character == "\\" {
                escaping = true
                inToken = true
            } else if character == "'" || character == "\"" {
                quote = character
                inToken = true
            } else if character.isWhitespace {
                if inToken {
                    tokens.append(current)
                    current.removeAll(keepingCapacity: true)
                    inToken = false
                }
            } else {
                current.append(character)
                inToken = true
            }
        }
        if escaping {
            current.append("\\")
            inToken = true
        }
        if inToken {
            tokens.append(current)
        }
        return tokens
    }

    public static func buildLaunchPlan(
        engine: ResolvedNativeEngine,
        gameDirectory: URL,
        executableURL: URL,
        dataDirectory: URL? = nil,
        extraArguments: String,
        extraEnvironment: [String: String],
        baseEnvironment: [String: String] = ProcessInfo.processInfo.environment
    ) throws -> NativeEngineLaunchPlan {
        guard engine.available, let binaryURL = engine.resolvedExecutable else {
            throw BridgeFailure(
                "native_engine_unavailable",
                engine.error ?? "The selected native engine is unavailable"
            )
        }
        let gameDirPath = gameDirectory.standardizedFileURL.path
        let exePath = executableURL.standardizedFileURL.path
        let gameName = executableURL.deletingPathExtension().lastPathComponent
        let resolvedDataDir = (dataDirectory ?? gameDirectory).standardizedFileURL
        let dataDirPath = resolvedDataDir.path

        let rawTemplateTokens = tokenize(engine.record.argumentsTemplate)
        let rawExtraTokens = tokenize(extraArguments)
        let usesDataDir = rawTemplateTokens.contains { $0.contains("{data_dir}") }
            || rawExtraTokens.contains { $0.contains("{data_dir}") }
        if usesDataDir {
            try FileManager.default.createDirectory(at: resolvedDataDir, withIntermediateDirectories: true)
        }

        let expand: (String) -> String = { token in
            token
                .replacingOccurrences(of: "{game_dir}", with: gameDirPath)
                .replacingOccurrences(of: "{executable}", with: exePath)
                .replacingOccurrences(of: "{game_name}", with: gameName)
                .replacingOccurrences(of: "{data_dir}", with: dataDirPath)
        }

        let templateTokens = rawTemplateTokens.map(expand)
        let extraTokens = rawExtraTokens.map(expand)
        let workingDirectoryURL: URL = switch engine.record.workingDirectoryMode {
        case .gameDir:
            gameDirectory.standardizedFileURL
        case .engineDir:
            binaryURL.deletingLastPathComponent().standardizedFileURL
        }

        var mergedEnv = baseEnvironment
        for (key, value) in extraEnvironment {
            mergedEnv[key] = value
        }

        return NativeEngineLaunchPlan(
            executableURL: binaryURL,
            arguments: templateTokens + extraTokens,
            workingDirectoryURL: workingDirectoryURL,
            environment: mergedEnv
        )
    }
}

/// User-managed registry of external native runtime executables.
/// Maltoria never bundles or downloads native engines; it only records local paths
/// chosen by the user and launches them on demand.
@MainActor
public final class NativeEngineStore {
    public static let methods = [
        "native.engines.list",
        "native.engines.register",
        "native.engines.update",
        "native.engines.remove"
    ]

    public let fileURL: URL
    public private(set) var lastLoadError: String?

    public init(fileURL: URL) {
        self.fileURL = fileURL
    }

    public convenience init(registryURL: URL) {
        self.init(
            fileURL: registryURL.deletingLastPathComponent().appendingPathComponent("NativeEngines.json")
        )
    }

    public func list() -> [ResolvedNativeEngine] {
        do {
            let records = try loadRecords()
            lastLoadError = nil
            return records.map { Self.resolveRecord($0) }
        } catch {
            lastLoadError = error.localizedDescription
            return []
        }
    }

    public func resolve(id: String) -> ResolvedNativeEngine? {
        guard let records = try? loadRecords(),
              let record = records.first(where: { $0.id == id })
        else {
            return nil
        }
        return Self.resolveRecord(record)
    }

    public func register(
        at url: URL,
        name: String? = nil,
        argumentsTemplate: String? = nil,
        workingDirectoryMode: NativeEngineWorkingDirectoryMode? = nil
    ) throws -> ResolvedNativeEngine {
        let standardized = url.standardizedFileURL
        let candidateName = Self.cleanName(name) ?? Self.defaultName(for: standardized)
        let template = argumentsTemplate ?? NativeEngineRecord.defaultArgumentsTemplate
        let wdMode = workingDirectoryMode ?? .gameDir

        let probe = Self.resolveRecord(NativeEngineRecord(
            name: candidateName,
            path: standardized.path,
            argumentsTemplate: template,
            workingDirectoryMode: wdMode
        ))
        guard probe.available else {
            throw BridgeFailure(
                "native_engine_rejected",
                probe.error ?? "Selected path is not an executable native engine"
            )
        }

        let saved: NativeEngineRecord = try mutateRecords { records in
            if let existingIndex = records.firstIndex(where: {
                URL(fileURLWithPath: $0.path).standardizedFileURL == standardized
            }) {
                records[existingIndex].name = candidateName
                if let argumentsTemplate {
                    records[existingIndex].argumentsTemplate = argumentsTemplate
                }
                if let workingDirectoryMode {
                    records[existingIndex].workingDirectoryMode = workingDirectoryMode
                }
                return records[existingIndex]
            }
            let record = NativeEngineRecord(
                name: candidateName,
                path: standardized.path,
                argumentsTemplate: template,
                workingDirectoryMode: wdMode
            )
            records.append(record)
            return record
        }
        return Self.resolveRecord(saved)
    }

    public func update(
        id: String,
        name: String? = nil,
        argumentsTemplate: String? = nil,
        workingDirectoryMode: NativeEngineWorkingDirectoryMode? = nil
    ) throws -> ResolvedNativeEngine {
        let updated: NativeEngineRecord = try mutateRecords { records in
            guard let index = records.firstIndex(where: { $0.id == id }) else {
                throw BridgeFailure("unknown_engine", "Native engine registration not found")
            }
            if let name {
                guard let cleaned = Self.cleanName(name) else {
                    throw BridgeFailure("invalid_params", "Engine name cannot be empty")
                }
                records[index].name = cleaned
            }
            if let argumentsTemplate {
                guard !argumentsTemplate.contains("\0"), argumentsTemplate.utf8.count <= 4_096 else {
                    throw BridgeFailure("invalid_params", "Invalid arguments template")
                }
                records[index].argumentsTemplate = argumentsTemplate
            }
            if let workingDirectoryMode {
                records[index].workingDirectoryMode = workingDirectoryMode
            }
            return records[index]
        }
        return Self.resolveRecord(updated)
    }

    /// Removes only the registration entry; never touches files on disk.
    public func remove(id: String) throws {
        _ = try mutateRecords { records -> Bool in
            let before = records.count
            records.removeAll { $0.id == id }
            guard records.count != before else {
                throw BridgeFailure("unknown_engine", "Native engine registration not found")
            }
            return true
        }
    }

    public func call(_ method: String, params: [String: JSONValue]) throws -> JSONValue {
        switch method {
        case "native.engines.list":
            let engines = list()
            return .object([
                "engines": .array(engines.map { $0.wireValue() }),
                "loadError": lastLoadError.map(JSONValue.string) ?? .null
            ])
        case "native.engines.register":
            let path = try params.path("path")
            let name = params["name"]?.string
            let template = params["argumentsTemplate"]?.string
            let wdMode = try parseWorkingDirectoryMode(params["workingDirectoryMode"])
            let registered = try register(
                at: path,
                name: name,
                argumentsTemplate: template,
                workingDirectoryMode: wdMode
            )
            return registered.wireValue()
        case "native.engines.update":
            let id = try params.text("id")
            let name = params["name"]?.string
            let template = params["argumentsTemplate"]?.string
            let wdMode = try parseWorkingDirectoryMode(params["workingDirectoryMode"])
            let updated = try update(
                id: id,
                name: name,
                argumentsTemplate: template,
                workingDirectoryMode: wdMode
            )
            return updated.wireValue()
        case "native.engines.remove":
            let id = try params.text("id")
            try remove(id: id)
            return .object(["removed": .bool(true)])
        default:
            throw BridgeFailure("method_unavailable", "Native engine method is unavailable: \(method)")
        }
    }

    private func parseWorkingDirectoryMode(_ value: JSONValue?) throws -> NativeEngineWorkingDirectoryMode? {
        guard let value, value != .null else { return nil }
        guard let raw = value.string, let mode = NativeEngineWorkingDirectoryMode(rawValue: raw) else {
            throw BridgeFailure("invalid_params", "Unknown workingDirectoryMode")
        }
        return mode
    }

    private func loadRecords() throws -> [NativeEngineRecord] {
        guard FileManager.default.fileExists(atPath: fileURL.path) else { return [] }
        let data = try Data(contentsOf: fileURL)
        return try JSONDecoder().decode([NativeEngineRecord].self, from: data)
    }

    private func mutateRecords<T>(_ body: (inout [NativeEngineRecord]) throws -> T) throws -> T {
        let dir = fileURL.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return try HostFileLock().withExclusiveLock(at: fileURL.appendingPathExtension("lock")) {
            var records = try loadRecords()
            let result = try body(&records)
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(records)
            try data.write(to: fileURL, options: .atomic)
            lastLoadError = nil
            return result
        }
    }

    private static func cleanName(_ raw: String?) -> String? {
        guard let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty,
              !trimmed.contains("\0"),
              trimmed.utf8.count <= 128
        else { return nil }
        return trimmed
    }

    private static func defaultName(for url: URL) -> String {
        if url.pathExtension.lowercased() == "app" {
            let stem = url.deletingPathExtension().lastPathComponent
            if !stem.isEmpty { return stem }
        }
        let last = url.lastPathComponent
        return last.isEmpty ? "Native Engine" : last
    }

    public static func resolveRecord(_ record: NativeEngineRecord) -> ResolvedNativeEngine {
        let url = URL(fileURLWithPath: record.path).standardizedFileURL
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDirectory) else {
            return ResolvedNativeEngine(
                record: record,
                resolvedExecutable: nil,
                available: false,
                quarantined: false,
                error: "Executable not found at \(url.path)"
            )
        }

        let resolved: URL
        if isDirectory.boolValue {
            #if os(macOS)
            if url.pathExtension.lowercased() == "app" {
                guard let bundleExe = resolveAppBundleExecutable(at: url) else {
                    return ResolvedNativeEngine(
                        record: record,
                        resolvedExecutable: nil,
                        available: false,
                        quarantined: isQuarantined(url),
                        error: "App bundle is missing a valid executable in Contents/MacOS"
                    )
                }
                resolved = bundleExe
            } else {
                return ResolvedNativeEngine(
                    record: record,
                    resolvedExecutable: nil,
                    available: false,
                    quarantined: false,
                    error: "Expected an executable file or .app bundle, not a folder"
                )
            }
            #else
            return ResolvedNativeEngine(
                record: record,
                resolvedExecutable: nil,
                available: false,
                quarantined: false,
                error: "Expected an executable file, not a directory"
            )
            #endif
        } else {
            resolved = url
        }

        var exeIsDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: resolved.path, isDirectory: &exeIsDir),
              !exeIsDir.boolValue
        else {
            return ResolvedNativeEngine(
                record: record,
                resolvedExecutable: nil,
                available: false,
                quarantined: isQuarantined(url),
                error: "Resolved executable does not exist"
            )
        }

        let quarantined = isQuarantined(url) || (resolved != url && isQuarantined(resolved))
        guard FileManager.default.isExecutableFile(atPath: resolved.path) else {
            return ResolvedNativeEngine(
                record: record,
                resolvedExecutable: resolved,
                available: false,
                quarantined: quarantined,
                error: "File does not have execute permission (chmod +x)"
            )
        }

        return ResolvedNativeEngine(
            record: record,
            resolvedExecutable: resolved,
            available: true,
            quarantined: quarantined,
            error: nil
        )
    }

    #if os(macOS)
    private static func resolveAppBundleExecutable(at bundleURL: URL) -> URL? {
        let infoPlist = bundleURL.appendingPathComponent("Contents/Info.plist")
        guard let data = try? Data(contentsOf: infoPlist),
              let plist = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
              let exeName = plist["CFBundleExecutable"] as? String,
              !exeName.isEmpty,
              !exeName.contains("/"),
              !exeName.contains("\0")
        else {
            return nil
        }
        let macOSDir = bundleURL.appendingPathComponent("Contents/MacOS").standardizedFileURL
        let candidate = macOSDir.appendingPathComponent(exeName).standardizedFileURL
        guard candidate.deletingLastPathComponent() == macOSDir else {
            return nil
        }
        return candidate
    }
    #endif

    private static func isQuarantined(_ url: URL) -> Bool {
        #if os(macOS)
        return url.path.withCString { pathPtr in
            getxattr(pathPtr, "com.apple.quarantine", nil, 0, 0, 0) >= 0
        }
        #else
        return false
        #endif
    }
}
