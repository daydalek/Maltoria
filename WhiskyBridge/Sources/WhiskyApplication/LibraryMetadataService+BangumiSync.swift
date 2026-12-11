//
//  LibraryMetadataService+BangumiSync.swift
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
import WhiskyMetadata

extension LibraryMetadataService {
    static let bangumiSyncMethods = [
        "metadata.bangumiToken.verify",
        "metadata.bangumiSync.pullEntry",
        "metadata.bangumiSync.pushEntry",
        "metadata.bangumiSync.pushComment",
        "metadata.bangumiSync.resolveConflict",
        "metadata.bangumiSync.syncAll"
    ]

    func bangumiSync(
        _ method: String,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let token = await loadBangumiAccessToken()
        let client = BangumiCollectionClient(
            token: token,
            session: session,
            networkAccess: networkAccess
        )
        switch method {
        case "metadata.bangumiToken.verify":
            return await verifyBangumiToken(client: client)
        case "metadata.bangumiSync.pullEntry":
            return try await pullBangumiEntry(client: client, params: params, workspace: workspace)
        case "metadata.bangumiSync.pushEntry":
            return try await pushBangumiEntry(client: client, params: params, workspace: workspace)
        case "metadata.bangumiSync.pushComment":
            return try await pushBangumiComment(client: client, params: params, workspace: workspace)
        case "metadata.bangumiSync.resolveConflict":
            return try await resolveBangumiConflict(client: client, params: params, workspace: workspace)
        case "metadata.bangumiSync.syncAll":
            return try await syncAllBangumiEntries(client: client, params: params, workspace: workspace)
        default:
            throw BridgeFailure("method_unavailable", "Native method is unavailable")
        }
    }

    private func verifyBangumiToken(client: BangumiCollectionClient) async -> JSONValue {
        do {
            let profile = try await client.verifyToken()
            var canReadCollection = true
            var scopeWarningCode: String?
            var scopeWarningMessage: String?
            do {
                canReadCollection = try await client.probeReadCollection(username: profile.username)
            } catch let error as BangumiSyncError {
                if case .missingScope = error {
                    canReadCollection = false
                    scopeWarningCode = error.code
                    scopeWarningMessage = error.localizedDescription
                } else if case .emailUnverified = error {
                    return .object([
                        "valid": .bool(false),
                        "authFailure": .bool(true),
                        "errorCode": .string(error.code),
                        "errorMessage": .string(error.localizedDescription)
                    ])
                }
            }
            return .object([
                "valid": .bool(true),
                "username": .string(profile.username),
                "nickname": .string(profile.nickname),
                "avatarURL": profile.avatarURL.map(JSONValue.string) ?? .null,
                "canReadCollection": .bool(canReadCollection),
                "errorCode": scopeWarningCode.map(JSONValue.string) ?? .null,
                "errorMessage": scopeWarningMessage.map(JSONValue.string) ?? .null
            ])
        } catch let error as BangumiSyncError {
            return .object([
                "valid": .bool(false),
                "authFailure": .bool(error.isAuthFailure),
                "errorCode": .string(error.code),
                "errorMessage": .string(error.localizedDescription)
            ])
        } catch {
            return .object([
                "valid": .bool(false),
                "authFailure": .bool(false),
                "errorCode": .string("network_error"),
                "errorMessage": .string(error.localizedDescription)
            ])
        }
    }

