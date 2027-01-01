//
//  MacOSApplicationServices.swift
//  WhiskyCore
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
import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyKit

/// The helper publishes values; GPUI owns prompts and visual state.
@MainActor
public final class MacOSApplicationServices: NativeApplicationServices {
    var bottles: [URL: (Data, Bottle)] = [:]
    private let wineEnabled: Bool
    private let subtitleOverlay: MacOSSubtitleOverlay
    private let captureHUD: MacOSCaptureHUD
    let hitodePreferences: PreferencesService
    let jobs: BridgeJobStore
    /// Registry of external Wine engines; injectable for isolated tests.
    let engineStore: WineEngineStore
    /// Registry of user-supplied native engines; injectable for isolated tests.
    let nativeEngineStore: NativeEngineStore
    private lazy var wineDriver = WineLibraryRuntimeDriver(
        bottleResolver: { [weak self] in self?.bottle($0) },
        driverFactory: { MonitoredSteamClientDriver(bottle: $0) }
    )
    private lazy var driver = CompositeRuntimeDriver(
        wineDriver: wineDriver,
        nativeEngines: nativeEngineStore,
        logsDirectory: Wine.logsFolder,
        locateAdvRun: { [hitodePreferences] in
            try HitodeDirectory.selectedInstallation(preferences: hitodePreferences) ?? AdvRunRuntimeLocator.locate()
        }
    )
    /// Shared with `ApplicationService` so `runtime.*` requests take the same
    /// controller path as the SwiftUI app instead of a second instance.
    public lazy var runtimeService = RuntimeService(
        driver: driver,
        clipboard: { ClipboardManager.shared },
        policyLoader: { [weak self] containerURL in
            guard let bottle = self?.bottle(containerURL) else {
                throw BridgeFailure("invalid_container", "Wine settings are unreadable")
            }
            return (
                launcher: bottle.settings.detectedLauncher,
                policy: bottle.settings.clipboardPolicy,
                threshold: bottle.settings.clipboardThreshold
            )
        },
        beforeLaunch: { [weak self] entry in
            // Re-read program settings after edits performed through the portable service.
            self?.bottles[entry.bottleURL] = nil
        },
        backendResolver: { [weak self] entry, executable in
            guard let bottle = self?.bottle(entry.bottleURL) else { return nil }
            // The backend the launch resolves to, not the configured one:
            // per-program overrides, GameDB plans, launcher steering and the
            // D3DMetal-without-payload fallback all apply.
            return EffectiveBackend
                .forLaunch(of: entry, executable: executable, bottle: bottle)
                .map { ($0.backend.displayName, $0.unavailable?.displayName) }
        },
        nativeBackendResolver: { [weak self] entry, executable in
            self?.driver.nativeBackendName(for: entry, executableURL: executable)
        },
        executionNotice: { [weak self] entry, executable in
            self?.driver.executionNotice(for: entry, executableURL: executable)
        }
    )

    public init(
        wineEnabled: Bool,
        preferencesDomain: String = "com.daydalek.Maltoria",
        jobs: BridgeJobStore,
        engineStore: WineEngineStore = .shared,
        nativeEngineStore: NativeEngineStore = NativeEngineStore(registryURL: HostPaths.registry())
    ) {
        WhiskyDataIdentity.configure("com.daydalek.Maltoria")
        hitodePreferences = PreferencesService(
            defaults: UserDefaults(suiteName: preferencesDomain) ?? .standard,
            defaultBottleDirectory: HostPaths.registry().deletingLastPathComponent()
        )
        self.wineEnabled = wineEnabled
        subtitleOverlay = MacOSSubtitleOverlay(domain: preferencesDomain)
        captureHUD = MacOSCaptureHUD(subtitleOverlay: subtitleOverlay)
        self.jobs = jobs
        self.engineStore = engineStore
        self.nativeEngineStore = nativeEngineStore
        WhiskyPreferences.configureSharedDomain(preferencesDomain)
        if wineEnabled {
            GlobalMouseReleaseHotKey.shared.onToggleTranslationHUD = { [weak self] in
                self?.captureHUD.toggleFromHotKey()
            }
            GlobalMouseReleaseHotKey.shared.installIfNeeded()
        }
    }

