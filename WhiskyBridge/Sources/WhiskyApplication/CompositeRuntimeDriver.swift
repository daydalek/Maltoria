//
//  CompositeRuntimeDriver.swift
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
#elseif os(Linux)
import Glibc
#endif

/// Composes the platform Wine `LibraryRuntimeDriver` with direct native-engine
/// execution so games configured with a user-registered native engine bypass
/// Wine while keeping runtime state, stop controls, run history and playtime.
@MainActor
public final class CompositeRuntimeDriver: LibraryRuntimeDriver {
    private struct RunningNativeProcess {
        let entry: LibraryEntry
        let process: Process
        let startedAt: Date
        let runHistory: LinuxProgramRunHistory?
        let logHandle: FileHandle?
    }

    private let wineDriver: any LibraryRuntimeDriver
    private let nativeEngines: NativeEngineStore
    private let logsDirectory: URL
    private let activity = LinuxActivityStore()
    private let channel = RuntimeEventChannel<LibraryRuntimeDriverEvent>()

    private var wineSnapshot: LibraryRuntimeDriverSnapshot
    private var runningNative: [String: RunningNativeProcess] = [:]
    private var pendingEndedIDs: Set<String> = []
    private var completedAt: [String: Date] = [:]
    private var mergedRevision: UInt64 = 0
    private var observationRevision: UInt64 = 0
    private var forwardTask: Task<Void, Never>?

    public private(set) var snapshot = LibraryRuntimeDriverSnapshot()

    public init(
        wineDriver: any LibraryRuntimeDriver,
        nativeEngines: NativeEngineStore,
        logsDirectory: URL
    ) {
        self.wineDriver = wineDriver
        self.nativeEngines = nativeEngines
        self.logsDirectory = logsDirectory
        self.wineSnapshot = wineDriver.snapshot
        rebuildSnapshot(publish: false)
        let stream = wineDriver.events()
        forwardTask = Task { [weak self] in
            for await event in stream {
                guard !Task.isCancelled, let self else { break }
                switch event {
                case let .changed(next):
                    self.wineSnapshot = next
                    self.rebuildSnapshot(publish: true)
                case let .failure(message):
                    self.channel.send(.failure(message))
                }
            }
        }
    }

    deinit {
        forwardTask?.cancel()
    }

    public func events() -> AsyncStream<LibraryRuntimeDriverEvent> {
        channel.stream(replaying: [.changed(snapshot)])
    }

    public func capabilities(for entry: LibraryEntry) -> LibraryRuntimeCapabilities {
        if resolveNativeEngineID(for: entry, executableURL: nil) != nil {
            return [.launch, .cancelLaunch, .stop]
        }
        return wineDriver.capabilities(for: entry)
    }

    public func retainContainers(_ urls: Set<URL>) {
        wineDriver.retainContainers(urls)
    }

    public func configure(entries: [LibraryEntry], containerURL: URL) async {
        await wineDriver.configure(entries: entries, containerURL: containerURL)
    }

