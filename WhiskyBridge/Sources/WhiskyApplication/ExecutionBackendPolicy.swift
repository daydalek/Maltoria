//
//  ExecutionBackendPolicy.swift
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
import WhiskyCore

/// The execution backend used when a program has no explicit choice and has
/// never been run. Persisted as `defaultExecutionBackend`.
public enum DefaultExecutionBackend: Equatable, Sendable {
    public static let preferenceKey = "defaultExecutionBackend"

    case wine
    case advRun
    case native(String)

    public var preferenceValue: String {
        switch self {
        case .wine:
            "wine"
        case .advRun:
            "adv-run"
        case let .native(id):
            "native:\(id)"
        }
    }

    public static func parse(_ raw: String?) -> Self {
        guard let raw = raw?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return .wine
        }
        switch raw {
        case "wine":
            return .wine
        case "adv-run":
            return .advRun
        default:
            guard raw.hasPrefix("native:") else { return .wine }
            let id = String(raw.dropFirst("native:".count))
            return isEngineID(id) ? .native(id) : .wine
        }
    }

    public static func isValidPreference(_ raw: String) -> Bool {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed == raw else { return false }
        switch trimmed {
        case "wine", "adv-run":
            return true
        default:
            guard trimmed.hasPrefix("native:") else { return false }
            return isEngineID(String(trimmed.dropFirst("native:".count)))
        }
    }

    #if os(macOS)
    // The bridge may run with a separate preferences domain for testing.
    public static let preferencesDomain: String = {
        let args = CommandLine.arguments
        guard let index = args.firstIndex(of: "--preferences-domain"), index + 1 < args.count else {
            return "com.daydalek.Maltoria"
        }
        return args[index + 1]
    }()
    #endif

    /// The value stored for this process. Linux reads the XDG preferences
    /// file; macOS reads the Maltoria preferences suite.
    public static func current() -> Self {
        #if os(Linux)
        return load(fileAt: HostPaths.preferences())
        #else
        let defaults = UserDefaults(suiteName: preferencesDomain) ?? .standard
        return parse(defaults.string(forKey: preferenceKey))
        #endif
    }

    public static func load(fileAt url: URL) -> Self {
        guard let data = try? Data(contentsOf: url),
              let stored = try? PropertyListSerialization.propertyList(
                  from: data, options: [], format: nil
              ) as? [String: Any],
              let raw = stored[preferenceKey] as? String
        else { return .wine }
        return parse(raw)
    }

    private static func isEngineID(_ id: String) -> Bool {
        guard !id.isEmpty, id.utf8.count <= 128, !id.contains("\0"), !id.contains(":"),
              !id.contains("/"), !id.contains("\\"),
              id.unicodeScalars.allSatisfy({ !$0.properties.isWhitespace })
        else { return false }
        return true
    }
}

/// How a program's stored backend combines with the app-wide default.
public struct ExecutionBackendResolution: Equatable, Sendable {
    public var backend: ExecutionBackend
    public var nativeEngineID: String?
    /// The value comes from the app default and has not been chosen for this
    /// program. A later default change still applies until the program runs
    /// or the user picks a backend.
    public var inherited: Bool
    /// The selected Hitode configuration cannot launch this PE32+ image.
    public var hitodeBitnessFallback: Bool
}

public enum ExecutionBackendPolicy {
    /// `true` when this executable, or the library entry it belongs to, has
    /// already been launched. Run history and recorded play time both count.
    public static func hasBeenRun(
        executable: URL,
        containerURL: URL,
        metadataIdentity: String?
    ) -> Bool {
        if runHistoryExists(executable: executable, containerURL: containerURL) {
            return true
        }
        return activityHasRun(
            executable: executable,
            containerURL: containerURL,
            metadataIdentity: metadataIdentity
        )
    }

    /// PE32+ (64-bit) images. Unreadable files and PE32 images are not 64-bit.
    public static func is64BitExecutable(at url: URL) -> Bool {
        pe64Machine(at: url) != nil
    }

    // PE32+ describes the header layout. Only IMAGE_FILE_MACHINE_AMD64
    // can use the experimental executor, never ARM64 or IA64.
    static func pe64Machine(at url: URL) -> UInt16? {
        guard let data = try? Data(contentsOf: url, options: [.mappedIfSafe]),
              data.count >= 0x40,
              data[0] == 0x4D, data[1] == 0x5A
        else { return nil }
        let peOffset = Int(readUInt32(data, 0x3C))
        guard peOffset >= 0x40, data.count >= peOffset + 26 else { return nil }
        guard data[peOffset] == 0x50, data[peOffset + 1] == 0x45,
              data[peOffset + 2] == 0, data[peOffset + 3] == 0
        else { return nil }
        let optionalSize = Int(readUInt16(data, peOffset + 20))
        guard optionalSize >= 2 else { return nil }
        guard readUInt16(data, peOffset + 24) == 0x020B else { return nil }
        return readUInt16(data, peOffset + 4)
    }

    static func resolve(
        raw: [String: Any], defaultBackend: DefaultExecutionBackend, hasBeenRun: Bool, executable: URL,
        advRunSupported: Bool = AdvRunPlatform.canLaunch,
        win64Enabled: () -> Bool = HitodeDirectory.win64Enabled
    ) -> ExecutionBackendResolution {
        let machine = pe64Machine(at: executable)
        let enabled = machine == 0x8664 && win64Enabled()
        return resolve(
            raw: raw,
            defaultBackend: defaultBackend,
            hasBeenRun: hasBeenRun,
            executableIs64Bit: machine != nil,
            advRunSupported: advRunSupported,
            win64Enabled: enabled
        )
    }