    public var capabilities: [String] {
        ["system.files", "setup", "programs.settings", "programs.shortcut", "library.edit", "translation.overlay"] +
            (AdvRunPlatform.isSupported ? [AdvRunPlatform.capability] : []) +
            (wineEnabled ? [
                "bottle.create",
                "bottle.manage",
                "bottle.tools",
                "bottle.diagnostics",
                "folders.moveRoot",
                "audio.test",
                "metadata.edit",
                "gameConfig.apply",
                "wine.configuration",
                "processes.read",
                "programs.launch",
                "winetricks.verbs",
                "winetricks.install"
            ] + (WhiskyWineInstaller.isGDICoreMLInstalled() ? ["gdi.coreml"] : [])
                + RuntimeService.capabilities : [])
    }

    public var methods: [String] {
        [
            "system.reveal", "system.open", "system.resources", "system.chooseFolder", "system.choosePath",
            "system.chooseFolders",
            "translation.overlay.read", "translation.overlay.configure",
            "translation.capture.hud/localize",
            "setup.status", "setup.install", "setup.checkUpdate", "setup.installRosetta",
            "setup.gptk.status", "setup.gptk.import", "setup.gptk.remove",
            "setup.advrun.status", "setup.advrun.install", "setup.advrun.checkUpdate", "setup.advrun.remove",
            "programs.settings.read", "programs.settings.set",
            "programs.history.read", "programs.history.delete",
            "programs.shortcut.create", "entry.move"
        ] + (AdvRunPlatform.supportsLocalDirectory ? ["setup.advrun.setDirectory"] : []) + (wineEnabled ? [
            "bottle.create",
            "bottle.rename",
            "bottle.remove",
            "bottle.move",
            "bottle.duplicate",
            "bottle.export",
            "bottle.repair",
            "bottle.cleanCache",
            "bottle.tools",
            "bottle.diagnostics",
            "bottle.exportDiagnostics",
            "bottle.checks",
            "folders.moveRoot",
            "audio.test",
            "metadata.search",
            "metadata.configuration.get",
            "metadata.configuration.save",
            "metadata.refresh",
            "metadata.sync",
            "metadata.apply",
            "metadata.clear",
            "metadata.cover.import",
            "metadata.cover.reset",
            "gameConfig.match",
            "gameConfig.apply",
            "programs.run",
            "winetricks.catalog",
            "winetricks.installed",
            "winetricks.install",
            "wine.engines.list",
            "wine.engines.register",
            "wine.engines.remove",
            "wine.engines.selection",
            "wine.engines.select",
            "wine.engines.setFeatureOverride",
            "translation.capture.hud/show",
            "translation.capture.hud/hide"
        ] + RuntimeService.methods : [])
    }

    /// Shared with `ApplicationService` so `processes.*` reuses the same
    /// tasklist snapshot and kill calls the SwiftUI Processes page drives.
    public lazy var processService = ProcessService(
        host: WineProcessHost(bottle: { [weak self] in self?.bottle($0) })
    )

    public func launchTranslationHelper(
        executable: URL, container: URL, environment: [String: String]
    ) throws -> TranslationHelperHandle {
        guard wineEnabled, let bottle = bottle(container) else {
            throw BridgeFailure(
                "capability_unavailable",
                "Text capture requires an enabled Wine runtime and valid bottle"
            )
        }
        let lease = try SaveLaunchLease(container: container)
        let process = try Wine.runTranslationHelper(
            at: executable, bottle: bottle, environment: environment, lifetime: lease
        )
        return TranslationHelperHandle { if process.isRunning { process.terminate() } }
    }

    public func updateTranslationSubtitle(_ value: JSONValue) { subtitleOverlay.update(value) }

    public var translationOverlayMaxEntries: Int { subtitleOverlay.maxEntries }

    public func registerCaptureContext(
        capture: ApplicationCaptureService,
        translation: ApplicationTranslationService,
        workspace: ApplicationWorkspace
    ) {
        captureHUD.configure(capture: capture, translation: translation, workspace: workspace)
        capture.onStateUpdate = { [weak self] snapshot in
            self?.captureHUD.handleStateUpdate(snapshot)
        }
    }

    public func noteLaunchedEntry(
        container: URL,
        entry: EntryRecord,
        preset: CapturePreset,
        incompatibleBackendName: String?
    ) {
        guard wineEnabled || incompatibleBackendName != nil else { return }
        captureHUD.rememberLaunchedEntry(
            container: container,
            entry: entry,
            preset: preset,
            incompatibleBackendName: incompatibleBackendName
        )
    }

    public func presentCaptureHUDOnLaunch(container: URL, entry: EntryRecord, preset: CapturePreset) {
        guard wineEnabled else { return }
        captureHUD.presentOnLaunch(container: container, entry: entry, preset: preset)
    }

