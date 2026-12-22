#if os(Linux)
// Linux testing builds consume a user-selected native Hitode installation in place.
// Selection never executes the binary, writes into the chosen tree or fetches assets.
import Foundation
import WhiskyBridgeProtocol

@MainActor
public enum LinuxHitodeDirectory {
    static let key = "linuxHitodeDirectory"

    static func installation(at path: String) throws -> AdvRunInstallation {
        let fm = FileManager.default
        func invalid() -> BridgeFailure {
            BridgeFailure("invalid_hitode_directory", "Select a directory containing an executable Linux AArch64 adv-run and its Hitode Wine userland.")
        }
        guard path.hasPrefix("/"), !path.contains("\0"), path.utf8.count <= 4096 else { throw invalid() }
        let root = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL
        var directory: ObjCBool = false
        guard fm.fileExists(atPath: root.path, isDirectory: &directory), directory.boolValue else { throw invalid() }
        let binaries = ["bin/adv-run", "adv-run", "target/release/adv-run", "target/aarch64-unknown-linux-gnu/release/adv-run"]
        let wineRoots = ["wine11-sse-strip", "wine", "share/adv-run/wine", "target/wine/wine11-sse-strip"]
        let executable = binaries.lazy.map { root.appendingPathComponent($0).resolvingSymlinksInPath() }
            .first { url in
                guard (try? url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true,
                      fm.isExecutableFile(atPath: url.path),
                      let elf = LinuxWineHost.inspectELF(url)
                else { return false }
                return elf.isExecutableType && elf.is64Bit && elf.architecture == "aarch64"
            }
        let userland = wineRoots.lazy.map { root.appendingPathComponent($0, isDirectory: true).resolvingSymlinksInPath() }
            .first { dist in
                AdvRunInstaller.requiredWineFiles.allSatisfy {
                    let file = dist.appendingPathComponent($0).resolvingSymlinksInPath()
                    return (try? file.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true &&
                        fm.isReadableFile(atPath: file.path)
                }
            }
        guard let executable, let userland else { throw invalid() }
        return AdvRunInstallation(executableURL: executable, wineDistURL: userland, source: "custom")
    }

    static func savedPath(_ preferences: PreferencesService) throws -> String? {
        let values = try preferences.call("preferences.read", params: [:])
        return values.object?[key]?.string.flatMap { $0.isEmpty ? nil : $0 }
    }

    public static func selectedInstallation(preferences: PreferencesService) throws -> AdvRunInstallation? {
        try savedPath(preferences).map { try installation(at: $0) }
    }

    static func call(_ method: String, params: [String: JSONValue], preferences: PreferencesService) throws -> JSONValue {
        if method == "setup.advrun.setDirectory" {
            guard let raw = params["path"], raw == .null || raw.string != nil else {
                throw BridgeFailure("invalid_params", "Expected a directory path or null")
            }
            // Do not interpret an empty or missing string as an explicit reset.
            if raw.string == "" { throw BridgeFailure("invalid_hitode_directory", "Empty Hitode directory") }
            _ = try preferences.call("preferences.set", params: ["key": .string(key), "value": raw == .null ? .string("") : raw])
        }
        let path = try savedPath(preferences)
        let selected = path.flatMap { try? installation(at: $0) }
        return .object([
            "supported": .bool(true), "installed": .bool(selected != nil), "customDirectory": path.map(JSONValue.string) ?? .null,
            "path": selected.map { .string($0.executableURL.path) } ?? .null,
            "source": selected.map { .string($0.source) } ?? .null, "version": .null,
            "managed": .bool(false), "managedInstalled": .bool(false), "downloadConfigured": .bool(false), "repository": .string(AdvRunDownloadPlaceholder.repository)
        ])
    }
}

#endif
