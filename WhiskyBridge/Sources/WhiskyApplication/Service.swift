//
//  Service.swift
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
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyMetadata
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// Host effects are explicit and injectable. GPUI receives errors and owns every dialog.
@MainActor
public protocol NativeApplicationServices: AnyObject {
    var methods: [String] { get }
    var capabilities: [String] { get }
    func call(_ method: String, params: [String: JSONValue], workspace: ApplicationWorkspace) async throws -> JSONValue
    func configurationChanged(
        _ field: ConfigurationField,
        value: ConfigurationValue,
        values: [String: ConfigurationValue],
        container: URL
    ) async throws
    func shutdown(applyExitPolicy: Bool) async
    func prepareShutdown(applyExitPolicy: Bool) async throws
    /// Stops any runtime state bound to `container` before the portable
    /// lifecycle moves or erases it. Host adapters that keep Wine processes
    /// (the Linux adapter) terminate them here; file-only adapters do nothing.
    func prepareContainerRemoval(_ container: URL) async throws
    func launchTranslationHelper(executable: URL, container: URL, environment: [String: String]) throws
        -> TranslationHelperHandle
    func updateTranslationSubtitle(_ value: JSONValue)
    var translationOverlayMaxEntries: Int { get }
    func registerCaptureContext(
        capture: ApplicationCaptureService,
        translation: ApplicationTranslationService,
        workspace: ApplicationWorkspace
    )
    func noteLaunchedEntry(
        container: URL,
        entry: EntryRecord,
        preset: CapturePreset,
        incompatibleBackendName: String?
    )
    func presentCaptureHUDOnLaunch(container: URL, entry: EntryRecord, preset: CapturePreset)
    func handleRuntimeEntriesEnded(_ entryIDs: Set<String>, stoppedCapture: Bool)
}

public extension NativeApplicationServices {
    func prepareShutdown(applyExitPolicy: Bool) async throws {}
    func prepareContainerRemoval(_ container: URL) async throws {}
    func launchTranslationHelper(
        executable: URL,
        container: URL,
        environment: [String: String]
    ) throws -> TranslationHelperHandle {
        throw BridgeFailure("capability_unavailable", "A Wine runtime is required for text capture")
    }

    func updateTranslationSubtitle(_ value: JSONValue) {}
    var translationOverlayMaxEntries: Int { 1 }
    func registerCaptureContext(
        capture: ApplicationCaptureService,
        translation: ApplicationTranslationService,
        workspace: ApplicationWorkspace
    ) {}
    func noteLaunchedEntry(
        container: URL,
        entry: EntryRecord,
        preset: CapturePreset,
        incompatibleBackendName: String?
    ) {}
    func presentCaptureHUDOnLaunch(container: URL, entry: EntryRecord, preset: CapturePreset) {}
    func handleRuntimeEntriesEnded(_ entryIDs: Set<String>, stoppedCapture: Bool) {}
}

@MainActor
public final class ApplicationService {
    public let workspace: ApplicationWorkspace
    private let preferences: PreferencesService?
    let lifecycleService: ContainerLifecycleService
    private let metadataService: LibraryMetadataService
    private let appUpdate: AppUpdateService
    let diagnosticsService: FileDiagnosticsService
    private var closed = false
    private var catalogues: [String: [EntryRecord]] = [:]
    private var catalogueOrder: [String] = []
    private var portraitRepair: Task<Void, Never>?
    /// Retained across scans so per-URL failure cooldowns outlive a single pass.
    private var repairStores: [URL: GameMetadataStore] = [:]
    public let jobs: BridgeJobStore
    public let nativeEngines: NativeEngineStore
    public let native: (any NativeApplicationServices)?
    public let runtime: RuntimeService?
    public let processes: ProcessService?
    public let translation: ApplicationTranslationService
    public lazy var capture: ApplicationCaptureService = {
        let capture =
            ApplicationCaptureService(profiles: translation) { [weak self] executable, container, environment in
                guard let native = self?.native else { throw hookFailure("runtime_unavailable") }
                return try native.launchTranslationHelper(
                    executable: executable,
                    container: container,
                    environment: environment
                )
            }
        capture.onSubtitle = { [weak self] value in self?.native?.updateTranslationSubtitle(value) }
        capture.visibleEntryLimit = { [weak self] in max(1, min(10, self?.native?.translationOverlayMaxEntries ?? 1)) }
        return capture
    }()