    public func handleRuntimeEntriesEnded(_ entryIDs: Set<String>, stoppedCapture: Bool) {
        captureHUD.handleRuntimeEntriesEnded(entryIDs, stoppedCapture: stoppedCapture)
    }

    func bottle(_ url: URL) -> Bottle? {
        guard let data = try? ApplicationWorkspace.read(url.appendingPathComponent("Metadata.plist")),
              (try? PropertyListDecoder().decode(BottleSettings.self, from: data)) != nil
        else { return nil }
        if let existing = bottles[url], existing.0 == data {
            return existing.1
        }
        let bottle = Bottle(bottleUrl: url, isAvailable: true, cleanInvalidPins: false)
        bottles[url] = (data, bottle)
        return bottle
    }

    public func configurationChanged(
        _ field: ConfigurationField,
        value: ConfigurationValue,
        values: [String: ConfigurationValue],
        container: URL
    ) async throws {
        guard wineEnabled else { throw BridgeFailure("capability_unavailable", "Wine effects require --enable-wine") }
        let saveLease = try SaveLaunchLease(container: container)
        defer { withExtendedLifetime(saveLease) {} }
        guard let bottle = bottle(container) else { throw BridgeFailure(
            "invalid_container",
            "Wine settings are unreadable"
        ) }
        if field.id == "windowsVersion", case let .text(raw) = value, let version = WinVersion(rawValue: raw) {
            _ = try await Wine.changeWinVersion(bottle: bottle, win: version)
        } else {
            var values = values
            values[field.id] = value
            if values["virtualDesktopEnabled"] == .boolean(true) {
                let resolution = try virtualDesktopResolution(values)
                try await Wine.enableVirtualDesktop(bottle: bottle, resolution: resolution)
            } else if field.id == "virtualDesktopEnabled" {
                try await Wine.disableVirtualDesktop(bottle: bottle)
            }
        }
        bottles[container] = nil
    }

    public func call(
        _ method: String,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        guard methods.contains(method)
        else { throw BridgeFailure("method_unavailable", "Native method is unavailable") }
        switch method.prefix(while: { $0 != "." }) {
        case "translation":
            if method == "translation.capture.hud/localize" || method == "translation.capture.hud/show",
               let strings = params["strings"]?.object {
                captureHUD.localize(strings)
            }
            if method == "translation.capture.hud/localize" {
                return .object([:])
            }
            if method == "translation.capture.hud/show" {
                return try await captureHUD.show(params: params, workspace: workspace)
            }
            if method == "translation.capture.hud/hide" {
                captureHUD.hide()
                return .object(["visible": .bool(false)])
            }
            return try subtitleOverlay.call(method, params: params)
        case "system": return try systemCall(method, params: params, workspace: workspace)
        case "setup": return try await setupCall(method, params: params)
        case "bottle":
            if method == "bottle.create" {
                return try await createBottle(params: params, workspace: workspace)
            }
            if method == "bottle.diagnostics" || method == "bottle.exportDiagnostics"
                || method == "bottle.checks" {
                return try await diagnosticsCall(method, params: params, workspace: workspace)
            }
            return try await bottleCall(method, params: params, workspace: workspace)
        case "audio": return try await diagnosticsCall(method, params: params, workspace: workspace)
        case "folders":
            guard method == "folders.moveRoot" else {
                throw BridgeFailure("method_unavailable", "Native method is unavailable")
            }
            return try await foldersMoveRoot(params: params, workspace: workspace)
        case "metadata", "gameConfig":
            return try await metadataCall(method, params: params, workspace: workspace)
        case "programs": return try await programsCall(method, params: params, workspace: workspace)
        case "entry": return try await entryMove(params, workspace: workspace)
        case "winetricks": return try await winetricksCall(method, params: params, workspace: workspace)
        case "wine": return try await wineEnginesCall(method, params: params, workspace: workspace)
        case "runtime": return try await runtimeService.call(method, params: params, workspace: workspace)
        default: throw BridgeFailure("method_unavailable", "Native method is unavailable")
        }
    }

    public func shutdown(applyExitPolicy: Bool) async {
        captureHUD.hide()
        captureHUD.invalidate()
        subtitleOverlay.hide()
        subtitleOverlay.invalidate()
        guard wineEnabled else { return }
        runtimeService.stopTracking()
        await GameActivityTracker.shared.stopPolling()
        SettingsPersistence.shared.flush()
        if applyExitPolicy {
            let globalKill = WhiskyPreferences.userDefaults.object(forKey: "killOnTerminate") as? Bool ?? true
            let allowed = bottles.values.compactMap { _, bottle -> (Bottle, SaveLaunchLease)? in
                guard let lease = try? SaveLaunchLease(container: bottle.url) else { return nil }
                return (bottle, lease)
            }
            defer { withExtendedLifetime(allowed) {} }
            ApplicationShutdownService.apply(to: allowed.map(\.0), globalKill: globalKill)
        }
    }
}

