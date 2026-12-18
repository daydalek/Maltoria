//
//  ShortcutRunner.swift
//  WhiskyNativeBridge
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

import AppKit
import Foundation
import WhiskyApplication
import WhiskyKit

public enum ShortcutCommand: Equatable, Sendable {
    case run(bottleName: String, path: String)
    case launch(appId: Int)
}

public enum ShortcutRunner {
    public static func parse(arguments: [String]) -> ShortcutCommand? {
        if let index = arguments.firstIndex(of: "--shortcut-run"),
           index + 2 < arguments.count {
            return .run(bottleName: arguments[index + 1], path: arguments[index + 2])
        }
        if let index = arguments.firstIndex(of: "--shortcut-launch"),
           index + 1 < arguments.count,
           let appId = Int(arguments[index + 1]) {
            return .launch(appId: appId)
        }
        return nil
    }

    public static func resolveExecutablePath(_ raw: String, bottleURL: URL) -> URL {
        if let driveMatch = raw.range(of: #"^([A-Za-z]):[\\/]"#, options: .regularExpression) {
            let drive = raw[driveMatch.lowerBound].lowercased()
            let rest = raw[driveMatch.upperBound...].replacingOccurrences(of: "\\", with: "/")
            return bottleURL.appending(path: "drive_\(drive)").appending(path: rest)
        }
        return URL(fileURLWithPath: raw)
    }

    @MainActor
    public static func execute(_ command: ShortcutCommand, registryURL: URL = HostPaths.registry()) async -> Int32 {
        do {
            var bottlesList = BottleData(registryURL: registryURL)
            let bottles = bottlesList.loadBottles()

            switch command {
            case let .run(bottleName, rawPath):
                guard let bottle = bottles.first(where: {
                    $0.settings.name == bottleName ||
                        $0.url.standardizedFileURL.path == URL(fileURLWithPath: bottleName).standardizedFileURL.path
                })
                else {
                    throw ShortcutRunnerError.bottleNotFound(bottleName)
                }
                let executableURL = resolveExecutablePath(rawPath, bottleURL: bottle.url)
                guard FileManager.default.fileExists(atPath: executableURL.path(percentEncoded: false)) else {
                    throw ShortcutRunnerError.executableMissing(executableURL.path(percentEncoded: false))
                }
                let lease = try SaveLaunchLease(container: bottle.url)
                defer { withExtendedLifetime(lease) {} }
                if executableURL.pathExtension.lowercased() == "bat" {
                    _ = try await Wine.runBatchFile(url: executableURL, bottle: bottle)
                } else {
                    let program = Program(url: executableURL, bottle: bottle, peFile: nil)
                    let result = try await program.launch(lifetime: lease)
                    return result.exitCode
                }
                return 0

            case let .launch(appId):
                let target = try SteamLauncher.resolveBottle(appId: appId, in: bottles)
                let lease = try SaveLaunchLease(container: target.url)
                defer { withExtendedLifetime(lease) {} }
                return try await launchSteamShortcut(appID: appId, bottle: target)
            }
        } catch {
            let message = error.localizedDescription
            FileHandle.standardError.write(Data("Maltoria shortcut error: \(message)\n".utf8))
            if isatty(STDERR_FILENO) == 0 {
                presentAlert(message: message)
            }
            return 1
        }
    }

    /// A shortcut process exits once execute returns. Do not hand its coordination
    /// token off on a successful steam.exe stub exit; wait for the requested game.
    @MainActor
    private static func launchSteamShortcut(appID: Int, bottle: Bottle) async throws -> Int32 {
        guard let game = SteamLibrary.enumerate(bottleURL: bottle.url).first(where: { $0.appId == appID }) else {
            throw SteamLaunchError.gameNotFound(appId: appID)
        }
        let selected = try SteamGameProgram.selectedURL(appID: appID, installURL: game.installURL, bottleURL: bottle.url)
        let names = SteamLibrary.executableNames(under: game.installURL, selectedURL: selected)
        let driver = WineSteamClientDriver(bottle: bottle)
        do {
            let appeared = try await SteamGameLaunchMonitor.wait(
                launch: { _, submitted in
                    try SteamLauncher.launch(
                        appId: appID, bottle: bottle, installURL: game.installURL, onRequest: submitted
                    )
                },
                isRunning: {
                    let processes = try await driver.confirmedProcesses()
                    let ownership = await SteamProcessOwnership.read(bottleURL: bottle.url, processes: processes)
                    return processes.contains { ownership.matches($0, appID: appID, names: names) }
                },
                // Shortcut invocations never resubmit a request.
                accepted: { true }, prepareRetry: {}
            )
            guard appeared else { throw ShortcutRunnerError.unconfirmedSteamGame(appID) }
            return 0
        } catch let SteamOrchestratorError.launchRequestFailed(code) {
            return code
        }
    }

    @MainActor
    private static func presentAlert(message: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Unable to launch shortcut"
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
    }
}

private enum ShortcutRunnerError: LocalizedError {
    case bottleNotFound(String)
    case executableMissing(String)
    case unconfirmedSteamGame(Int)

    var errorDescription: String? {
        switch self {
        case let .unconfirmedSteamGame(id):
            "Steam did not confirm a running game for App ID \(id)."
        case let .bottleNotFound(name):
            "Bottle \"\(name)\" was not found in Maltoria."
        case let .executableMissing(path):
            "Executable not found at \(path)."
        }
    }
}
