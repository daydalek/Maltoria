//
//  WinetricksService+Install.swift
//  Whisky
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

import Darwin
import Foundation
import os

private let logger = Logger(subsystem: Bundle.whiskyBundleIdentifier, category: "WinetricksInstall")

/// Progress events emitted during a headless winetricks verb installation.
public enum WinetricksInstallProgress: Sendable {
    /// The installation is being prepared (environment setup).
    case preparing
    /// A line of output from the winetricks process.
    case output(String)
    /// The installation completed with the given exit code.
    case completed(exitCode: Int32)
    /// The installation failed with an error message.
    case failed(String)
}

// MARK: - Headless Verb Installation

public extension WinetricksService {
    /// Installs a single winetricks verb headlessly via Process.
    ///
    /// Runs the verb installation as a child process (not via Terminal AppleScript),
    /// streaming stdout and stderr lines as ``WinetricksInstallProgress/output(_:)``
    /// events. This keeps volume access attributed to Whisky rather than Terminal.
    ///
    /// After successful completion, the ``WinetricksVerbCache`` is refreshed
    /// by calling ``loadInstalledVerbs(for:)``.
    ///
    /// - Parameters:
    ///   - verb: The winetricks verb name to install (e.g. "vcrun2019").
    ///   - bottle: The bottle whose prefix to install into.
    ///   - timeout: Maximum time in seconds before the process is terminated.
    ///     Defaults to 600 seconds (10 minutes).
    /// - Returns: An ``AsyncStream`` of progress events.
    static func installVerb(
        _ verb: String,
        for bottle: Bottle,
        timeout: TimeInterval = 600
    ) -> AsyncStream<WinetricksInstallProgress> {
        AsyncStream(bufferingPolicy: .bufferingNewest(512)) { continuation in
            let task = Task {
                await executeVerbInstall(verb, for: bottle, timeout: timeout, continuation: continuation)
            }
            // A consumer that stops iterating (the install sheet's Cancel)
            // cancels the install rather than leaving it running headless.
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// Installs multiple winetricks verbs sequentially with per-verb progress.
    ///
    /// Verbs are installed one at a time in the order given. A failure in
    /// one verb does not prevent subsequent verbs from being attempted.
    ///
    /// - Parameters:
    ///   - verbs: The winetricks verb names to install.
    ///   - bottle: The bottle whose prefix to install into.
    /// - Returns: An ``AsyncStream`` of tuples pairing the current verb
    ///   name with its progress event.
    static func installVerbs(
        _ verbs: [String],
        for bottle: Bottle
    ) -> AsyncStream<(verb: String, progress: WinetricksInstallProgress)> {
        AsyncStream(bufferingPolicy: .bufferingNewest(512)) { continuation in
            let task = Task {
                for verb in verbs where !Task.isCancelled {
                    for await progress in installVerb(verb, for: bottle) {
                        continuation.yield((verb: verb, progress: progress))
                    }
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    // MARK: - Private Helpers

    // mfc42 shares the VC6 extractor with vcrun6. It needs unattended
    // mode for the hidden wizard, but must still verify the download.
    internal static func installArguments(verb: String) -> [String] {
        if verb.hasPrefix("vcrun") { return ["--force", "-q", verb] }
        return verb == "mfc42" ? ["-q", verb] : [verb]
    }

    private static func win32SystemFolder(_ bottleURL: URL) -> URL {
        let windows = bottleURL.appending(path: "drive_c/windows")
        let wow64 = windows.appending(path: "syswow64")
        return FileManager.default.fileExists(atPath: wow64.path) ? wow64 : windows.appending(path: "system32")
    }

    static func hasMFC42(in bottleURL: URL) -> Bool {
        let dll = win32SystemFolder(bottleURL).appending(path: "mfc42.dll")
        guard let values = try? dll.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]) else { return false }
        return values.isRegularFile == true && (values.fileSize ?? 0) > 0
    }

    private static func configureInstallProcess(
        verb: String,
        bottleURL: URL,
        resourcesURL: URL,
        engine: WineEngine
    ) -> Process {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
        let winetricksPath = resourcesURL.appending(path: "winetricks").path(percentEncoded: false)
        process.arguments = ["bash", winetricksPath] + installArguments(verb: verb)
        process.environment = winetricksEnvironment(
            bottleURL: bottleURL, resourcesURL: resourcesURL, engine: engine
        )
        return process
    }

    /// The environment every winetricks invocation runs under.
    ///
    /// `WINE` and `WINESERVER` name the selected engine's binaries by absolute
    /// path — a `wine`-only tree (no `wine64` name) works, and no lookup can
    /// fall through to a different runtime's tools. `DYLD_FALLBACK_LIBRARY_PATH`
    /// keeps the engine's own libraries ahead of the system ones, and PATH
    /// carries the engine's bin first so helper tools the script shells out
    /// to come from the same tree.
    static func winetricksEnvironment(
        bottleURL: URL, resourcesURL: URL, engine: WineEngine
    ) -> [String: String] {
        [
            "WINEPREFIX": bottleURL.path(percentEncoded: false),
            "WINE": engine.wineBinary.path(percentEncoded: false),
            "WINESERVER": engine.wineserverBinary.path(percentEncoded: false),
            "DYLD_FALLBACK_LIBRARY_PATH":
                "\(engine.libraryURL.path(percentEncoded: false)):/usr/lib",
            "PATH": [
                engine.binFolder.path(percentEncoded: false),
                resourcesURL.path(percentEncoded: false),
                "/usr/bin",
                "/bin"
            ].joined(separator: ":"),
            "HOME": NSHomeDirectory()
        ]
    }

    /// Attaches readability handlers that forward pipe output as progress events.
    private static func attachOutputHandlers(
        stdout: Pipe,
        stderr: Pipe,
        continuation: AsyncStream<WinetricksInstallProgress>.Continuation
    ) {
        for pipe in [stdout, stderr] {
            let decoder = WinetricksOutputDecoder()
            pipe.fileHandleForReading.readabilityHandler = { handle in
                let data = handle.availableData
                for line in decoder.append(data, finish: data.isEmpty) {
                    continuation.yield(.output(line))
                }
                if data.isEmpty {
                    handle.readabilityHandler = nil
                }
            }
        }
    }

    /// Executes the verb installation process with timeout and cache refresh.
    private static func executeVerbInstall(
        _ verb: String,
        for bottle: Bottle,
        timeout: TimeInterval,
        continuation: AsyncStream<WinetricksInstallProgress>.Continuation
    ) async {
        guard !NetworkSettings.isOffline else {
            continuation.yield(.failed(String(localized: "settings.offline.networkRequired")))
            continuation.finish()
            return
        }
        continuation.yield(.preparing)

        let bottleURL = await MainActor.run { bottle.url }
        guard let resourcesURL = WhiskyResources.tool("cabextract")?.deletingLastPathComponent()
        else {
            logger.warning("Could not locate cabextract resource for winetricks install")
            continuation.yield(.failed("Missing cabextract resource"))
            continuation.finish()
            return
        }

        // The whole invocation holds the prefix's shared engine lease: a
        // reselection cannot resolve underneath an install in flight, and the
        // pinned descriptor gives the process its loader, server and libs.
        let exitCode: Int32?
        do {
            exitCode = try await Wine.withEngineOperation(bottle: bottle) {
                let engine = try await Wine.engine(for: bottle)
                let invocation = WinetricksInvocation(
                    verb: verb, bottleURL: bottleURL, resourcesURL: resourcesURL,
                    engine: engine, timeout: timeout
                )
                return await runWinetricksProcess(invocation, continuation: continuation)
            }
        } catch {
            continuation.yield(.failed(error.localizedDescription))
            continuation.finish()
            return
        }
        guard let exitCode else {
            continuation.finish()
            return
        }

        if exitCode == 0, verb == "vcrun2019" || verb == "vcrun2022" {
            await MainActor.run {
                bottle.settings.vcRedistInstalled = true
            }
        }

        // Refresh the verb cache after installation
        _ = await WinetricksService.loadInstalledVerbs(for: bottle)
        continuation.finish()
    }

    /// One verb install invocation: what runs, where, and for how long.
    private struct WinetricksInvocation {
        let verb: String
        let bottleURL: URL
        let resourcesURL: URL
        let engine: WineEngine
        let timeout: TimeInterval
    }

    /// Launches the configured winetricks process, streams its output and
    /// waits for it. Returns the exit code, or `nil` after yielding the
    /// launch/timeout failure itself.
    private static func runWinetricksProcess(
        _ invocation: WinetricksInvocation,
        continuation: AsyncStream<WinetricksInstallProgress>.Continuation
    ) async -> Int32? {
        let process = configureInstallProcess(
            verb: invocation.verb, bottleURL: invocation.bottleURL,
            resourcesURL: invocation.resourcesURL, engine: invocation.engine
        )
        return await runInstaller(
            process, verb: invocation.verb, bottleURL: invocation.bottleURL,
            timeout: invocation.timeout, continuation: continuation
        )
    }

    internal static func runInstaller(
        _ process: Process, verb: String, bottleURL: URL, timeout: TimeInterval,
        continuation: AsyncStream<WinetricksInstallProgress>.Continuation
    ) async -> Int32? {
        // Keep the transcript separate from winetricks.log, which is an
        // installed-verb ledger. A second file offset lets us stream progress
        // and drain a final unterminated line without waiting for Wine children.
        let transcript = try? WinetricksTranscript(verb: verb)
        if let transcript {
            process.standardOutput = transcript.writer
            process.standardError = transcript.writer
        } else {
            let stdout = Pipe()
            let stderr = Pipe()
            process.standardOutput = stdout
            process.standardError = stderr
            attachOutputHandlers(stdout: stdout, stderr: stderr, continuation: continuation)
        }
        defer {
            (process.standardOutput as? Pipe)?.fileHandleForReading.readabilityHandler = nil
            (process.standardError as? Pipe)?.fileHandleForReading.readabilityHandler = nil
        }
        func fail(_ message: String) {
            continuation.yield(.failed(transcript?.failure(message) ?? message))
        }
        do {
            try process.run()
            logger.info("Started winetricks install for verb '\(verb)'")
        } catch {
            logger.error("Failed to launch winetricks install: \(error.localizedDescription)")
            fail(error.localizedDescription)
            return nil
        }

        let interrupted = await awaitProcessCompletion(process, timeout: timeout) {
            transcript?.drain(continuation)
        }
        transcript?.drain(continuation, finish: true)
        if let interrupted {
            fail(interrupted)
            return nil
        }
        let exitCode = process.terminationStatus
        let status = "winetricks \(verb) exit=\(exitCode)"
        logger.info("\(status)")
        if exitCode == 0, verb == "mfc42", !hasMFC42(in: bottleURL) {
            fail("\(status) · verify=mfc42.dll (ENOENT)")
            return nil
        }
        if exitCode != 0 {
            continuation.yield(.output(transcript?.failure(status) ?? status))
        } else {
            transcript?.discard()
        }
        continuation.yield(.completed(exitCode: exitCode))
        return exitCode
    }

    /// Polling keeps the cooperative executor available and bounds termination after cancellation.
    internal static func awaitProcessCompletion(
        _ process: Process, timeout: TimeInterval, poll: () -> Void = {}
    ) async -> String? {
        let deadline = Date().addingTimeInterval(max(0, timeout))
        var interruption: String?
        var killDeadline: Date?
        while process.isRunning {
            poll()
            if interruption == nil, Task.isCancelled || Date() >= deadline {
                interruption = Task.isCancelled ? "Installation cancelled" : "Installation timed out"
                process.terminate()
                killDeadline = Date().addingTimeInterval(1)
            }
            if let killDeadline, Date() >= killDeadline, process.isRunning {
                kill(process.processIdentifier, SIGKILL)
            }
            // The detached timer also yields after cancellation of the parent task.
            await Task.detached { try? await Task.sleep(for: .milliseconds(50)) }.value
        }
        return interruption
    }
}

private final class WinetricksTranscript {
    let writer: FileHandle
    private let reader: FileHandle
    private let url: URL
    private let decoder = WinetricksOutputDecoder()
    private var lastLine = ""
    private var stage = ""

    init(verb: String) throws {
        (writer, url) = try Wine.makeFileHandleWithURL()
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        reader = try FileHandle(forReadingFrom: url)
        try writer.write(contentsOf: Data("[winetricks] \(verb)\n".utf8))
    }

    func drain(_ continuation: AsyncStream<WinetricksInstallProgress>.Continuation, finish: Bool = false) {
        // Snapshot the end so continuous output cannot starve cancellation.
        let end = (try? writer.offset()) ?? 0
        while let offset = try? reader.offset(), offset < end,
              let data = try? reader.read(upToCount: Int(min(65536, end - offset))), !data.isEmpty {
            for line in decoder.append(data) { record(line, continuation) }
        }
        if finish {
            for line in decoder.append(Data(), finish: true) { record(line, continuation) }
        }
    }

    private func record(_ line: String, _ continuation: AsyncStream<WinetricksInstallProgress>.Continuation) {
        if line.hasPrefix("Executing ") || line.hasPrefix("Downloading ") {
            stage = String(line.prefix(200))
        }
        if line.contains(where: { $0 != "-" }) { lastLine = String(line.suffix(400)) }
        continuation.yield(.output(line))
    }

    func failure(_ message: String) -> String {
        try? writer.write(contentsOf: Data("\n[winetricks] \(message)\n".utf8))
        return [message, stage == lastLine ? "" : stage, lastLine, url.path]
            .filter { !$0.isEmpty }.joined(separator: " · ")
    }

    func discard() {
        try? FileManager.default.removeItem(at: url)
    }
}

/// Per-pipe incremental UTF-8 decoding preserves split scalars and bounds pending output.
final class WinetricksOutputDecoder: @unchecked Sendable {
    private let lock = NSLock()
    private var pending = Data()
    func append(_ data: Data, finish: Bool = false) -> [String] {
        lock.lock()
        defer { lock.unlock() }
        pending.append(data)
        var lines: [String] = []
        while let end = pending.firstIndex(of: 10) {
            lines.append(Self.lossyString(pending[..<end]))
            pending.removeSubrange(...end)
        }
        if pending.count > 8_192 {
            var end = pending.count
            for suffix in 0 ... 3 {
                let count = pending.count - suffix
                if String(data: pending.prefix(count), encoding: .utf8) != nil {
                    end = count
                    break
                }
            }
            lines.append(Self.lossyString(pending.prefix(end)))
            pending.removeFirst(end)
        }
        if finish, !pending.isEmpty {
            lines.append(Self.lossyString(pending))
            pending.removeAll(keepingCapacity: true)
        }
        return lines.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    /// Lossy decoding is intentional: a split multibyte scalar must not drop a line.
    private static func lossyString(_ bytes: some Collection<UInt8>) -> String {
        /* Lossy decoding is intentional. */ // swiftlint:disable:next optional_data_string_conversion
        String(decoding: bytes, as: UTF8.self)
    }
}