    public static let methods: [String] = {
        let core: [String] = [
            "bridge.describe", "bridge.shutdown", "jobs.get", "jobs.cancel", "library.scan", "library.page",
            "workspace.containers", "system.info",
            "library.entries", "library.saveContext",
            "folders.read",
            "folders.addRoot",
            "folders.addRoots",
            "folders.automaticMetadata",
            "folders.visibility",
            "folders.removeRoot",
            "folders.assign",
            "folders.exclude",
            "folders.executable",
            "folders.installArchive",
            "folders.removeOwnedArchive",
            "folders.candidates",
            "launchers.read",
            "launchers.setAutoStart",
            "entry.rating",
            "entry.playStatus",
            "entry.hidden",
            "entry.tags",
            "entry.launchOptions",
            "library.tags.rename",
            "library.tags.delete",
            "configuration.schema",
            "configuration.read",
            "configuration.set",
            "configuration.setHitodeUserDataSharing",
            "programs.list",
            "programs.pin",
            "programs.block",
            "programs.settings.read", "programs.settings.set",
            "programs.history.read", "programs.history.delete",
            "processes.list",
            "processes.kill",
            "processes.killAll",
            "environment.read",
            "environment.set"
        ]
        let groups: [[String]] = [
            core,
            LibraryMetadataService.methods,
            GameReferenceService.methods,
            ApplicationTranslationService.methods,
            ApplicationCaptureService.methods,
            AppUpdateService.methods,
            NativeEngineStore.methods
        ]
        return groups.flatMap { $0 }
    }()

    public init(
        workspace: ApplicationWorkspace,
        native: (any NativeApplicationServices)? = nil,
        runtime: RuntimeService? = nil,
        processes: ProcessService? = nil,
        preferences: PreferencesService? = nil,
        jobs: BridgeJobStore? = nil,
        translationService: ApplicationTranslationService? = nil,
        nativeEngines: NativeEngineStore? = nil,
        metadataSession: URLSession = .shared
    ) {
        self.workspace = workspace
        self.nativeEngines = nativeEngines ?? NativeEngineStore(registryURL: workspace.registry)
        self.native = native
        self.runtime = runtime
        self.processes = processes
        self.preferences = preferences
        let jobStore = jobs ?? BridgeJobStore()
        self.jobs = jobStore
        appUpdate = AppUpdateService(preferences: preferences, jobs: jobStore)
        translation = translationService ?? ApplicationTranslationService(jobs: jobStore)
        translation.networkAccess = { [weak preferences] in
            let values = try preferences?.call("preferences.read", params: [:])
            if values?.object?["offlineMode"] == .bool(true) { throw hookFailure("offline") }
        }
        diagnosticsService = FileDiagnosticsService(jobs: jobStore)
        lifecycleService = ContainerLifecycleService(jobs: jobStore)
        metadataService = LibraryMetadataService(
            jobs: jobStore,
            session: metadataSession,
            preferences: preferences,
            bangumiCredentials: BangumiAccessCredentials.platform(),
            networkAccess: { [weak preferences] in
                let values = try await preferences?.call("preferences.read", params: [:])
                if values?.object?["offlineMode"] == .bool(true) { throw URLError(.notConnectedToInternet) }
            }
        )
        if !portableLifecycleMethods.isEmpty { jobStore.workspace = workspace }
        if let native {
            native.registerCaptureContext(capture: capture, translation: translation, workspace: workspace)
        }
        runtime?.onEntriesEnded = { [weak self] entries in
            guard let self else { return }
            let endedIDs = Set(entries.map(\.id))
            let endedGameIDs = Set(entries.map {
                LibraryStorageLayout.key($0.bottleURL.standardizedFileURL.path + "\n" + $0.id)
            })
            self.native?.handleRuntimeEntriesEnded(endedIDs, stoppedCapture: false)
            Task { @MainActor [weak self] in
                guard let self else { return }
                let stopped = await self.capture.stopIfMatching(gameIDs: endedGameIDs)
                if stopped {
                    self.native?.handleRuntimeEntriesEnded(endedIDs, stoppedCapture: true)
                }
            }
        }
    }

    public func respond(_ request: BridgeRequest) async -> BridgeResponse {
        do {
            guard !closed else { throw BridgeFailure("session_closed", "The bridge session has shut down") }
            guard request.version == BridgeRequest.version else { throw BridgeFailure(
                "version_mismatch",
                "Supported protocol version: 1"
            ) }
            guard !request.id.isEmpty, request.id.utf8.count <= 128 else { throw BridgeFailure(
                "invalid_request",
                "Invalid request ID"
            ) }
            let result = try await call(request.method, params: request.params)
            return BridgeResponse(id: request.id, result: result)
        } catch let error as BridgeFailure {
            return BridgeResponse(id: request.id, error: error)
        } catch { return BridgeResponse(
            id: request.id,
            error: BridgeFailure("operation_failed", error.localizedDescription)
        ) }
    }