// MARK: - Method dispatch

extension MacOSApplicationServices {
    private func createBottle(
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        _ = try workspace.containers()
        let name = try params.text("name")
        let parent = try params.path("parent")
        let engineID = params["engineID"]?.string ?? WineEngine.managedID
        guard let version = try WinVersion(rawValue: params.text("windowsVersion")) else {
            throw BridgeFailure("invalid_params", "Unknown Windows version")
        }
        return try jobs.start(name: "bottle.create") { progress in
            progress(.object(["stage": .string("initializing")]))
            do {
                let result = try await BottleCreationService.create(
                    name: name,
                    windowsVersion: version,
                    parentDirectory: parent,
                    destinationDirectory: parent
                        .appendingPathComponent(UUID().uuidString),
                    registry: BottleData(registryURL: workspace
                        .registry),
                    engineID: engineID,
                    engineStore: self.engineStore
                )
                result.bottle.isAvailable = true
                result.bottle.inFlight = false
                return .object([
                    "path": .string(result.bottle.url.path),
                    "name": .string(result.bottle.settings.name)
                ])
            } catch let error as BottleCreationServiceError {
                let code = switch error {
                case .emptyName: "invalid_params"
                case .runtimeMissing: "runtime_missing"
                case .locationUnsuitable: "location_unsuitable"
                case .directoryCreationFailed: "destination_unavailable"
                case .metadataCreationFailed: "metadata_write_failed"
                case .registrySaveFailed: "registry_write_failed"
                }
                throw BridgeFailure(code, "Bottle creation failed: \(code)")
            } catch let error as WineEngineError {
                throw BridgeFailure(
                    Self.engineErrorCode(error),
                    error.errorDescription ?? "The selected Wine engine is unavailable"
                )
            }
        }
    }
}

/// `ProcessSnapshotProviding` over the same WhiskyKit calls the SwiftUI
/// `ProcessesViewModel` uses: `Wine.listProcesses` (the Unicode Toolhelp
/// snapshot) for enumeration and `taskkill.exe` for termination. The `bottle`
/// resolver is `MacOSApplicationServices.bottle`, kept behind a closure so the
/// adapter never outlives its service.
@MainActor
private final class WineProcessHost: ProcessSnapshotProviding {
    private let bottle: @MainActor (URL) -> Bottle?

    init(bottle: @escaping @MainActor (URL) -> Bottle?) {
        self.bottle = bottle
    }

    func confirmStoppedForRestore(in container: URL) async throws {
        guard let bottle = bottle(container) else {
            throw BridgeFailure("invalid_container", "Wine settings are unreadable")
        }
        guard try await !Wine.probeWineserver(for: bottle) else {
            throw BridgeFailure("container_busy", "Exit all Wine processes in the container before restoring saves")
        }
    }

    func listProcesses(in container: URL) async throws -> [ProcessRecord] {
        guard let bottle = bottle(container) else { throw BridgeFailure(
            "invalid_container",
            "Wine settings are unreadable"
        ) }
        return try await Wine.listProcesses(for: bottle).map { process in
            ProcessRecord(
                pid: process.winePID,
                name: process.imageName,
                memory: process.memoryUsage,
                kind: process.kind.rawValue,
                source: process.source.rawValue,
                startedAt: process.launchTime,
                macosPID: process.macosPID
            )
        }
    }

    func terminateProcess(in container: URL, pid: Int32, force: Bool) async throws {
        guard let bottle = bottle(container) else { throw BridgeFailure(
            "invalid_container",
            "Wine settings are unreadable"
        ) }
        if force {
            await Wine.forceKillProcess(winePID: pid, bottle: bottle)
        } else {
            await Wine.gracefulKillProcess(winePID: pid, bottle: bottle)
        }
    }

    func terminateAllProcesses(in container: URL) async throws {
        guard let bottle = bottle(container) else { throw BridgeFailure(
            "invalid_container",
            "Wine settings are unreadable"
        ) }
        Wine.killBottle(bottle: bottle)
        ProcessRegistry.shared.clearRegistry(for: bottle.url)
    }
}