    public func launchProgram(
        _ request: LibraryLaunchRequest,
        onStarted: @escaping @MainActor () -> Void
    ) async -> LaunchResult {
        guard let executableURL = Self.targetExecutableURL(for: request.entry, override: request.executableURL) else {
            return await wineDriver.launchProgram(request, onStarted: onStarted)
        }
        let launchSettings = ProgramSettingsService.nativeLaunchSettings(
            executable: executableURL,
            containerURL: request.entry.bottleURL
        )
        guard let engineID = launchSettings.nativeEngineID else {
            return await wineDriver.launchProgram(request, onStarted: onStarted)
        }

        let programName = request.entry.name
        guard let engine = nativeEngines.resolve(id: engineID) else {
            return .launchFailed(
                programName: programName,
                errorDescription: "The configured native engine is no longer registered. Choose another backend in Run Settings."
            )
        }
        guard engine.available else {
            return .launchFailed(
                programName: programName,
                errorDescription: engine.error ?? "The configured native engine is unavailable."
            )
        }

        let gameDirectory = request.entry.gameDirectoryURL ?? executableURL.deletingLastPathComponent()
        let dataDirectory = Self.nativeDataDirectory(
            containerURL: request.entry.bottleURL,
            engineID: engine.record.id,
            entryID: request.entry.id
        )
        let plan: NativeEngineLaunchPlan
        do {
            plan = try NativeEngineCommandBuilder.buildLaunchPlan(
                engine: engine,
                gameDirectory: gameDirectory,
                executableURL: executableURL,
                dataDirectory: dataDirectory,
                extraArguments: launchSettings.arguments,
                extraEnvironment: launchSettings.environment
            )
        } catch {
            return .launchFailed(
                programName: programName,
                errorDescription: error.localizedDescription
            )
        }

        let startedAt = Date()
        let runHistory = try? LinuxProgramRunHistory.begin(
            container: request.entry.bottleURL,
            executable: executableURL,
            logs: logsDirectory,
            at: startedAt
        )
        let logHandle: FileHandle? = runHistory.flatMap { run in
            let header = "[native-engine] \(engine.record.name)\n"
                + "[native-engine] executable: \(plan.executableURL.path)\n"
                + "[native-engine] cwd: \(plan.workingDirectoryURL.path)\n"
                + "[native-engine] args: \(plan.arguments.joined(separator: " "))\n\n"
            if let data = header.data(using: .utf8) {
                try? data.write(to: run.log, options: .atomic)
            }
            let handle = try? FileHandle(forWritingTo: run.log)
            _ = try? handle?.seekToEnd()
            return handle
        }

        let process = Process()
        process.executableURL = plan.executableURL
        process.arguments = plan.arguments
        process.currentDirectoryURL = plan.workingDirectoryURL
        process.environment = plan.environment
        if let logHandle {
            process.standardOutput = logHandle
            process.standardError = logHandle
        } else {
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
        }

        let entry = request.entry
        let entryID = entry.id
        process.terminationHandler = { [weak self] terminated in
            let exitCode = terminated.terminationStatus
            Task { @MainActor [weak self] in
                self?.handleNativeExit(entryID: entryID, exitCode: exitCode)
            }
        }

        do {
            try process.run()
        } catch {
            try? logHandle?.close()
            try? runHistory?.finish(exitCode: -1, at: Date())
            let detail = engine.quarantined
                ? "Failed to launch \(engine.record.name): \(error.localizedDescription) (file has macOS quarantine attribute)"
                : "Failed to launch \(engine.record.name): \(error.localizedDescription)"
            return .launchFailed(programName: programName, errorDescription: detail)
        }

        runningNative[entryID] = RunningNativeProcess(
            entry: entry,
            process: process,
            startedAt: startedAt,
            runHistory: runHistory,
            logHandle: logHandle
        )
        pendingEndedIDs.remove(entryID)
        onStarted()
        rebuildSnapshot(publish: true)
        return .launchedSuccessfully(programName: programName)
    }

    public func programDidStart(_ request: LibraryLaunchRequest) {
        if runningNative[request.entry.id] == nil {
            wineDriver.programDidStart(request)
        }
    }

    public func launchSteam(_ entry: LibraryEntry) {
        wineDriver.launchSteam(entry)
    }

    public func cancelSteamLaunch(_ entry: LibraryEntry) {
        wineDriver.cancelSteamLaunch(entry)
    }

    public func stop(_ entry: LibraryEntry) async {
        guard let active = runningNative[entry.id] else {
            await wineDriver.stop(entry)
            return
        }
        if active.process.isRunning {
            active.process.terminate()
            let deadline = Date().addingTimeInterval(3.0)
            while active.process.isRunning, Date() < deadline {
                try? await Task.sleep(for: .milliseconds(100))
            }
            if active.process.isRunning {
                kill(active.process.processIdentifier, SIGKILL)
            }
        }
    }