    private func pushBangumiComment(
        client: BangumiCollectionClient,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        let presentation = try LibraryPresentation.load(for: entry)
        guard let subjectID = presentation.bangumiSubjectID else {
            return try .object([
                "ok": .bool(false),
                "status": .string("not_bound"),
                "errorCode": .string("not_bound"),
                "authFailure": .bool(false),
                "activity": .encoded(presentation.activity)
            ])
        }
        let comment: String? = if let explicit = params["comment"]?.string {
            BangumiCommentMerger.normalize(explicit)
        } else {
            await loadLocalNotes(for: entry)
        }
        let localStatus = presentation.activity.playStatus
        do {
            let applied = try await client.upsertCollection(
                subjectID: subjectID,
                status: localStatus,
                rating: nil,
                includeRating: false,
                comment: comment,
                includeComment: true
            )
            if !applied {
                return try .object([
                    "ok": .bool(false),
                    "status": .string("error"),
                    "authFailure": .bool(false),
                    "errorCode": .string("not_collected"),
                    "activity": .encoded(presentation.activity)
                ])
            }
            let updated = try workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                if let localStatus {
                    sync.syncedStatus = localStatus
                    sync.remoteStatus = localStatus
                }
                sync.syncedComment = comment
                sync.remoteComment = comment
                sync.lastSyncedAt = Date()
                sync.lastErrorCode = nil
                sync.lastErrorMessage = nil
                activity.bangumiSync = sync
            }
            return try .object([
                "ok": .bool(true),
                "status": .string("comment_pushed"),
                "activity": .encoded(updated)
            ])
        } catch let error as BangumiSyncError {
            let updated = try workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                sync.lastErrorCode = error.code
                sync.lastErrorMessage = error.localizedDescription
                activity.bangumiSync = sync
            }
            return try .object([
                "ok": .bool(false),
                "status": .string("error"),
                "authFailure": .bool(error.isAuthFailure),
                "errorCode": .string(error.code),
                "errorMessage": .string(error.localizedDescription),
                "activity": .encoded(updated)
            ])
        }
    }

    private func pushBangumiEntry(
        client: BangumiCollectionClient,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        let syncRating = params["syncRating"]?.bool ?? true
        let syncComment = params["syncComment"]?.bool ?? false
        let presentation = try LibraryPresentation.load(for: entry)
        guard let subjectID = presentation.bangumiSubjectID else {
            return try notBoundResponse(activity: presentation.activity)
        }
        let localStatus = presentation.activity.playStatus
        let localRating = presentation.activity.rating.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        let localComment: String? = syncComment ? await loadLocalNotes(for: entry) : nil

        if localStatus == nil {
            return try await pushClearedStatusEntry(
                entry: entry,
                subjectID: subjectID,
                presentation: presentation,
                localComment: localComment,
                syncRating: syncRating,
                syncComment: syncComment,
                client: client,
                workspace: workspace
            )
        }

        do {
            try await client.upsertCollection(
                subjectID: subjectID,
                status: localStatus,
                rating: localRating,
                includeRating: syncRating,
                comment: localComment,
                includeComment: syncComment
            )
            let updated = try workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                sync.syncedStatus = localStatus
                sync.remoteStatus = localStatus
                if syncRating {
                    sync.syncedRating = localRating
                    sync.remoteRating = localRating
                }
                if syncComment {
                    sync.syncedComment = localComment
                    sync.remoteComment = localComment
                }
                sync.lastSyncedAt = Date()
                sync.pendingPush = false
                sync.conflict = false
                sync.lastErrorCode = nil
                sync.lastErrorMessage = nil
                activity.bangumiSync = sync
            }
            return try .object([
                "ok": .bool(true),
                "status": .string("pushed"),
                "activity": .encoded(updated)
            ])
        } catch let error as BangumiSyncError {
            return try recordPushError(error, entry: entry, subjectID: subjectID, workspace: workspace)
        }
    }

    private func pushClearedStatusEntry(
        entry: LibraryEntry,
        subjectID: String,
        presentation: LibraryPresentation,
        localComment: String?,
        syncRating: Bool,
        syncComment: Bool,
        client: BangumiCollectionClient,
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let localRating = presentation.activity.rating.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        let hasRemoteCollection = presentation.activity.bangumiSync?.remoteStatus != nil
            || presentation.activity.bangumiSync?.syncedStatus != nil
        if syncRating || syncComment, hasRemoteCollection {
            do {
                let applied = try await client.upsertCollection(
                    subjectID: subjectID,
                    status: nil,
                    rating: localRating,
                    includeRating: syncRating,
                    comment: localComment,
                    includeComment: syncComment
                )
                let updated = try workspace.mutateActivity(for: entry) { activity in
                    var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                    sync.subjectID = subjectID
                    if applied {
                        if syncRating {
                            sync.syncedRating = localRating
                            sync.remoteRating = localRating
                        }
                        if syncComment {
                            sync.syncedComment = localComment
                            sync.remoteComment = localComment
                        }
                        sync.lastSyncedAt = Date()
                    }
                    sync.pendingPush = false
                    sync.conflict = false
                    sync.lastErrorCode = nil
                    sync.lastErrorMessage = nil
                    activity.bangumiSync = sync
                }
                return try .object([
                    "ok": .bool(true),
                    "status": .string(applied ? "pushed" : "not_collected"),
                    "activity": .encoded(updated)
                ])
            } catch let error as BangumiSyncError {
                return try recordPushError(error, entry: entry, subjectID: subjectID, workspace: workspace)
            }
        }
        let updated = try workspace.mutateActivity(for: entry) { activity in
            var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
            sync.subjectID = subjectID
            sync.pendingPush = false
            sync.conflict = false
            sync.lastErrorCode = nil
            sync.lastErrorMessage = nil
            activity.bangumiSync = sync
        }
        return try .object([
            "ok": .bool(true),
            "status": .string("cleared_local_only"),
            "errorCode": .string("delete_unsupported"),
            "authFailure": .bool(false),
            "activity": .encoded(updated)
        ])
    }

    private func notBoundResponse(activity: GameActivity) throws -> JSONValue {
        try .object([
            "ok": .bool(false),
            "status": .string("not_bound"),
            "errorCode": .string("not_bound"),
            "authFailure": .bool(false),
            "activity": .encoded(activity)
        ])
    }

    private func recordPushError(
        _ error: BangumiSyncError,
        entry: LibraryEntry,
        subjectID: String,
        workspace: ApplicationWorkspace
    ) throws -> JSONValue {
        let updated = try workspace.mutateActivity(for: entry) { activity in
            var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
            sync.subjectID = subjectID
            sync.pendingPush = true
            sync.lastErrorCode = error.code
            sync.lastErrorMessage = error.localizedDescription
            activity.bangumiSync = sync
        }
        return try .object([
            "ok": .bool(false),
            "status": .string("error"),
            "authFailure": .bool(error.isAuthFailure),
            "errorCode": .string(error.code),
            "errorMessage": .string(error.localizedDescription),
            "activity": .encoded(updated)
        ])
    }

    private func pullBangumiEntry(
        client: BangumiCollectionClient,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        let syncRating = params["syncRating"]?.bool ?? true
        let syncComment = params["syncComment"]?.bool ?? false
        let presentation = try LibraryPresentation.load(for: entry)
        guard let subjectID = presentation.bangumiSubjectID else {
            return try .object([
                "ok": .bool(false),
                "status": .string("not_bound"),
                "errorCode": .string("not_bound"),
                "authFailure": .bool(false),
                "activity": .encoded(presentation.activity)
            ])
        }
        do {
            let username = try await resolveUsername(client: client, params: params)
            let remote = try await client.fetchCollection(username: username, subjectID: subjectID)
            let result = try await applyRemoteMerge(
                entry: entry,
                subjectID: subjectID,
                remote: remote,
                syncRating: syncRating,
                syncComment: syncComment,
                client: client,
                workspace: workspace
            )
            var response: [String: JSONValue] = try [
                "ok": .bool(true),
                "status": .string(result.status),
                "remoteStatus": remote.map { JSONValue.string($0.status.rawValue) } ?? .null,
                "remoteRate": remote.map { JSONValue.integer(Int64($0.rate)) } ?? .null,
                "remoteUpdatedAt": remote?.updatedAt.map(JSONValue.string) ?? .null,
                "activity": .encoded(result.activity)
            ]
            if result.notesUpdated {
                response["notesUpdated"] = .bool(true)
                response["notes"] = result.notes.map(JSONValue.string) ?? .null
            }
            return .object(response)
        } catch let error as BangumiSyncError {
            let updated = try workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                sync.lastErrorCode = error.code
                sync.lastErrorMessage = error.localizedDescription
                activity.bangumiSync = sync
            }
            return try .object([
                "ok": .bool(false),
                "status": .string("error"),
                "authFailure": .bool(error.isAuthFailure),
                "errorCode": .string(error.code),
                "errorMessage": .string(error.localizedDescription),
                "activity": .encoded(updated)
            ])
        }
    }

    private func resolveBangumiConflict(
        client: BangumiCollectionClient,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let entry = try await workspace.entry(params)
        let resolution = try params.text("resolution")
        let syncRating = params["syncRating"]?.bool ?? true
        let syncComment = params["syncComment"]?.bool ?? false
        guard resolution == "keep_local" || resolution == "use_remote" else {
            throw BridgeFailure("invalid_params", "Expected resolution: keep_local or use_remote")
        }
        let presentation = try LibraryPresentation.load(for: entry)
        guard let subjectID = presentation.bangumiSubjectID else {
            return try notBoundResponse(activity: presentation.activity)
        }
        if resolution == "use_remote" {
            return try await resolveConflictUsingRemote(
                entry: entry,
                subjectID: subjectID,
                presentation: presentation,
                syncRating: syncRating,
                syncComment: syncComment,
                workspace: workspace
            )
        }
        return try await resolveConflictKeepingLocal(
            entry: entry,
            subjectID: subjectID,
            presentation: presentation,
            syncRating: syncRating,
            syncComment: syncComment,
            client: client,
            workspace: workspace
        )
    }

    private func resolveConflictUsingRemote(
        entry: LibraryEntry,
        subjectID: String,
        presentation: LibraryPresentation,
        syncRating: Bool,
        syncComment: Bool,
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let remoteStatus = presentation.activity.bangumiSync?.remoteStatus
        let remoteRating = presentation.activity.bangumiSync?.remoteRating
        let remoteComment = presentation.activity.bangumiSync?.remoteComment
        guard remoteStatus != nil || syncRating || syncComment else {
            throw BridgeFailure("invalid_params", "No remote Bangumi data recorded for conflict resolution")
        }
        if syncComment {
            try await savePulledNotes(remoteComment, for: entry)
        }
        let updated = try workspace.mutateActivity(for: entry) { activity in
            if let remoteStatus {
                activity.playStatus = remoteStatus
                activity.playStatusUpdatedAt = Date()
            }
            if syncRating {
                activity.rating = remoteRating
            }
            var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
            sync.subjectID = subjectID
            if let remoteStatus {
                sync.syncedStatus = remoteStatus
                sync.remoteStatus = remoteStatus
            }
            if syncRating {
                sync.syncedRating = remoteRating
                sync.remoteRating = remoteRating
            }
            if syncComment {
                sync.syncedComment = remoteComment
                sync.remoteComment = remoteComment
            }
            sync.lastSyncedAt = Date()
            sync.pendingPush = false
            sync.conflict = false
            sync.lastErrorCode = nil
            sync.lastErrorMessage = nil
            activity.bangumiSync = sync
        }
        var response: [String: JSONValue] = try [
            "ok": .bool(true),
            "status": .string("resolved_remote"),
            "activity": .encoded(updated)
        ]
        if syncComment {
            response["notesUpdated"] = .bool(true)
            response["notes"] = remoteComment.map(JSONValue.string) ?? .null
        }
        return .object(response)
    }

    private func resolveConflictKeepingLocal(
        entry: LibraryEntry,
        subjectID: String,
        presentation: LibraryPresentation,
        syncRating: Bool,
        syncComment: Bool,
        client: BangumiCollectionClient,
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let localStatus = presentation.activity.playStatus
        let localRating = presentation.activity.rating.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        let localComment: String? = syncComment ? await loadLocalNotes(for: entry) : nil
        guard localStatus != nil || syncRating || syncComment else {
            throw BridgeFailure("invalid_params", "No local play status or rating to push")
        }
        do {
            try await client.upsertCollection(
                subjectID: subjectID,
                status: localStatus,
                rating: localRating,
                includeRating: syncRating,
                comment: localComment,
                includeComment: syncComment
            )
            let updated = try workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                if let localStatus {
                    sync.syncedStatus = localStatus
                    sync.remoteStatus = localStatus
                }
                if syncRating {
                    sync.syncedRating = localRating
                    sync.remoteRating = localRating
                }
                if syncComment {
                    sync.syncedComment = localComment
                    sync.remoteComment = localComment
                }
                sync.lastSyncedAt = Date()
                sync.pendingPush = false
                sync.conflict = false
                sync.lastErrorCode = nil
                sync.lastErrorMessage = nil
                activity.bangumiSync = sync
            }
            return try .object([
                "ok": .bool(true),
                "status": .string("resolved_local"),
                "activity": .encoded(updated)
            ])
        } catch let error as BangumiSyncError {
            return try recordPushError(error, entry: entry, subjectID: subjectID, workspace: workspace)
        }
    }

    private func syncAllBangumiEntries(
        client: BangumiCollectionClient,
        params: [String: JSONValue],
        workspace: ApplicationWorkspace
    ) async throws -> JSONValue {
        let syncRating = params["syncRating"]?.bool ?? true
        let syncComment = params["syncComment"]?.bool ?? false
        let username: String
        let remoteCollections: [String: BangumiSubjectCollection]
        do {
            username = try await resolveUsername(client: client, params: params)
            let all = try await client.fetchAllGameCollections(username: username)
            var map: [String: BangumiSubjectCollection] = [:]
            for item in all {
                map[item.subjectID] = item
            }
            remoteCollections = map
        } catch let error as BangumiSyncError {
            return .object([
                "ok": .bool(false),
                "authFailure": .bool(error.isAuthFailure),
                "errorCode": .string(error.code),
                "errorMessage": .string(error.localizedDescription),
                "pulled": .integer(0),
                "pushed": .integer(0),
                "inSync": .integer(0),
                "conflicts": .integer(0),
                "skippedUnbound": .integer(0),
                "failed": .integer(0)
            ])
        }

        let containers: [URL] = if params["container"] != nil {
            try [workspace.resolve(params)]
        } else {
            try workspace.containers().filter {
                (try? $0.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
            }
        }

        var pulled = 0
        var pushed = 0
        var inSync = 0
        var conflicts = 0
        var skippedUnbound = 0
        var failed = 0
        var fatalAuthError: BangumiSyncError?

        for container in containers {
            let entries = await (try? workspace.entries(in: container)) ?? []
            for entry in entries where entry.launcher == nil {
                guard let presentation = try? LibraryPresentation.load(for: entry) else { continue }
                guard let subjectID = presentation.bangumiSubjectID else {
                    skippedUnbound += 1
                    continue
                }
                let remote = remoteCollections[subjectID]
                if let authError = fatalAuthError {
                    let outcome = await handleEntryAfterAuthFailure(
                        entry: entry,
                        subjectID: subjectID,
                        presentation: presentation,
                        remote: remote,
                        syncRating: syncRating,
                        syncComment: syncComment,
                        authError: authError,
                        workspace: workspace
                    )
                    if outcome == .pulled {
                        pulled += 1
                    } else if outcome == .failed {
                        failed += 1
                    }
                    continue
                }

                do {
                    let result = try await applyRemoteMerge(
                        entry: entry,
                        subjectID: subjectID,
                        remote: remote,
                        syncRating: syncRating,
                        syncComment: syncComment,
                        client: client,
                        workspace: workspace
                    )
                    switch result.status {
                    case "pulled": pulled += 1
                    case "pushed": pushed += 1
                    case "synced": inSync += 1
                    case "conflict": conflicts += 1
                    default: break
                    }
                } catch let error as BangumiSyncError {
                    failed += 1
                    if error.isAuthFailure {
                        fatalAuthError = error
                    }
                } catch {
                    failed += 1
                }
            }
        }

        return .object([
            "ok": .bool(fatalAuthError == nil),
            "username": .string(username),
            "pulled": .integer(Int64(pulled)),
            "pushed": .integer(Int64(pushed)),
            "inSync": .integer(Int64(inSync)),
            "conflicts": .integer(Int64(conflicts)),
            "skippedUnbound": .integer(Int64(skippedUnbound)),
            "failed": .integer(Int64(failed)),
            "authFailure": .bool(fatalAuthError?.isAuthFailure ?? false),
            "errorCode": fatalAuthError.map { JSONValue.string($0.code) } ?? .null,
            "errorMessage": fatalAuthError.map { JSONValue.string($0.localizedDescription) } ?? .null
        ])
    }

    private enum PostAuthFallbackOutcome {
        case pulled
        case failed
        case skipped
    }

    private func handleEntryAfterAuthFailure(
        entry: LibraryEntry,
        subjectID: String,
        presentation: LibraryPresentation,
        remote: BangumiSubjectCollection?,
        syncRating: Bool,
        syncComment: Bool,
        authError: BangumiSyncError,
        workspace: ApplicationWorkspace
    ) async -> PostAuthFallbackOutcome {
        let localComment: String? = syncComment ? await loadLocalNotes(for: entry) : nil
        let plan = buildMergePlan(
            current: presentation.activity,
            localComment: localComment,
            remote: remote,
            syncRating: syncRating,
            syncComment: syncComment
        )
        let needsPush = plan.pushedStatus != nil || plan.didPushRating || plan.didPushComment
        let canPull = plan.pulledStatus != nil || plan.didPullRating || plan.didPullComment
        if !needsPush, !plan.hasConflict, canPull, let remote {
            if plan.didPullComment {
                try? await savePulledNotes(plan.pulledComment, for: entry)
            }
            _ = try? workspace.mutateActivity(for: entry) { activity in
                if let remoteStatus = plan.pulledStatus {
                    activity.playStatus = remoteStatus
                    activity.playStatusUpdatedAt = Date()
                }
                if plan.didPullRating {
                    activity.rating = plan.pulledRating
                }
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                sync.syncedStatus = remote.status
                sync.remoteStatus = remote.status
                if syncRating {
                    sync.syncedRating = remote.normalizedRating
                    sync.remoteRating = remote.normalizedRating
                }
                if syncComment {
                    sync.syncedComment = remote.normalizedComment
                    sync.remoteComment = remote.normalizedComment
                }
                sync.remoteUpdatedAt = remote.updatedAt
                sync.lastSyncedAt = Date()
                sync.pendingPush = false
                sync.conflict = false
                sync.lastErrorCode = nil
                sync.lastErrorMessage = nil
                activity.bangumiSync = sync
            }
            return .pulled
        }
        if needsPush {
            _ = try? workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                sync.pendingPush = true
                sync.lastErrorCode = authError.code
                sync.lastErrorMessage = authError.localizedDescription
                activity.bangumiSync = sync
            }
            return .failed
        }
        return .skipped
    }

    private func resolveUsername(
        client: BangumiCollectionClient,
        params: [String: JSONValue]
    ) async throws -> String {
        if let provided = params["username"]?.string?.trimmingCharacters(in: .whitespacesAndNewlines),
           !provided.isEmpty {
            return provided
        }
        return try await client.verifyToken().username
    }

    private func loadLocalNotes(for entry: LibraryEntry) async -> String? {
        let store = GameMetadataStore(directory: entry.metadataDirectory, networkAccess: networkAccess)
        if let record = try? await store.loadRecord(for: entry.metadataIdentity) {
            return BangumiCommentMerger.normalize(record.manualNotes ?? record.resolved().metadata?.notes)
        }
        if let presentation = try? LibraryPresentation.load(for: entry) {
            return BangumiCommentMerger.normalize(presentation.metadata?.notes)
        }
        return nil
    }

    private func savePulledNotes(_ notes: String?, for entry: LibraryEntry) async throws {
        let store = GameMetadataStore(directory: entry.metadataDirectory, networkAccess: networkAccess)
        var record = try await store.loadRecord(for: entry.metadataIdentity) ?? defaultRecord()
        record.manualNotes = BangumiCommentMerger.normalize(notes)
        try await store.saveRecord(record, for: entry.metadataIdentity)
    }

    private struct RemoteMergeOutcome {
        let status: String
        let activity: GameActivity
        let notesUpdated: Bool
        let notes: String?
    }

    private struct ResolvedMergePlan {
        let hasConflict: Bool
        let pulledStatus: GamePlayStatus?
        let pushedStatus: GamePlayStatus?
        let finalStatus: GamePlayStatus?
        let didPullRating: Bool
        let pulledRating: Int?
        let didPushRating: Bool
        let pushedRating: Int?
        let finalRating: Int?
        let didPullComment: Bool
        let pulledComment: String?
        let didPushComment: Bool
        let pushedComment: String?
        let finalComment: String?
    }

    private func buildMergePlan(
        current: GameActivity,
        localComment: String?,
        remote: BangumiSubjectCollection?,
        syncRating: Bool,
        syncComment: Bool
    ) -> ResolvedMergePlan {
        let statusDecision = BangumiStatusMerger.merge(
            local: current.playStatus,
            synced: current.bangumiSync?.syncedStatus,
            remote: remote?.status
        )
        let ratingDecision: BangumiRatingMergeDecision = syncRating
            ? BangumiRatingMerger.merge(
                local: current.rating,
                synced: current.bangumiSync?.syncedRating,
                remote: remote?.normalizedRating
            )
            : .noChange
        let commentDecision: BangumiCommentMergeDecision = syncComment
            ? BangumiCommentMerger.merge(
                local: localComment,
                synced: current.bangumiSync?.syncedComment,
                remote: remote?.normalizedComment
            )
            : .noChange

        var hasConflict = false
        var pulledStatus: GamePlayStatus?
        var pushedStatus: GamePlayStatus?
        var finalStatus: GamePlayStatus? = current.playStatus
        switch statusDecision {
        case .noChange: finalStatus = nil
        case let .inSync(remoteStatus): finalStatus = remoteStatus
        case let .pullRemote(remoteStatus):
            pulledStatus = remoteStatus
            finalStatus = remoteStatus
        case let .pushLocal(remoteStatus):
            pushedStatus = remoteStatus
            finalStatus = remoteStatus
        case .conflict: hasConflict = true
        }

        var didPullRating = false
        var pulledRating: Int?
        var didPushRating = false
        var pushedRating: Int?
        var finalRating: Int? = current.rating.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        switch ratingDecision {
        case .noChange: break
        case let .inSync(remoteRating): finalRating = remoteRating
        case let .pullRemote(remoteRating):
            didPullRating = true
            pulledRating = remoteRating
            finalRating = remoteRating
        case let .pushLocal(remoteRating):
            didPushRating = true
            pushedRating = remoteRating
            finalRating = remoteRating
        case .conflict: hasConflict = true
        }

        var didPullComment = false
        var pulledComment: String?
        var didPushComment = false
        var pushedComment: String?
        var finalComment: String? = localComment
        switch commentDecision {
        case .noChange: break
        case let .inSync(remoteComment): finalComment = remoteComment
        case let .pullRemote(remoteComment):
            didPullComment = true
            pulledComment = remoteComment
            finalComment = remoteComment
        case let .pushLocal(remoteComment):
            didPushComment = true
            pushedComment = remoteComment
            finalComment = remoteComment
        case .conflict: hasConflict = true
        }

        return ResolvedMergePlan(
            hasConflict: hasConflict,
            pulledStatus: pulledStatus,
            pushedStatus: pushedStatus,
            finalStatus: finalStatus,
            didPullRating: didPullRating,
            pulledRating: pulledRating,
            didPushRating: didPushRating,
            pushedRating: pushedRating,
            finalRating: finalRating,
            didPullComment: didPullComment,
            pulledComment: pulledComment,
            didPushComment: didPushComment,
            pushedComment: pushedComment,
            finalComment: finalComment
        )
    }

    private func applyRemoteMerge(
        entry: LibraryEntry,
        subjectID: String,
        remote: BangumiSubjectCollection?,
        syncRating: Bool,
        syncComment: Bool,
        client: BangumiCollectionClient,
        workspace: ApplicationWorkspace
    ) async throws -> RemoteMergeOutcome {
        let current = try LibraryPresentation.load(for: entry).activity
        let localComment: String? = syncComment ? await loadLocalNotes(for: entry) : nil
        let plan = buildMergePlan(
            current: current,
            localComment: localComment,
            remote: remote,
            syncRating: syncRating,
            syncComment: syncComment
        )
        if plan.hasConflict {
            return try recordMergeConflict(
                entry: entry,
                subjectID: subjectID,
                remote: remote,
                syncRating: syncRating,
                syncComment: syncComment,
                workspace: workspace
            )
        }
        // Bangumi requires a collection status (`type`) to exist before a rating/comment can be stored.
        if plan.finalStatus == nil {
            return RemoteMergeOutcome(status: "not_collected", activity: current, notesUpdated: false, notes: nil)
        }
        if plan.pushedStatus != nil || plan.didPushRating || plan.didPushComment {
            return try await applyMergePush(
                entry: entry,
                subjectID: subjectID,
                remote: remote,
                plan: plan,
                syncRating: syncRating,
                syncComment: syncComment,
                client: client,
                workspace: workspace
            )
        }
        if plan.pulledStatus != nil || plan.didPullRating || plan.didPullComment {
            return try await applyMergePull(
                entry: entry,
                subjectID: subjectID,
                remote: remote,
                plan: plan,
                syncRating: syncRating,
                syncComment: syncComment,
                workspace: workspace
            )
        }
        return try applyMergeInSync(
            entry: entry,
            subjectID: subjectID,
            remote: remote,
            plan: plan,
            syncRating: syncRating,
            syncComment: syncComment,
            workspace: workspace
        )
    }

    private func recordMergeConflict(
        entry: LibraryEntry,
        subjectID: String,
        remote: BangumiSubjectCollection?,
        syncRating: Bool,
        syncComment: Bool,
        workspace: ApplicationWorkspace
    ) throws -> RemoteMergeOutcome {
        let updated = try workspace.mutateActivity(for: entry) { activity in
            var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
            sync.subjectID = subjectID
            sync.remoteStatus = remote?.status
            if syncRating {
                sync.remoteRating = remote?.normalizedRating
            }
            if syncComment {
                sync.remoteComment = remote?.normalizedComment
            }
            sync.remoteUpdatedAt = remote?.updatedAt
            sync.conflict = true
            sync.lastErrorCode = nil
            sync.lastErrorMessage = nil
            activity.bangumiSync = sync
        }
        return RemoteMergeOutcome(status: "conflict", activity: updated, notesUpdated: false, notes: nil)
    }

    private func applyMergePush(
        entry: LibraryEntry,
        subjectID: String,
        remote: BangumiSubjectCollection?,
        plan: ResolvedMergePlan,
        syncRating: Bool,
        syncComment: Bool,
        client: BangumiCollectionClient,
        workspace: ApplicationWorkspace
    ) async throws -> RemoteMergeOutcome {
        let includeRatingInPush = plan.didPushRating
            || (plan.pushedStatus != nil && syncRating && plan.finalRating != nil)
        let ratingForPush = plan.didPushRating ? plan.pushedRating : plan.finalRating
        let includeCommentInPush = plan.didPushComment
            || (plan.pushedStatus != nil && syncComment && plan.finalComment != nil)
        let commentForPush = plan.didPushComment ? plan.pushedComment : plan.finalComment
        do {
            try await client.upsertCollection(
                subjectID: subjectID,
                status: plan.pushedStatus,
                rating: ratingForPush,
                includeRating: includeRatingInPush,
                comment: commentForPush,
                includeComment: includeCommentInPush
            )
            if plan.didPullComment {
                try await savePulledNotes(plan.pulledComment, for: entry)
            }
            let updated = try workspace.mutateActivity(for: entry) { activity in
                if let remoteStatus = plan.pulledStatus {
                    activity.playStatus = remoteStatus
                    activity.playStatusUpdatedAt = Date()
                }
                if plan.didPullRating {
                    activity.rating = plan.pulledRating
                }
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                sync.syncedStatus = plan.finalStatus
                sync.remoteStatus = plan.finalStatus
                if syncRating {
                    sync.syncedRating = plan.finalRating
                    sync.remoteRating = plan.finalRating
                }
                if syncComment {
                    sync.syncedComment = plan.finalComment
                    sync.remoteComment = plan.finalComment
                }
                sync.remoteUpdatedAt = remote?.updatedAt ?? sync.remoteUpdatedAt
                sync.lastSyncedAt = Date()
                sync.pendingPush = false
                sync.conflict = false
                sync.lastErrorCode = nil
                sync.lastErrorMessage = nil
                activity.bangumiSync = sync
            }
            return RemoteMergeOutcome(
                status: "pushed",
                activity: updated,
                notesUpdated: plan.didPullComment,
                notes: plan.didPullComment ? plan.pulledComment : nil
            )
        } catch let error as BangumiSyncError {
            _ = try? workspace.mutateActivity(for: entry) { activity in
                var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
                sync.subjectID = subjectID
                if let remote {
                    sync.remoteStatus = remote.status
                    if syncRating { sync.remoteRating = remote.normalizedRating }
                    if syncComment { sync.remoteComment = remote.normalizedComment }
                    sync.remoteUpdatedAt = remote.updatedAt
                }
                sync.pendingPush = true
                sync.lastErrorCode = error.code
                sync.lastErrorMessage = error.localizedDescription
                activity.bangumiSync = sync
            }
            throw error
        }
    }

    private func applyMergePull(
        entry: LibraryEntry,
        subjectID: String,
        remote: BangumiSubjectCollection?,
        plan: ResolvedMergePlan,
        syncRating: Bool,
        syncComment: Bool,
        workspace: ApplicationWorkspace
    ) async throws -> RemoteMergeOutcome {
        if plan.didPullComment {
            try await savePulledNotes(plan.pulledComment, for: entry)
        }
        let updated = try workspace.mutateActivity(for: entry) { activity in
            if let remoteStatus = plan.pulledStatus {
                activity.playStatus = remoteStatus
                activity.playStatusUpdatedAt = Date()
            }
            if plan.didPullRating {
                activity.rating = plan.pulledRating
            }
            var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
            sync.subjectID = subjectID
            sync.syncedStatus = plan.finalStatus
            sync.remoteStatus = plan.finalStatus
            if syncRating {
                sync.syncedRating = plan.finalRating
                sync.remoteRating = plan.finalRating
            }
            if syncComment {
                sync.syncedComment = plan.finalComment
                sync.remoteComment = plan.finalComment
            }
            sync.remoteUpdatedAt = remote?.updatedAt
            sync.lastSyncedAt = Date()
            sync.pendingPush = false
            sync.conflict = false
            sync.lastErrorCode = nil
            sync.lastErrorMessage = nil
            activity.bangumiSync = sync
        }
        return RemoteMergeOutcome(
            status: "pulled",
            activity: updated,
            notesUpdated: plan.didPullComment,
            notes: plan.didPullComment ? plan.pulledComment : nil
        )
    }

    private func applyMergeInSync(
        entry: LibraryEntry,
        subjectID: String,
        remote: BangumiSubjectCollection?,
        plan: ResolvedMergePlan,
        syncRating: Bool,
        syncComment: Bool,
        workspace: ApplicationWorkspace
    ) throws -> RemoteMergeOutcome {
        let updated = try workspace.mutateActivity(for: entry) { activity in
            var sync = activity.bangumiSync ?? BangumiSyncState(subjectID: subjectID)
            sync.subjectID = subjectID
            sync.syncedStatus = plan.finalStatus
            sync.remoteStatus = plan.finalStatus
            if syncRating {
                sync.syncedRating = plan.finalRating
                sync.remoteRating = plan.finalRating
            }
            if syncComment {
                sync.syncedComment = plan.finalComment
                sync.remoteComment = plan.finalComment
            }
            sync.remoteUpdatedAt = remote?.updatedAt
            sync.lastSyncedAt = Date()
            sync.pendingPush = false
            sync.conflict = false
            sync.lastErrorCode = nil
            sync.lastErrorMessage = nil
            activity.bangumiSync = sync
        }
        return RemoteMergeOutcome(status: "synced", activity: updated, notesUpdated: false, notes: nil)
    }
}
