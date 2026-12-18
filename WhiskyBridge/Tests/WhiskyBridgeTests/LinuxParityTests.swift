//
//  LinuxParityTests.swift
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
import Testing
@testable import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore
#if os(Linux)
import Glibc
#else
import Darwin
#endif

@Test func coordinatedWineLaunchWaitsOnlyForShellAssociations() {
    let dir = URL(fileURLWithPath: "/example")
    let association = dir.appendingPathComponent("game.lnk")
    let executable = dir.appendingPathComponent("game.exe")
    #expect(LinuxWineRuntimeDriver.wineArguments(for: association) == ["start", "/unix", association.path])
    #expect(LinuxWineRuntimeDriver.wineArguments(for: association, guardingSaveRestore: true)
        == ["start", "/wait", "/unix", association.path])
    #expect(LinuxWineRuntimeDriver.wineArguments(for: executable, guardingSaveRestore: true) == [executable.path])
}

@Test func asfTimestampBaseEnvironment() {
    for mode in [nil, "auto", "first", "legacy", "unknown"] as [String?] {
        let values: [String: ConfigurationValue] = mode.map { ["asfTimestampBase": .text($0)] } ?? [:]
        let config = LinuxLaunchConfiguration.compose(
            values: values, bottleEnvironment: [:], bottleDLLOverrides: [], program: [:]
        )
        let expected = mode == "first" || mode == "legacy" ? mode : nil
        #expect(config.environment["WINE_DMO_ASF_TIMESTAMP_BASE"] == expected)
    }
    let config = LinuxLaunchConfiguration.compose(
        values: ["asfTimestampBase": .text("first")],
        bottleEnvironment: ["WINE_DMO_ASF_TIMESTAMP_BASE": "legacy"],
        bottleDLLOverrides: [], program: [:]
    )
    #expect(config.environment["WINE_DMO_ASF_TIMESTAMP_BASE"] == "legacy")
}

private struct ParityFixture {
    let root: URL
    let runtime: URL
    let bottle: URL
    let host: LinuxWineHost

