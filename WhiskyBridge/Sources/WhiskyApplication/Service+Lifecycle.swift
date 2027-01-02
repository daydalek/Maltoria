//
//  Service+Lifecycle.swift
//  WhiskyBridge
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

extension ApplicationService {
    var portableLifecycleMethods: [String] {
        #if os(Linux)
        ContainerLifecycleService.methods
        #else
        native == nil ? ContainerLifecycleService.methods : []
        #endif
    }

    var portableDiagnosticsMethods: [String] {
        #if os(Linux)
        FileDiagnosticsService.methods
        #else
        native == nil ? FileDiagnosticsService.methods : []
        #endif
    }

    func lifecycleCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        let movingOrRemoving = ["bottle.remove", "bottle.move"].contains(method)
        let container = try movingOrRemoving ? workspace.resolve(params) : nil
        let lease = try container.map(SaveLaunchLease.init(container:))
        defer { withExtendedLifetime(lease) {} }
        if let container {
            await capture.prepareContainerRemoval(container)
        }
        if portableDiagnosticsMethods.contains(method) {
            return try diagnosticsService.call(method, params: params, workspace: workspace)
        }
        if native?.methods.contains(method) == true || !portableLifecycleMethods.contains(method) {
            return try await nativeCall(method, params: params)
        }
        if method == "bottle.remove" {
            // The file-only lifecycle erases the prefix; give the runtime
            // adapter a chance to kill its Wine processes first.
            try await native?.prepareContainerRemoval(workspace.resolve(params))
        }
        return try await lifecycleService.call(method, params: params, workspace: workspace)
    }

    /// Mutations that are performed entirely within this RPC (queued jobs
    /// instead retain their own scope from admission until completion).
    func acquireSaveMutationLease(for method: String, params: [String: JSONValue]) throws -> SaveLaunchLease? {
        switch method {
        case "programs.settings.set", "programs.pin", "programs.block", "programs.history.delete",
             "environment.set", "launchers.setAutoStart",
             "entry.rating", "entry.playStatus", "entry.hidden", "entry.tags", "entry.launchOptions",
             "folders.addRoot", "folders.addRoots", "folders.automaticMetadata", "folders.visibility",
             "folders.removeRoot", "folders.assign", "folders.exclude", "folders.executable", "folders.installArchive",
             "metadata.apply", "metadata.clear", "metadata.cover.import", "metadata.cover.reset",
             "metadata.configuration.save", "metadata.refresh", "gameConfig.apply",
             "wine.engines.select", "wine.engines.setFeatureOverride":
            try SaveLaunchLease(container: workspace.resolve(params))
        default:
            nil
        }
    }

    func acquireWorkspaceLease(for method: String) throws -> Int32? {
        guard !portableLifecycleMethods.isEmpty else { return nil }
        let scope = method.prefix(while: { $0 != "." })
        let sharedScopes: Set<Substring> = [
            "library", "folders", "entry", "configuration", "programs", "environment", "metadata", "gameConfig"
        ]
        if sharedScopes.contains(scope) {
            guard !jobs.hasLifecycleOperation, !ContainerJournal.pending(workspace.registry) else {
                throw BridgeFailure(
                    "recovery_pending",
                    "Wait for lifecycle recovery or the current operation",
                    retryable: true
                )
            }
            if method == "programs.shortcut.create" {
                return nil
            }
            return try ContainerRegistry.acquireShared(workspace)
        }
        return ["workspace.containers", "workspace.discover"].contains(method)
            ? try ContainerRegistry.acquireShared(workspace) : nil
    }
}

/// Old clients send one feature; new clients approve all prerequisites of one operation.
public func requestedWineFeatures(_ params: [String: JSONValue]) throws -> [String] {
    guard let batch = params["features"] else { return [try params.text("feature")] }
    let ids = try batch.decoded([String].self)
    guard !ids.isEmpty else { throw BridgeFailure("invalid_params", "Expected non-empty features") }
    return ids
}
