//
//  MacOSApplicationServices+Programs+Run.swift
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

import Foundation
import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyKit

extension MacOSApplicationServices {
    /// Runs a file picked by the user (Open With, drag and drop, or the Run
    /// panel). The operation outlives the call, so it is a job: callers poll
    /// `jobs.get` for failures during startup instead of blocking on the game.
    func runProgram(_ params: [String: JSONValue], workspace: ApplicationWorkspace) throws -> JSONValue {
        let container = try workspace.resolve(params)
        guard let bottle = bottle(container) else {
            throw BridgeFailure("invalid_container", "Wine settings are unreadable")
        }
        let executable = try params.path("executable")
        let registerClient = params["registerClient"]?.bool == true
        let runnable = ["exe", "msi", "bat", "msix", "appx", "url"]
        guard runnable.contains(executable.pathExtension.lowercased()) else {
            throw BridgeFailure("invalid_params", "Expected a runnable Windows file")
        }
        guard FileManager.default.fileExists(atPath: executable.path) else {
            throw BridgeFailure("file_missing", "Selected file is unavailable")
        }
        let resolution = if executable.pathExtension.lowercased() == "bat" {
            // A batch file runs the bottle's environment alone: no per-program
            // overrides and no steering on the script's own name.
            EffectiveBackend.resolveDetailed(bottle.settings.graphicsBackend)
        } else {
            // Program(url:bottle:) loads persisted overrides itself, so predict
            // with them whether or not the bottle scan has reached the file.
            EffectiveBackend.forProgram(executable: executable, bottle: bottle)
        }
        var extra: [String: JSONValue] = ["backend": .string(resolution.backend.displayName)]
        if let unavailable = resolution.unavailable {
            extra["backendFrom"] = .string(unavailable.displayName)
        }
        let saveLease = try SaveLaunchLease(container: container)
        return try jobs.start(name: "programs.run", extra: extra) { _ in
            defer { withExtendedLifetime(saveLease) {} }
            let snapshot = registerClient
                ? InstalledClientRegistration.snapshot(container: container) : nil
            let succeeded: Bool
            if executable.pathExtension.lowercased() == "bat" {
                _ = try await Wine.runBatchFile(url: executable, bottle: bottle)
                succeeded = true
            } else {
                let result = try await Program(url: executable, bottle: bottle, peFile: nil)
                    .launch(wait: true)
                succeeded = result.exitCode == 0
            }
            var response: [String: JSONValue] = ["path": .string(executable.path)]
            if let snapshot, succeeded {
                let clients = try await InstalledClientRegistration.registerClients(
                    container: container, installer: executable, snapshot: snapshot
                )
                response["registeredClients"] = .array(clients.map {
                    .object(["path": .string($0.path), "name": .string($0.name)])
                })
            }
            return .object(response)
        }
    }
}