    public static func resolve(
        raw: [String: Any],
        defaultBackend: DefaultExecutionBackend,
        hasBeenRun: Bool,
        executableIs64Bit: Bool,
        advRunSupported: Bool = AdvRunPlatform.canLaunch,
        win64Enabled: Bool = false
    ) -> ExecutionBackendResolution {
        if isExplicit(raw) || hasBeenRun {
            let stored = ProgramSettingsCodec.resolvedExecutionBackend(from: raw)
            if stored == .advRun, executableIs64Bit, !(advRunSupported && win64Enabled) {
                return ExecutionBackendResolution(
                    backend: .wine,
                    nativeEngineID: nil,
                    inherited: false,
                    hitodeBitnessFallback: true
                )
            }
            return ExecutionBackendResolution(
                backend: stored,
                nativeEngineID: storedEngineID(raw),
                inherited: false,
                hitodeBitnessFallback: false
            )
        }
        switch defaultBackend {
        case .wine:
            return ExecutionBackendResolution(
                backend: .wine,
                nativeEngineID: nil,
                inherited: true,
                hitodeBitnessFallback: false
            )
        case .advRun:
            guard advRunSupported else {
                return ExecutionBackendResolution(
                    backend: .wine,
                    nativeEngineID: nil,
                    inherited: true,
                    hitodeBitnessFallback: false
                )
            }
            if executableIs64Bit, !win64Enabled {
                return ExecutionBackendResolution(
                    backend: .wine,
                    nativeEngineID: nil,
                    inherited: true,
                    hitodeBitnessFallback: true
                )
            }
            return ExecutionBackendResolution(
                backend: .advRun,
                nativeEngineID: nil,
                inherited: true,
                hitodeBitnessFallback: false
            )
        case let .native(id):
            return ExecutionBackendResolution(
                backend: .native,
                nativeEngineID: id,
                inherited: true,
                hitodeBitnessFallback: false
            )
        }
    }

    /// A stored backend, a native engine id, or an explicit pin. Choosing
    /// Wine removes `executionBackend`, so the pin is what keeps that choice.
    static func isExplicit(_ raw: [String: Any]) -> Bool {
        if raw["executionBackendPinned"] as? Bool == true {
            return true
        }
        if let stored = raw["executionBackend"] as? String,
           ExecutionBackend(rawValue: stored) != nil {
            return true
        }
        return storedEngineID(raw) != nil
    }

    private static func storedEngineID(_ raw: [String: Any]) -> String? {
        guard let id = (raw["nativeEngineID"] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines),
            !id.isEmpty
        else { return nil }
        return id
    }

    private static func runHistoryExists(executable: URL, containerURL: URL) -> Bool {
        let url = containerURL
            .appendingPathComponent("Program Settings")
            .appendingPathComponent(executable.lastPathComponent)
            .appendingPathExtension("run-history.plist")
        guard let raw = try? ProgramSettingsService.load(url),
              let entries = raw["entries"] as? [Any]
        else { return false }
        return !entries.isEmpty
    }

    private static func activityHasRun(
        executable: URL,
        containerURL: URL,
        metadataIdentity: String?
    ) -> Bool {
        guard let identity = metadataIdentity?.trimmingCharacters(in: .whitespacesAndNewlines),
              !identity.isEmpty,
              isExecutableScopedIdentity(identity, executable: executable, containerURL: containerURL)
        else { return false }
        let url = containerURL
            .appendingPathComponent("Game Activity")
            .appendingPathComponent(LibraryStorageLayout.key(identity))
            .appendingPathExtension("json")
        guard let data = try? Data(contentsOf: url),
              let activity = try? JSONDecoder().decode(GameActivity.self, from: data)
        else { return false }
        return activity.playTime > 0 || activity.lastPlayed != nil || activity.lastSessionEndedAt != nil
    }

    /// Folder games share one `program:<folder>` activity record across every
    /// executable ever picked inside that folder. Only treat activity as proof
    /// that *this* executable has been run when the identity belongs to this
    /// executable itself (or a non-folder entry like Steam).
    private static func isExecutableScopedIdentity(
        _ identity: String,
        executable: URL,
        containerURL: URL
    ) -> Bool {
        guard identity.hasPrefix("program:") else {
            return true
        }
        let root = containerURL.standardizedFileURL.path + "/"
        let exePath = executable.standardizedFileURL.path
        let exeIdentity = "program:" + (exePath.hasPrefix(root) ? String(exePath.dropFirst(root.count)) : exePath)
        return identity.caseInsensitiveCompare(exeIdentity) == .orderedSame
    }

    private static func readUInt16(_ data: Data, _ offset: Int) -> UInt16 {
        guard offset >= 0, data.count >= offset + 2 else { return 0 }
        return UInt16(data[offset]) | (UInt16(data[offset + 1]) << 8)
    }

    private static func readUInt32(_ data: Data, _ offset: Int) -> UInt32 {
        guard offset >= 0, data.count >= offset + 4 else { return 0 }
        return UInt32(data[offset])
            | (UInt32(data[offset + 1]) << 8)
            | (UInt32(data[offset + 2]) << 16)
            | (UInt32(data[offset + 3]) << 24)
    }
}