    public func call(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        let scope = method.prefix(while: { $0 != "." })
        let lease = try acquireWorkspaceLease(for: method)
        defer { if let lease { ContainerRegistry.release(lease) } }
        let saveLease = try acquireSaveMutationLease(for: method, params: params)
        defer { withExtendedLifetime(saveLease) {} }
        switch scope {
        case "appUpdate": return try appUpdate.call(method, params: params)
        case "bridge": return try await bridgeCall(method, params: params)
        case "library", "workspace": return try await libraryCall(method, params: params)
        case "folders": return try await foldersCall(method, params: params)
        case "launchers": return try await launchersCall(method, params: params)
        case "runtime": return try await runtimeCall(method, params: params)
        case "bottle": return try await lifecycleCall(method, params: params)
        case "metadata": return try await metadataService.call(method, params: params, workspace: workspace)
        case "gameConfig": return try await gameConfigCall(method, params: params)
        case "native": return try nativeEngines.call(method, params: params)
        default:
            if let result = try await scopedCall(scope, method: method, params: params) {
                return result
            }
            return try await nativeCall(method, params: params)
        }
    }

    public func shutdown(applyExitPolicy: Bool = false) async {
        guard !closed else { return }
        closed = true
        portraitRepair?.cancel()
        portraitRepair = nil
        repairStores = [:]
        runtime?.stopTracking()
        await capture.stop()
        await translation.shutdown()
        await jobs.shutdown()
        await native?.shutdown(applyExitPolicy: applyExitPolicy)
    }
}

// MARK: - Method dispatch

extension ApplicationService {
    private func scopedCall(
        _ scope: Substring,
        method: String,
        params: [String: JSONValue]
    ) async throws -> JSONValue? {
        switch scope {
        case "preferences": return try await preferencesCall(method, params: params)
        case "jobs": return try await jobsCall(method, params: params)
        case "entry": return try await entryCall(method, params: params)
        case "configuration": return try await configurationCall(method, params: params)
        case "programs": return try await programCall(method, params: params)
        case "environment": return try await environmentCall(method, params: params)
        case "processes": return try await processesCall(method, params: params)
        case "translation":
            if method == "translation.capture.hud/show" || method == "translation.capture.hud/hide"
                || method == "translation.capture.hud/localize" {
                return try await nativeCall(method, params: params)
            }
            if ApplicationCaptureService.methods.contains(method) {
                let scopedParams = method == "translation.cache.clear"
                    ? resolveCacheScope(in: params)
                    : params
                return try await capture.call(method, params: scopedParams, workspace: workspace)
            }
            if ApplicationTranslationService.methods.contains(method) {
                let scopedParams = method == "translation.cache/list"
                    ? resolveCacheScope(in: params)
                    : params
                let result = try await translation.call(method, params: scopedParams)
                if [
                    "translation.providers/save",
                    "translation.providers/delete",
                    "translation.settings/save",
                    "translation.credential.set",
                    "translation.credential.delete"
                ].contains(method) {
                    await capture.settingsChanged()
                }
                return result
            }
            return try await nativeCall(method, params: params)
        case "system": return method == "system.info" ? ApplicationInfo.payload() : nil
        default: return nil
        }
    }

    private func resolveCacheScope(in params: [String: JSONValue]) -> [String: JSONValue] {
        var resolved = params
        if resolved["gameID"]?.string?.isEmpty != false,
           resolved["container"] != nil,
           let entryID = resolved["entryID"]?.string, !entryID.isEmpty,
           let prefix = try? workspace.resolve(params) {
            resolved["gameID"] = .string(
                LibraryStorageLayout.key(prefix.standardizedFileURL.path + "\n" + entryID)
            )
        }
        return resolved
    }