    init() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("linux-parity-\(UUID())")
        runtime = root.appendingPathComponent("runtime")
        bottle = root.appendingPathComponent("Bottle")
        try FileManager.default.createDirectory(
            at: runtime.appendingPathComponent("bin"),
            withIntermediateDirectories: true
        )
        try FileManager.default.createDirectory(
            at: bottle.appendingPathComponent("drive_c/windows/system32"),
            withIntermediateDirectories: true
        )
        let loader = #"""
        printf '%s\n' "$@" >> "$WINEPREFIX/commands"
        case "$1" in
          reg)
            for file in "$WINEPREFIX"/drive_c/whisky-config-*.reg; do cp "$file" "$WINEPREFIX/imported.reg"; done
            exit "$(cat "$WINEPREFIX/reg-status" 2>/dev/null || echo 0)";;
          tasklist.exe)
            cat "$WINEPREFIX/tasklist.csv" 2>/dev/null
            exit "$(cat "$WINEPREFIX/query-status" 2>/dev/null || echo 0)";;
          taskkill.exe) exit 7;;
          winedbg)
            if [ -f "$WINEPREFIX/winedbg.txt" ]; then cat "$WINEPREFIX/winedbg.txt";
            else printf ' pid      threads  executable (all id:s are in hex)\n'; fi
            exit "$(cat "$WINEPREFIX/debug-status" 2>/dev/null || echo 0)";;
          winecfg) exit 0;;
          *) echo started > "$WINEPREFIX/program-started"; exec sleep 30;;
        esac
        """#
        let server = #"""
        printf '%s\n' "$@" >> "$WINEPREFIX/server-commands"
        case "$1" in
          -k0) exit "$(cat "$WINEPREFIX/server-status" 2>/dev/null || echo 0)";;
          -k) touch "$WINEPREFIX/killed"; exit "$(cat "$WINEPREFIX/kill-status" 2>/dev/null || echo 0)";;
          -w) exit 0;;
        esac
        """#
        for (name, contents) in [("wine", loader), ("wineserver", server)] {
            let url = runtime.appendingPathComponent("bin/" + name)
            try contents.write(to: url, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
        }
        host = try #require(LinuxWineHost(
            runtimeURL: runtime,
            environment: ["WHISKY_WINE_EMULATOR": "/bin/sh", "PATH": "/usr/bin:/bin"]
        ))
        try metadata([:])
    }

    func metadata(_ values: [String: Any], in container: URL? = nil) throws {
        let folder = container ?? bottle
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var raw = values
        raw["info"] = ["name": "Test", "pins": [], "blocklist": []]
        try PropertyListSerialization.data(fromPropertyList: raw, format: .xml, options: 0)
            .write(to: folder.appendingPathComponent("Metadata.plist"))
    }

    func write(_ file: String, _ value: String) throws {
        try value.write(to: bottle.appendingPathComponent(file), atomically: true, encoding: .utf8)
    }

    func entry(_ name: String, launcher: LauncherType? = nil) throws -> LibraryEntry {
        let exe = bottle.appendingPathComponent("drive_c/" + name)
        try Data("MZ".utf8).write(to: exe)
        return LibraryEntry(
            id: name,
            name: name,
            iconURL: nil,
            bottleURL: bottle,
            source: .pinned,
            launch: .program(exe),
            launcher: launcher
        )
    }

    func cleanup() {
        try? FileManager.default.removeItem(at: root)
    }
}

@Suite("Linux production wiring regressions") @MainActor
struct LinuxParityTests {
    @Test func onlyANormalStoppedProbeConfirmsWineIsIdle() throws {
        #expect(try LinuxWineHost.classifyProbe(.init(status: 0, output: "", timedOut: false)))
        #expect(try !LinuxWineHost.classifyProbe(.init(status: 1, output: "", timedOut: false)))
        #expect(throws: BridgeFailure.self) {
            try LinuxWineHost.classifyProbe(.init(status: 1, output: "", timedOut: false, signalled: true))
        }
        #expect(throws: BridgeFailure.self) {
            try LinuxWineHost.classifyProbe(.init(status: 1, output: "", timedOut: true))
        }
    }

    @Test func toolsConfigurationAndTranslationRespectTheSameRestoreScope() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let native = LinuxApplicationServices(host: fixture.host)
        let service = ApplicationService(workspace: .init(containers: [fixture.bottle]), native: native)
        let container: [String: JSONValue] = ["container": .string(fixture.bottle.path)]
        let tool = container.merging(["tool": .string("winecfg")]) { _, right in right }
        let config = container.merging(["field": .string("windowsVersion"), "value": .string("win11")]) { _, right in
            right
        }
        let path = fixture.bottle.appendingPathComponent("drive_c/helper.exe")
        try Data().write(to: path)

        let fd = open(fixture.bottle.path, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        try #require(fd >= 0)
        defer { close(fd) }
        try #require(flock(fd, LOCK_EX | LOCK_NB) == 0)
        for (method, params) in [("bottle.tools", tool), ("configuration.set", config)] {
            let response = await service.respond(.init(id: method, method: method, params: params))
            #expect(response.error?.code == "container_busy")
        }
        #expect(throws: BridgeFailure.self) {
            try native.launchTranslationHelper(executable: path, container: fixture.bottle, environment: [:])
        }
        #expect(!FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("commands").path))
        try #require(flock(fd, LOCK_UN) == 0)

        let updated = try await service.call("configuration.set", params: config)
        #expect(updated.object?["windowsVersion"] == .string("win11"))
        #expect(try String(
            contentsOf: fixture.bottle.appendingPathComponent("commands"), encoding: .utf8
        ).contains("winecfg\n-v\nwin11"))
        let started = try await service.call("bottle.tools", params: tool)
        #expect(started.object?["accepted"] == .bool(true))
        let helper = try native.launchTranslationHelper(executable: path, container: fixture.bottle, environment: [:])
        defer { helper.stop() }
        #expect(flock(fd, LOCK_EX | LOCK_NB) != 0)
        helper.stop()
        await service.shutdown()

        for _ in 0 ..< 100 {
            if flock(fd, LOCK_EX | LOCK_NB) == 0 { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        Issue.record("The finished helper must release the shared lease")
    }

    @Test func winetricksJobRunsNormallyOnceRestoreCompletes() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let script = fixture.runtime.appendingPathComponent("bin/winetricks")
        try "#!/bin/sh\nprintf '%s\\n' corefonts >> \"$WINEPREFIX/winetricks.log\"\n"
            .write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)
        let jobs = BridgeJobStore()
        let store = LinuxWineEngineStore(
            registryURL: fixture.root.appendingPathComponent("engines.json"),
            managedProvider: { .init(runtimeURL: fixture.runtime, defaultPath: fixture.runtime) },
            environmentProvider: { ["WHISKY_WINE_EMULATOR": "/bin/sh", "PATH": "/usr/bin:/bin"] }
        )
        let native = LinuxApplicationServices(searchPaths: [], jobs: jobs, engineStore: store, host: fixture.host)
        let service = ApplicationService(workspace: .init(containers: [fixture.bottle]), native: native, jobs: jobs)
        let params: [String: JSONValue] = [
            "container": .string(fixture.bottle.path), "verbs": .array([.string("corefonts")])
        ]
        let marker = fixture.bottle.appendingPathComponent(".maltoria-restore-pending")
        try Data().write(to: marker)
        let blocked = await service.respond(.init(id: "blocked", method: "winetricks.install", params: params))
        #expect(blocked.error?.code == "recovery_pending")
        // A refused admission must return the engine lease before the next request.
        try store.acquireExclusiveLease(for: LinuxWineEngine.managedID).release()
        try FileManager.default.removeItem(at: marker)
        let started = try await service.call("winetricks.install", params: params)
        let id = try #require(started.object?["jobID"]?.string)
        for _ in 0 ..< 100 {
            let state = try await service.call("jobs.get", params: ["jobID": .string(id)])
            if let status = state.object?["status"]?.string,
               ["completed", "failed", "cancelled"].contains(status) {
                #expect(status == "completed")
                #expect(try String(
                    contentsOf: fixture.bottle.appendingPathComponent("winetricks.log"), encoding: .utf8
                ).contains("corefonts"))
                return
            }
            try await Task.sleep(for: .milliseconds(10))
        }
        Issue.record("Winetricks did not finish")
    }

    @Test func desktopConfigurationFailurePreservesStoredValue() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        try fixture.write("reg-status", "7")
        let service = ApplicationService(
            workspace: .init(containers: [fixture.bottle]),
            native: LinuxApplicationServices(host: fixture.host)
        )
        await #expect(throws: BridgeFailure.self) {
            try await service.call("configuration.set", params: [
                "container": .string(fixture.bottle.path),
                "field": .string("virtualDesktopEnabled"),
                "value": .bool(true)
            ])
        }
        let contents = try Data(contentsOf: fixture.bottle.appendingPathComponent("imported.reg"))
        #expect(contents.prefix(2) == Data([0xFF, 0xFE]))
        #expect(String(data: contents, encoding: .utf16LittleEndian)?.contains("1920x1080") == true)
        let metadata = try ProgramSettingsService.load(fixture.bottle.appendingPathComponent("Metadata.plist"))
        #expect(metadata["displayConfig"] == nil)
        await service.shutdown()
    }

    @Test func registryPreparationRetriesFailureAndUsesNativeAudioGPUValues() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        try fixture.metadata([
            "audioConfig": ["latencyPreset": "lowLatency"],
            "launcherConfig": ["compatibilityMode": true, "gpuSpoofing": true, "gpuVendor": "NVIDIA"]
        ])
        try fixture.write("reg-status", "9")
        await #expect(throws: BridgeFailure.self) { try await LinuxWineConfiguration.prepare(
            container: fixture.bottle,
            host: fixture.host
        ) }
        #expect(!FileManager.default
            .fileExists(atPath: fixture.bottle.appendingPathComponent(".whisky-linux-launch-registry.json").path))
        try fixture.write("reg-status", "0")
        try await LinuxWineConfiguration.prepare(container: fixture.bottle, host: fixture.host)
        let text = try String(
            contentsOf: fixture.bottle.appendingPathComponent("imported.reg"),
            encoding: .utf16LittleEndian
        )
        #expect(text.contains("\"HelBuflen\"=\"512\""))
        #expect(text.contains("dword:000010de"))
        #expect(text.contains("dword:00002684"))
    }

    @Test func programVirtualDesktopChangesExecutableArguments() throws {
        let config = LinuxLaunchConfiguration.compose(
            values: [:],
            bottleEnvironment: [:],
            bottleDLLOverrides: [],
            program: [
                "arguments": "--flag \"two words\"", "overrides": [
                    "virtualDesktopEnabled": true,
                    "resolutionPreset": "custom",
                    "customResolutionWidth": 1_366,
                    "customResolutionHeight": 768
                ]
            ]
        )
        let args = config.wineArguments(for: URL(fileURLWithPath: "/tmp/My Game/play.exe"))
        #expect(args.first == "explorer")
        #expect(args[1].hasSuffix(",1366x768"))
        #expect(args.suffix(3) == ["/tmp/My Game/play.exe", "--flag", "two words"])
        #expect(throws: BridgeFailure.self) {
            try LinuxWineConfiguration.virtualDesktop([
                "virtualDesktopEnabled": .boolean(true),
                "resolutionPreset": .text("matchDisplay")
            ])
        }
    }

    @Test func processFailuresPropagate() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let processes = LinuxWineProcessHost(host: fixture.host)
        await #expect(throws: BridgeFailure.self) { try await processes.terminateProcess(
            in: fixture.bottle,
            pid: 42,
            force: false
        ) }
        try fixture.write("kill-status", "8")
        await #expect(throws: BridgeFailure.self) { try await processes.terminateAllProcesses(in: fixture.bottle) }
        try fixture.write("query-status", "7")
        await #expect(throws: BridgeFailure.self) { try await processes.listProcesses(in: fixture.bottle) }
    }

    @Test func wineDebuggerParserHandlesNamesAndRejectsInvalidOutput() throws {
        let header = " pid      threads  executable (all id:s are in hex)\n"
        let records = try LinuxWineProcessHost.parseWineDebug(header + """
         00000038 13 'services.exe'
         0000004c 4 \\_ 'explorer.exe'
         000000e4 1 \\_ '雪国 Bob's game.exe'
        =0000011c 1 \\_ 'winedbg.exe'
        """)
        #expect(records.map(\.pid) == [56, 76, 228])
        #expect(records.map(\.kind) == ["service", "system", "app"])
        #expect(records.last?.name == "雪国 Bob's game.exe")
        #expect(try LinuxWineProcessHost.parseWineDebug(header).isEmpty)
        for invalid in ["", "not a process list", header + "invalid row", header + "000000e4 1 'unterminated"] {
            #expect(throws: BridgeFailure.self) { try LinuxWineProcessHost.parseWineDebug(invalid) }
        }
    }

    @Test func stubbedTasklistFallsBackToDebuggerForRuntimeLifecycle() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let game = try fixture.entry("game.exe")
        let header = " pid      threads  executable (all id:s are in hex)\n"
        try fixture.write("winedbg.txt", header + " 000000e4 1 'game.exe'\n")
        let driver = LinuxWineRuntimeDriver(
            host: fixture.host,
            logDirectory: fixture.root.appendingPathComponent("logs")
        )
        await driver.configure(entries: [game], containerURL: fixture.bottle)
        driver.stopTracking()
        await driver.poll()
        #expect(driver.snapshot.observation.runningEntryIDs == [game.id])
        try fixture.write("winedbg.txt", header)
        await driver.poll()
        #expect(driver.snapshot.observation.runningEntryIDs.isEmpty)
        #expect(driver.snapshot.observation.endedEntryIDs.contains(game.id))
        let processes = LinuxWineProcessHost(host: fixture.host)
        try fixture.write("winedbg.txt", "invalid output")
        await #expect(throws: BridgeFailure.self) { try await processes.listProcesses(in: fixture.bottle) }
        try fixture.write("debug-status", "7")
        await #expect(throws: BridgeFailure.self) { try await processes.listProcesses(in: fixture.bottle) }
    }

    @Test func runningStateMatchesEachGameAndHistoryPersists() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let gameA = try fixture.entry("a.exe"), gameB = try fixture.entry("b.exe")
        let driver = LinuxWineRuntimeDriver(
            host: fixture.host,
            logDirectory: fixture.root.appendingPathComponent("logs")
        )
        try fixture.write("tasklist.csv", "\"b.exe\",\"42\",\"Console\",\"1\",\"100 K\"\n")
        await driver.configure(entries: [gameA, gameB], containerURL: fixture.bottle)
        driver.stopTracking()
        await driver.poll()
        #expect(driver.snapshot.observation.runningEntryIDs == [gameB.id])
        #expect(driver.capabilities(for: gameA).contains(.stop))
        try fixture.write("tasklist.csv", "")
        await driver.poll()
        #expect(driver.snapshot.observation.runningEntryIDs.isEmpty)
        let activity = try JSONDecoder().decode(
            GameActivity.self,
            from: Data(contentsOf: LibraryStorageLayout.activity(for: gameB))
        )
        #expect(activity.lastSessionEndedAt != nil)
        #expect(activity.owner == nil)
        let executable = fixture.bottle.appendingPathComponent("drive_c/a.exe")
        let run = try LinuxProgramRunHistory.begin(
            container: fixture.bottle,
            executable: executable,
            logs: fixture.root.appendingPathComponent("logs")
        )
        try run.finish(exitCode: 23)
        let payload = try ProgramHistoryService.call(
            "programs.history.read",
            params: [
                "container": .string(fixture.bottle.path),
                "executable": .string(executable
                    .path)
            ],
            workspace: .init(containers: [fixture.bottle])
        )
        #expect(payload.object?["entries"]?.array?.first?.object?["exitCode"] == .integer(23))
        driver.stopTracking()
    }

    @Test func cancellationLeavesNoRunningStateOrBottleWideKill() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let entry = try fixture.entry("sleep.exe")
        let driver = LinuxWineRuntimeDriver(
            host: fixture.host,
            logDirectory: fixture.root.appendingPathComponent("logs")
        )
        let task = Task { await driver.launchProgram(.init(entry: entry), onStarted: {}) }
        for _ in 0 ..< 100 {
            if FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("program-started").path) {
                break
            }
            try await Task.sleep(for: .milliseconds(20))
        }
        task.cancel()
        let result = await task.value
        #expect(result.errorDescription != nil)
        #expect(driver.snapshot.observation.runningEntryIDs.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("killed").path))
        driver.stopTracking()
    }

    @Test func appUpdateShutdownWaitsForDirectProgramRunBeforeApplyingExitPolicy() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        _ = try fixture.entry("sleep.exe")
        let executable = fixture.bottle.appendingPathComponent("drive_c/sleep.exe")
        let preferences = PreferencesService(
            fileURL: fixture.root.appendingPathComponent("prefs.plist"),
            defaultBottleDirectory: fixture.root
        )
        let jobs = BridgeJobStore()
        let native = LinuxApplicationServices(
            preferences: preferences,
            jobs: jobs,
            shutdownContainers: { [fixture.bottle] },
            host: fixture.host
        )
        let service = ApplicationService(
            workspace: .init(containers: [fixture.bottle]), native: native, preferences: preferences, jobs: jobs
        )
        let started = try await service.call("programs.run", params: [
            "container": .string(fixture.bottle.path), "executable": .string(executable.path)
        ])
        let job = try #require(started.object?["jobID"]?.string)
        let marker = fixture.bottle.appendingPathComponent("program-started").path
        for _ in 0 ..< 100 where !FileManager.default.fileExists(atPath: marker) {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(FileManager.default.fileExists(atPath: marker))
        let quit = BridgeRequest(
            id: "quit",
            method: "bridge.shutdown",
            params: ["forAppUpdate": .bool(true), "applyExitPolicy": .bool(true)]
        )
        let blocked = await service.respond(quit)
        #expect(blocked.error?.code == "busy")
        #expect(blocked.error?.retryable == true)
        #expect(jobs.isActive(job))
        #expect(!FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("killed").path))
        _ = try jobs.call("jobs.cancel", params: ["jobID": .string(job)])
        await jobs.shutdown()
        let accepted = await service.respond(quit)
        #expect(accepted.result?.object?["accepted"] == .bool(true))
    }

    @Test func exitPolicyHonorsGlobalAndPerBottleSettingsAndReportsFailures() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let never = fixture.root.appendingPathComponent("Never")
        let inherited = fixture.root.appendingPathComponent("Inherited")
        try fixture.metadata(["cleanupConfig": ["killOnQuit": "always"]])
        try fixture.metadata(["cleanupConfig": ["killOnQuit": "never"]], in: never)
        try fixture.metadata([:], in: inherited)
        let preferences = PreferencesService(
            fileURL: fixture.root.appendingPathComponent("prefs.plist"),
            defaultBottleDirectory: fixture.root
        )
        _ = try preferences.call("preferences.set", params: ["key": .string("killOnTerminate"), "value": .bool(false)])
        let native = LinuxApplicationServices(
            preferences: preferences,
            shutdownContainers: { [fixture.bottle, never, inherited] },
            host: fixture.host
        )
        try await native.prepareShutdown(applyExitPolicy: false)
        #expect(!FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("killed").path))
        try await native.prepareShutdown(applyExitPolicy: true)
        #expect(FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("killed").path))
        #expect(!FileManager.default.fileExists(atPath: never.appendingPathComponent("killed").path))
        #expect(!FileManager.default.fileExists(atPath: inherited.appendingPathComponent("killed").path))
        _ = try preferences.call("preferences.set", params: ["key": .string("killOnTerminate"), "value": .bool(true)])
        try await native.prepareShutdown(applyExitPolicy: true)
        #expect(FileManager.default.fileExists(atPath: inherited.appendingPathComponent("killed").path))
        try fixture.write("kill-status", "6")
        let service = ApplicationService(workspace: .init(containers: [fixture.bottle]), native: native)
        let response = await service.respond(.init(
            id: "quit",
            method: "bridge.shutdown",
            params: ["applyExitPolicy": .bool(true)]
        ))
        #expect(response.error != nil)
        #expect(await service.respond(.init(id: "retry", method: "bridge.describe")).error == nil)
        await service.shutdown()
    }

    @Test func activityPreservesRatingsAndSkipsLaunchers() throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let entry = try fixture.entry("game.exe")
        let workspace = ApplicationWorkspace(containers: [fixture.bottle])
        _ = try workspace.setRating(8, entry: entry)
        let store = LinuxActivityStore()
        let date = Date()
        try store.sample(entry, seconds: 4, at: date)
        try store.sample(entry, seconds: 0, at: date.addingTimeInterval(1), completed: true)
        let result = try JSONDecoder().decode(
            GameActivity.self,
            from: Data(contentsOf: LibraryStorageLayout.activity(for: entry))
        )
        #expect(result.rating == 8)
        #expect(result.playTime == 4)
        #expect(result.lastSessionEndedAt == date.addingTimeInterval(1))
        let launcher = try fixture.entry("steam.exe", launcher: .steam)
        try store.sample(launcher, seconds: 10, at: date)
        #expect(!FileManager.default.fileExists(atPath: LibraryStorageLayout.activity(for: launcher).path))
    }

    @Test func alreadyCancelledWineCommandNeverSpawns() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let task = Task {
            try await fixture.host.run(fixture.host.loader, arguments: ["sleep.exe"], prefix: fixture.bottle)
        }
        task.cancel()
        await #expect(throws: (any Error).self) { try await task.value }
        #expect(!FileManager.default.fileExists(atPath: fixture.bottle.appendingPathComponent("program-started").path))
    }

    @Test func selectingDXVKRequiresInstalledNativeComponents() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        try fixture.metadata(["graphicsConfig": ["backend": "dxvk"]])
        await #expect(throws: BridgeFailure.self) {
            try await LinuxLaunchConfiguration.load(container: fixture.bottle, executable: nil)
        }
        for directory in ["system32", "syswow64"] {
            let root = fixture.bottle.appendingPathComponent("drive_c/windows/" + directory)
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            for name in ["d3d11.dll", "dxgi.dll"] {
                try Data("MZ-DXVK-fixture".utf8).write(to: root.appendingPathComponent(name))
            }
        }
        let config = try await LinuxLaunchConfiguration.load(container: fixture.bottle, executable: nil)
        #expect(config.environment["WINEDLLOVERRIDES"]?.contains("d3d11=n,b") == true)
    }

    /// A 32-bit prefix carries no `syswow64`; requiring it would fail a valid
    /// DXVK install. `system32` remains mandatory: a prefix without it is
    /// malformed and still has to report the missing component.
    @Test func dxvkValidationToleratesPure32BitPrefixes() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        try fixture.metadata(["graphicsConfig": ["backend": "dxvk"]])
        await #expect(throws: BridgeFailure.self) {
            try await LinuxLaunchConfiguration.load(container: fixture.bottle, executable: nil)
        }
        // The fixture prefix only has system32 — a pure 32-bit layout.
        let system32 = fixture.bottle.appendingPathComponent("drive_c/windows/system32")
        for name in ["d3d11.dll", "dxgi.dll"] {
            try Data("MZ-DXVK-fixture".utf8).write(to: system32.appendingPathComponent(name))
        }
        #expect(!FileManager.default.fileExists(
            atPath: fixture.bottle.appendingPathComponent("drive_c/windows/syswow64").path
        ))
        let config = try await LinuxLaunchConfiguration.load(container: fixture.bottle, executable: nil)
        #expect(config.environment["WINEDLLOVERRIDES"]?.contains("d3d11=n,b") == true)
    }

    /// DXVK_CONFIG_FILE must reach the PE-side config loader through the Z:
    /// drive mapping; a bare POSIX path cannot be opened by Win32 calls.
    @Test func dxvkConfExportsWindowsDrivePath() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        try Data("dxvk.enableAsync = True\n".utf8)
            .write(to: fixture.bottle.appendingPathComponent("dxvk.conf"))
        let config = try await LinuxLaunchConfiguration.load(container: fixture.bottle, executable: nil)
        #expect(config.environment["DXVK_CONFIG_FILE"] ==
            "Z:\(fixture.bottle.appendingPathComponent("dxvk.conf").path)")
    }

    @Test func hikariFieldClientLaunchGetsElectronSwitches() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let client = fixture.bottle.appendingPathComponent(
            "drive_c/Program Files/HIKARI FIELD CLIENT/HIKARI FIELD CLIENT.exe"
        )
        try FileManager.default.createDirectory(
            at: client.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try Data("MZ".utf8).write(to: client)

        let config = try await LinuxLaunchConfiguration.load(container: fixture.bottle, executable: client)

        #expect(config.arguments.suffix(3) == ["--no-sandbox", "--in-process-gpu", "--disable-gpu-sandbox"])
    }

    /// `bottle.cleanCache` deletes shader caches inside the container without
    /// touching files outside it or non-cache files inside it.
    @Test func cleanCacheIsScopedToTheContainer() async throws {
        let fixture = try ParityFixture()
        defer { fixture.cleanup() }
        let cache = fixture.bottle.appendingPathComponent("drive_c/game.dxvk-cache")
        try Data("cache".utf8).write(to: cache)
        let keep = fixture.bottle.appendingPathComponent("drive_c/game.exe")
        try Data("MZ".utf8).write(to: keep)
        let foreign = fixture.root.appendingPathComponent("other.dxvk-cache")
        try Data("cache".utf8).write(to: foreign)
        let service = LinuxApplicationServices()
        let workspace = ApplicationWorkspace(containers: [fixture.bottle])
        let reply = try await service.call(
            "bottle.cleanCache",
            params: ["container": .string(fixture.bottle.path)],
            workspace: workspace
        )
        #expect(reply.object?["removedCount"] == .integer(1))
        #expect(!FileManager.default.fileExists(atPath: cache.path))
        #expect(FileManager.default.fileExists(atPath: keep.path))
        #expect(FileManager.default.fileExists(atPath: foreign.path))
    }

    @Test func linuxSchemaOnlyOffersImplementedOptions() throws {
        let fields = ContainerConfiguration.fields(for: .linux)
        for id in ContainerConfiguration.linuxUnavailableFields {
            #expect(!fields.contains { $0.id == id })
        }
        let sync = try #require(fields.first { $0.id == "enhancedSync" })
        #expect(throws: (any Error).self) { try sync.validate(.text("msync")) }
        let graphics = try #require(fields.first { $0.id == "graphicsBackend" })
        #expect(throws: (any Error).self) { try graphics.validate(.text("d3dMetal")) }
        #expect(ContainerConfiguration.fields(for: .macOS).contains { $0.id == "discordPresence" })
    }
}