    public func stopTracking() {
        forwardTask?.cancel()
        forwardTask = nil
        for active in runningNative.values {
            if active.process.isRunning {
                active.process.terminate()
            }
            try? active.logHandle?.close()
        }
        runningNative.removeAll()
        wineDriver.stopTracking()
    }

    /// Returns the display name of the configured native engine for `entry`,
    /// or `nil` when the entry uses the default Wine backend.
    public func nativeBackendName(for entry: LibraryEntry, executableURL: URL?) -> String? {
        guard let engineID = resolveNativeEngineID(for: entry, executableURL: executableURL) else {
            return nil
        }
        return nativeEngines.resolve(id: engineID)?.record.name ?? engineID
    }

    private func resolveNativeEngineID(for entry: LibraryEntry, executableURL: URL?) -> String? {
        guard let target = Self.targetExecutableURL(for: entry, override: executableURL) else {
            return nil
        }
        return ProgramSettingsService.nativeLaunchSettings(
            executable: target,
            containerURL: entry.bottleURL
        ).nativeEngineID
    }

    private static func targetExecutableURL(for entry: LibraryEntry, override: URL?) -> URL? {
        if let override { return override }
        guard case let .program(target) = entry.launch else { return nil }
        guard entry.source == .folder else {
            return target.pathExtension.lowercased() == "exe" ? target : nil
        }
        if let library = try? FolderGameLibrary.load(bottleURL: entry.bottleURL),
           let executable = library.executable(for: target, bottleURL: entry.bottleURL),
           FileManager.default.fileExists(atPath: executable.path) {
            return executable
        }
        if let options = try? LibraryLaunchOptions.load(bottleURL: entry.bottleURL),
           let executable = options.resolvedLastExecutable(for: entry)
               ?? options.resolvedExecutables(for: entry).first {
            return executable
        }
        return nil
    }

    private static func nativeDataDirectory(containerURL: URL, engineID: String, entryID: String) -> URL {
        let sanitize: (String) -> String = { raw in
            let cleaned = raw.map { ch -> Character in
                if ch.isASCII && (ch.isLetter || ch.isNumber || ch == "-" || ch == "_" || ch == ".") {
                    return ch
                }
                return "_"
            }
            let result = String(cleaned).trimmingCharacters(in: CharacterSet(charactersIn: "."))
            return result.isEmpty ? "default" : result
        }
        return containerURL
            .appendingPathComponent("Native Engine Data", isDirectory: true)
            .appendingPathComponent(sanitize(engineID), isDirectory: true)
            .appendingPathComponent(sanitize(entryID), isDirectory: true)
    }

    private func handleNativeExit(entryID: String, exitCode: Int32) {
        guard let active = runningNative.removeValue(forKey: entryID) else { return }
        let endedAt = Date()
        try? active.logHandle?.close()
        try? active.runHistory?.finish(exitCode: exitCode, at: endedAt)
        let duration = max(0, endedAt.timeIntervalSince(active.startedAt))
        try? activity.sample(active.entry, seconds: duration, at: endedAt, completed: true)
        try? activity.release(active.entry)
        pendingEndedIDs.insert(entryID)
        completedAt[entryID] = endedAt
        rebuildSnapshot(publish: true)
    }

    private func rebuildSnapshot(publish: Bool) {
        mergedRevision &+= 1
        observationRevision &+= 1

        var merged = wineSnapshot
        merged.revision = mergedRevision

        let nativeRunning = Set(runningNative.keys)
        var obs = wineSnapshot.observation
        obs.runningEntryIDs.formUnion(nativeRunning)
        obs.endedEntryIDs.formUnion(pendingEndedIDs)
        for (id, date) in completedAt {
            obs.completedAt[id] = date
        }
        obs.revision = max(obs.revision, observationRevision)
        merged.observation = obs

        snapshot = merged
        pendingEndedIDs.removeAll()
        if publish {
            channel.send(.changed(merged))
        }
    }
}