    private func runtimeCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        if method == "runtime.restoreStatus" {
            let container = try workspace.resolve(params)
            guard let runtime, let processes else {
                throw BridgeFailure("save_probe_unavailable", "runtime.restoreStatus")
            }
            let entries = try await workspace.entries(in: container)
            let target: LibraryEntry?
            if let raw = params["entryID"] {
                guard let id = raw.string, !id.isEmpty, let game = entries.first(where: { $0.id == id }) else {
                    throw BridgeFailure("unknown_entry", "Save target no longer exists in the requested container")
                }
                target = game
            } else {
                target = nil
            }
            let paths: [URL]
            if let raw = params["savePaths"] {
                guard case let .array(values) = raw, values.count <= 64 else {
                    throw BridgeFailure("invalid_params", "Invalid save locations")
                }
                paths = try values.map { value in
                    guard let path = value.string, path.hasPrefix("/"), !path.contains("\0") else {
                        throw BridgeFailure("invalid_params", "Invalid save location")
                    }
                    return URL(fileURLWithPath: path)
                }
            } else { paths = [] }
            let independent = target.map { game in
                SaveLaunchLease.independentTargets(paths, game: game, entries: entries, container: container)
            } ?? false
            func checkTracked() throws {
                if jobs.hasSaveOperation(in: container) {
                    if target == nil { throw BridgeFailure("container_busy", container.lastPathComponent) }
                    throw BridgeFailure("save_scope_busy", container.lastPathComponent)
                }
                if let name = runtime.blockingRestoreEntry(in: container, target: independent ? target : nil) {
                    if target == nil { throw BridgeFailure("container_busy", name) }
                    throw BridgeFailure("save_scope_busy", name)
                }
            }
            try checkTracked()
            try await SaveLaunchLease.checkNativeBackends(
                entries: entries, container: container, targetEntryID: target?.id, independent: independent, targets: paths
            )
            // Wine's server and prefix-level jobs/launch leases remain shared resources.
            // Never start Wine merely to enumerate guest processes during a restore.
            do {
                try await processes.confirmStoppedForRestore(in: container)
            } catch let failure as BridgeFailure where failure.code == "container_busy" {
                if target == nil { throw failure }
                throw BridgeFailure("save_scope_busy", "Wine · " + container.lastPathComponent)
            }
            try checkTracked()
            var status: [String: JSONValue] = [
                "stopped": .bool(true), "container": .string(container.resolvingSymlinksInPath().path)
            ]
            if let target { status["entryID"] = .string(target.id) }
            return .object(status)
        }
        if let runtime {
            let result = try await runtime.call(method, params: params, workspace: workspace)
            if method == "runtime.launch",
               result.object?["accepted"]?.bool == true,
               result.object?["interactionRequired"]?.bool != true {
                await triggerCaptureHUDOnLaunchIfEnabled(params: params)
            }
            return result
        }
        return try await nativeCall(method, params: params)
    }

    private func triggerCaptureHUDOnLaunchIfEnabled(params: [String: JSONValue]) async {
        guard let native,
              let containerURL = try? workspace.resolve(params),
              let entry = try? await workspace.entry(params)
        else { return }
        let preset = await capture.preset(container: containerURL, entryID: entry.id) ?? CapturePreset()
        let visibility = (try? LibraryVisibility.load(bottleURL: containerURL)) ?? LibraryVisibility()
        guard let record = try? EntryRecord(entry, visibility: visibility) else { return }
        let overrideURL = params["executable"]?.string.map { URL(fileURLWithPath: $0) }
        let incompatibleBackend = runtime?.nativeBackendName(for: entry, executableURL: overrideURL)
        // Always record the launched game context so the global translation HUD
        // hotkey (Option+Shift+T) can summon and enable translation on the fly
        // for Wine games, or display an incompatibility notice for non-Wine backends.
        native.noteLaunchedEntry(
            container: containerURL,
            entry: record,
            preset: preset,
            incompatibleBackendName: incompatibleBackend
        )
        if incompatibleBackend == nil, preset.translationEnabled, preset.promptAttachOnLaunch {
            native.presentCaptureHUDOnLaunch(container: containerURL, entry: record, preset: preset)
        }
    }

    private func processesCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        if let processes { return try await processes.call(method, params: params, workspace: workspace) }
        return try await nativeCall(method, params: params)
    }

    private func bridgeCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "bridge.describe":
            return describe()
        case "bridge.shutdown":
            if params["forAppUpdate"] == .bool(true) {
                guard try preferences?.call("preferences.read", params: [:]).object?["offlineMode"] == .bool(false)
                else { throw BridgeFailure("offline", "App updates are disabled in offline mode") }
                if jobs.isInstallingWine || jobs.isRunningProgram || runtime?.hasBusyContainers == true {
                    throw BridgeFailure("busy", "A Wine program or setup is still running", retryable: true)
                }
            }
            let applyPolicy = params["applyExitPolicy"] == nil ? false : try params.flag("applyExitPolicy")
            try await native?.prepareShutdown(applyExitPolicy: applyPolicy)
            await shutdown(applyExitPolicy: applyPolicy)
            return .object(["accepted": .bool(true)])
        default:
            return try await nativeCall(method, params: params)
        }
    }

    private func describe() -> JSONValue {
        var extraMethods = native?.methods ?? []
        extraMethods += ApplicationTranslationService.methods
        extraMethods += preferences == nil ? [] : PreferencesService.methods
        extraMethods += runtime == nil ? [] : RuntimeService.methods
        extraMethods += portableLifecycleMethods + portableDiagnosticsMethods
        extraMethods += portableLifecycleMethods.isEmpty ? [] : [
            "workspace.recover", "workspace.discover", "workspace.import"
        ]
        var extraCapabilities = native?.capabilities ?? []
        extraCapabilities += ApplicationTranslationService.capabilities
        extraCapabilities += runtime == nil ? [] : RuntimeService.capabilities
        extraCapabilities += portableLifecycleMethods.isEmpty ? [] : ["bottle.lifecycle.file"]
        extraCapabilities += portableDiagnosticsMethods.isEmpty ? [] : ["bottle.diagnostics.file"]
        return .object([
            "protocolVersion": .integer(1),
            "platform": .string(Self.platform),
            "methods": .array(Array(Set(Self.methods + extraMethods)).sorted().map(JSONValue.string)),
            "capabilities": .array(Array(Set([
                "workspace.read",
                "library.read",
                "folders.edit",
                "configuration.file",
                "programs.edit",
                "programs.settings",
                "metadata.edit",
                "gameConfig.read",
                "activity.rating",
                "visibility.edit",
                "tags.edit",
                "launchOptions.edit"
            ] + extraCapabilities)).sorted().map(JSONValue.string)),
            "registry": .string(workspace.registry.path),
            "dateUnit": .string("unix_seconds"),
            "pathFormat": .string("absolute_native"),
            "maximumFrameBytes": .integer(Int64(BridgeFramer.maximumFrameBytes))
        ])
    }

    private func jobsCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "jobs.get", "jobs.cancel": try jobs.call(method, params: params)
        default: try await nativeCall(method, params: params)
        }
    }

    private func preferencesCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "preferences.read", "preferences.set", "preferences.setMany", "preferences.schema":
            guard let preferences else { throw BridgeFailure("method_unavailable", "Preferences store is unavailable") }
            let result = try preferences.call(method, params: params)
            if method == "preferences.set" || method == "preferences.setMany" {
                try appUpdate.preferencesChanged()
                if try preferences.call("preferences.read", params: [:]).object?["offlineMode"] == .bool(true) {
                    jobs.cancelWineNetworkOperations()
                }
                await capture.settingsChanged()
            }
            return result
        default:
            return try await nativeCall(method, params: params)
        }
    }

    private func libraryCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "library.scan": return try scanLibrary(params)
        case "library.page": return try pageLibrary(params)
        case "library.entries": return try await listEntries(params)
        case "library.saveContext": return try await saveContext(params)
        case "library.tags.rename": return try renameLibraryTag(params)
        case "library.tags.delete": return try deleteLibraryTag(params)
        case "workspace.import", "workspace.discover":
            guard !portableLifecycleMethods.isEmpty else { return try await nativeCall(method, params: params) }
            if method == "workspace.import" {
                return try await ContainerLifecycleService.detached { [workspace] in
                    try ContainerImportService.register(params, workspace: workspace)
                }
            }
            let location = try preferences?.call("preferences.read", params: [:]).object?["defaultBottleLocation"]?
                .string
            let roots = try params["path"].map { _ in try [params.path("path")] }
                ?? [workspace.registry.deletingLastPathComponent().appendingPathComponent("Bottles")]
                + (location.map { [URL(fileURLWithPath: $0)] } ?? [])
            return try await ContainerLifecycleService.detached { [workspace] in
                try ContainerImportService.discover(roots: roots, workspace: workspace)
            }
        case "workspace.recover":
            guard !portableLifecycleMethods.isEmpty else { return try await nativeCall(method, params: params) }
            return try lifecycleService.recover(workspace: workspace)
        case "workspace.containers":
            if !portableLifecycleMethods.isEmpty { try ContainerJournal.requireClear(workspace.registry) }
            return try .encoded(workspace.catalogue())
        default: return try await nativeCall(method, params: params)
        }
    }

    private func scanLibrary(_ params: [String: JSONValue]) throws -> JSONValue {
        let container = try workspace.resolve(params)
        return try jobs.start(name: "library.scan", guarding: container) { [self] progress in
            progress(.object(["stage": .string("scanning")]))
            let workspace = workspace
            let scan = Task.detached {
                let visibility = try LibraryVisibility.load(bottleURL: container)
                let libraryTags = try LibraryTags.load(bottleURL: container)
                let launchOptions = try LibraryLaunchOptions.load(bottleURL: container)
                var repairs: [(URL, GameMetadata)] = []
                let records = try await workspace.entries(in: container).map { entry -> EntryRecord in
                    try Task.checkCancellation()
                    let record = try EntryRecord(
                        entry,
                        visibility: visibility,
                        libraryTags: libraryTags,
                        launchOptions: launchOptions
                    )
                    if let metadata = Self.pendingPortraitRepair(record) {
                        repairs.append((entry.metadataDirectory, metadata))
                    }
                    return record
                }
                return (records, repairs)
            }
            let (records, repairs) = try await withTaskCancellationHandler {
                try await scan.value
            } onCancel: { scan.cancel() }
            try Task.checkCancellation()
            guard records.count <= 50_000 else { throw BridgeFailure(
                "catalogue_too_large",
                "Catalogue exceeds 50000 entries"
            ) }
            let id = UUID().uuidString
            if catalogueOrder.count == 4 {
                catalogues[catalogueOrder.removeFirst()] = nil
            }
            catalogueOrder.append(id)
            catalogues[id] = records
            schedulePortraitRepair(repairs, container: container)
            return .object(["snapshotID": .string(id), "total": .integer(Int64(records.count))])
        }
    }

    private func pageLibrary(_ params: [String: JSONValue]) throws -> JSONValue {
        let id = try params.text("snapshotID")
        guard let records = catalogues[id] else { throw BridgeFailure(
            "snapshot_expired",
            "Scan again to obtain a catalogue snapshot"
        ) }
        func integer(_ key: String, default value: Int, range: ClosedRange<Int>) throws -> Int {
            guard let raw = params[key] else { return value }
            guard case let .integer(number) = raw, let result = Int(exactly: number), range.contains(result)
            else { throw BridgeFailure("invalid_params", "Invalid pagination: \(key)") }
            return result
        }
        let offset = try integer("offset", default: 0, range: 0 ... records.count)
        let limit = try integer("limit", default: 50, range: 1 ... 100)
        let end = min(records.count, offset + limit)
        return try .object([
            "entries": .encoded(Array(records[offset ..< end])),
            "total": .integer(Int64(records.count)),
            "nextOffset": end < records.count ? .integer(Int64(end)) : .null
        ])
    }

    private func listEntries(_ params: [String: JSONValue]) async throws -> JSONValue {
        let container = try workspace.resolve(params)
        let visibility = try LibraryVisibility.load(bottleURL: container)
        let libraryTags = try LibraryTags.load(bottleURL: container)
        let launchOptions = try LibraryLaunchOptions.load(bottleURL: container)
        var repairs: [(URL, GameMetadata)] = []
        let records = try await workspace.entries(in: container).map { entry -> EntryRecord in
            let record = try EntryRecord(
                entry,
                visibility: visibility,
                libraryTags: libraryTags,
                launchOptions: launchOptions
            )
            if let metadata = Self.pendingPortraitRepair(record) {
                repairs.append((entry.metadataDirectory, metadata))
            }
            return record
        }
        schedulePortraitRepair(repairs, container: container)
        return try .encoded(records)
    }

    /// A scanned entry whose stored cast still has portraits missing from the
    /// artwork cache, e.g. scraped before download retries existed.
    private nonisolated static func pendingPortraitRepair(_ record: EntryRecord) -> GameMetadata? {
        guard let metadata = record.metadata,
              let characters = metadata.characters,
              Set(characters.compactMap(\.imageURL)).count > (record.characterImages ?? [:]).count
        else { return nil }
        return metadata
    }

    /// Backfill missing portraits in the background; the next scan picks up
    /// whatever finished. Cached files are skipped, so steady-state cost is nil.
    private func schedulePortraitRepair(_ repairs: [(URL, GameMetadata)], container: URL) {
        portraitRepair?.cancel()
        guard !repairs.isEmpty else {
            portraitRepair = nil
            return
        }
        var stores: [URL: GameMetadataStore] = [:]
        for (directory, _) in repairs where stores[directory] == nil {
            if repairStores[directory] == nil {
                repairStores[directory] = GameMetadataStore(
                    directory: directory,
                    networkAccess: metadataService.networkAccess
                )
            }
            stores[directory] = repairStores[directory]
        }
        let service = metadataService
        portraitRepair = Task.detached(priority: .utility) {
            for (directory, metadata) in repairs {
                guard !Task.isCancelled else { return }
                guard let store = stores[directory], let lease = try? SaveLaunchLease(container: container) else {
                    continue
                }
                defer { withExtendedLifetime(lease) {} }
                await service.cacheCharacterImages(metadata, store: store)
            }
        }
    }

    private func entryCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "entry.rating":
            let entry = try await workspace.entry(params)
            return try .encoded(workspace.setRating(rating(params), entry: entry))
        case "entry.playStatus":
            let entry = try await workspace.entry(params)
            return try .encoded(workspace.setPlayStatus(playStatus(params), entry: entry))
        case "entry.hidden":
            let entry = try await workspace.entry(params)
            _ = try workspace.setHidden(params.flag("hidden"), entry: entry)
            return try .object(["entryID": .string(entry.id), "hidden": .bool(params.flag("hidden"))])
        case "entry.tags":
            return try await setEntryTags(params)
        case "entry.launchOptions":
            return try await setEntryLaunchOptions(params)
        default:
            return try await nativeCall(method, params: params)
        }
    }

    private func setEntryTags(_ params: [String: JSONValue]) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        guard case let .array(rawValues) = params["tags"] else {
            throw BridgeFailure("invalid_params", "Expected string array: tags")
        }
        let rawTags = try rawValues.map { value -> String in
            guard let text = value.string else {
                throw BridgeFailure("invalid_params", "Expected string array: tags")
            }
            return text
        }
        let updated = try workspace.setTags(rawTags, entry: entry)
        return .object([
            "entryID": .string(entry.id),
            "tags": .array(updated.map(JSONValue.string))
        ])
    }

    private func setEntryLaunchOptions(_ params: [String: JSONValue]) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        let multiExecutable = try params.flag("multiExecutable")
        guard case let .array(rawPaths) = params["executables"] else {
            throw BridgeFailure("invalid_params", "Expected path string array: executables")
        }
        let executables = try rawPaths.map { value -> URL in
            guard let path = value.string, !path.isEmpty, !path.contains("\0"), path.hasPrefix("/") else {
                throw BridgeFailure("invalid_params", "Expected absolute native path array: executables")
            }
            return URL(fileURLWithPath: path).standardizedFileURL
        }
        let lastPatch: ApplicationWorkspace.LastExecutablePatch = switch params["lastExecutable"] {
        case nil: .preserveIfValid
        case .null: .clear
        case .some: try .set(params.path("lastExecutable"))
        }
        let result = try workspace.setLaunchOptions(
            multiExecutable: multiExecutable,
            executables: executables,
            lastExecutable: lastPatch,
            entry: entry
        )
        return .object([
            "entryID": .string(entry.id),
            "multiExecutable": .bool(result.options.multiExecutable),
            "executables": .array(result.executables.map(JSONValue.string)),
            "lastExecutable": result.lastExecutable.map(JSONValue.string) ?? .null
        ])
    }

    private func tagTargetContainers(_ params: [String: JSONValue]) throws -> [URL] {
        if params["container"] != nil {
            return try [workspace.resolve(params)]
        }
        return try workspace.containers().filter {
            (try? $0.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
        }
    }

    private func updateLibraryTags(
        _ params: [String: JSONValue], update: (URL) throws -> Bool
    ) throws -> Int {
        let targets = try tagTargetContainers(params)
        // A global edit must secure every target before updating even the first bottle.
        let leases = try targets.map(SaveLaunchLease.init(container:))
        defer { withExtendedLifetime(leases) {} }
        var updated = 0
        for target in targets where try update(target) { updated += 1 }
        return updated
    }

    private func renameLibraryTag(_ params: [String: JSONValue]) throws -> JSONValue {
        let rawOld = try params.text("oldTag")
        let rawNew = try params.text("newTag")
        guard let oldTag = LibraryTags.normalize(rawOld),
              let newTag = LibraryTags.normalize(rawNew)
        else {
            throw BridgeFailure("invalid_params", "Expected valid non-empty tag names")
        }
        let updatedCount = try updateLibraryTags(params) { container in
            try workspace.renameTag(from: oldTag, to: newTag, in: container)
        }
        return .object([
            "updated": .integer(Int64(updatedCount)),
            "oldTag": .string(oldTag),
            "newTag": .string(newTag)
        ])
    }

    private func deleteLibraryTag(_ params: [String: JSONValue]) throws -> JSONValue {
        let rawTag = try params.text("tag")
        guard let tag = LibraryTags.normalize(rawTag) else {
            throw BridgeFailure("invalid_params", "Expected a valid non-empty tag name")
        }
        let updatedCount = try updateLibraryTags(params) { container in
            try workspace.deleteTag(tag, in: container)
        }
        return .object([
            "updated": .integer(Int64(updatedCount)),
            "tag": .string(tag)
        ])
    }

    private func rating(_ params: [String: JSONValue]) throws -> Int? {
        switch params["rating"] {
        case .null: return nil
        case let .integer(value):
            guard let rating = Int(exactly: value) else { throw BridgeFailure(
                "invalid_params",
                "Rating is out of range"
            ) }
            return rating
        default: throw BridgeFailure("invalid_params", "Expected integer or null: rating")
        }
    }

    private func playStatus(_ params: [String: JSONValue]) throws -> GamePlayStatus? {
        switch params["status"] {
        case .null: return nil
        case let .string(raw):
            guard let status = GamePlayStatus(rawValue: raw) else {
                throw BridgeFailure("invalid_params", "Invalid play status: \(raw)")
            }
            return status
        default:
            throw BridgeFailure("invalid_params", "Expected string or null: status")
        }
    }

    private func programCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        if ProgramHistoryService.methods.contains(method) {
            if native?.methods.contains(method) == true { return try await nativeCall(method, params: params) }
            return try ProgramHistoryService.call(method, params: params, workspace: workspace)
        }
        if ProgramSettingsService.methods.contains(method) {
            // The native adapter supplies the existing macOS bottle defaults.
            if native?.methods.contains(method) == true { return try await nativeCall(method, params: params) }
            return try await ProgramSettingsService.call(method, params: params, workspace: workspace)
        }
        switch method {
        case "programs.list": return try await listPrograms(params)
        case "programs.pin":
            let file = try configuration(params, containerOnly: true)
            try await file.setPinned(
                params.flag("pinned"),
                executable: params.path("executable"),
                name: params.text("name"),
                client: params["client"]?.bool
            )
            return try await call("programs.list", params: params)
        case "programs.block":
            let file = try configuration(params, containerOnly: true)
            try await file.setBlocked(params.flag("blocked"), executable: params.path("executable"))
            return try await call("programs.list", params: params)
        default:
            return try await nativeCall(method, params: params)
        }
    }

    private func listPrograms(_ params: [String: JSONValue]) async throws -> JSONValue {
        let container = try workspace.resolve(params)
        let programs = try await configuration(params, containerOnly: true).programs(in: container)
        return .array(programs.map { .object([
            "path": .string($0.url.path),
            "name": .string($0.name),
            "pinned": .bool($0.pinned),
            "blocked": .bool($0.blocked),
            "available": .bool($0.available),
            "client": .bool($0.client)
        ]) })
    }

    private func environmentCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "environment.read": return try await .object(configuration(params).strings(at: "environment")
                .mapValues(JSONValue.string))
        case "environment.set":
            let key = try params.text("key")
            let value: String?
            switch params["value"] {
            case .null: value = nil
            case let .string(text): value = text
            default: throw BridgeFailure("invalid_params", "Expected string or null: value")
            }
            try await configuration(params).setEnvironmentVariable(key, value: value)
            return try await call("environment.read", params: params)
        default:
            return try await nativeCall(method, params: params)
        }
    }

    func nativeCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        guard let native, native.methods.contains(method) else { throw BridgeFailure(
            "method_unavailable",
            "Method is unavailable: \(method)"
        ) }
        return try await native.call(method, params: params, workspace: workspace)
    }

    func configuration(_ params: [String: JSONValue], containerOnly: Bool = false) throws -> ConfigurationFile {
        let container = try workspace.resolve(params)
        if !containerOnly, params["executable"] != nil {
            let executable = try params.path("executable")
            let locations = ProgramStorageLayout.locations(for: executable, containerURL: container)
            return ConfigurationFile(url: locations.identity, locking: HostFileLock(), fallbackURL: locations.legacy)
        }
        return ConfigurationFile(url: container.appendingPathComponent("Metadata.plist"), locking: HostFileLock())
    }

    private static var platform: String {
        #if os(macOS)
        "macos"
        #elseif os(Linux)
        "linux"
        #else
        "unsupported"
        #endif
    }
}
