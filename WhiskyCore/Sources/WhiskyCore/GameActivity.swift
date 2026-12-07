//
//  GameActivity.swift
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

public struct GameActivityOwner: Codable, Equatable, Sendable {
    public enum Source: String, Codable, Sendable {
        case gui
        case worker
        case cli
    }

    public var source: Source
    public var ownerID: UUID
    public var hostPID: Int32
    public var hostProcessBirth: UInt64
    public var generation: UInt64

    public var process: HostProcessIdentity {
        HostProcessIdentity(pid: hostPID, birth: hostProcessBirth)
    }

    public init(
        source: Source,
        ownerID: UUID = UUID(),
        process: HostProcessIdentity,
        generation: UInt64 = 1
    ) {
        self.source = source
        self.ownerID = ownerID
        self.hostPID = process.pid
        self.hostProcessBirth = process.birth
        self.generation = generation
    }
}

public struct GameActivitySampleToken: Codable, Equatable, Sendable {
    public var ownerID: UUID
    public var generation: UInt64
    public var sequence: UInt64

    public init(ownerID: UUID, generation: UInt64, sequence: UInt64) {
        self.ownerID = ownerID
        self.generation = generation
        self.sequence = sequence
    }
}

public enum GameActivityRecordResult: Sendable, Equatable {
    case applied(playTime: TimeInterval)
    case alreadyApplied
    case ownershipChanged(currentOwner: GameActivityOwner?)
}

public enum GamePlayStatus: String, Codable, Equatable, Sendable, CaseIterable {
    case wish
    case played
    case playing
    case onHold = "on_hold"
    case dropped

    /// Official Bangumi API v0 `CollectionType` mapping:
    /// 1 = wish, 2 = collect (played), 3 = doing (playing), 4 = on_hold, 5 = dropped.
    public var bangumiCollectionType: Int {
        switch self {
        case .wish: 1
        case .played: 2
        case .playing: 3
        case .onHold: 4
        case .dropped: 5
        }
    }

    public init?(bangumiCollectionType: Int) {
        switch bangumiCollectionType {
        case 1: self = .wish
        case 2: self = .played
        case 3: self = .playing
        case 4: self = .onHold
        case 5: self = .dropped
        default: return nil
        }
    }
}

public struct BangumiSyncState: Codable, Equatable, Sendable {
    public var subjectID: String?
    /// Last status confirmed in sync between Maltoria and Bangumi (3-way merge base).
    public var syncedStatus: GamePlayStatus?
    /// Latest status observed on Bangumi (retained so conflict UI can show both sides).
    public var remoteStatus: GamePlayStatus?
    /// Last rating (1...10, nil = unrated) confirmed in sync between Maltoria and Bangumi.
    public var syncedRating: Int?
    /// Latest rating (1...10, nil = unrated) observed on Bangumi.
    public var remoteRating: Int?
    /// Last comment/notes confirmed in sync between Maltoria and Bangumi.
    public var syncedComment: String?
    /// Latest comment observed on Bangumi.
    public var remoteComment: String?
    /// RFC3339 `updated_at` returned by Bangumi.
    public var remoteUpdatedAt: String?
    public var lastSyncedAt: Date?
    /// True when local status, rating, or comment changed while offline or a push failed transiently.
    public var pendingPush: Bool = false
    /// True when both local and Bangumi diverged since the last synced base.
    public var conflict: Bool = false
    /// Structured error code for non-blocking UI hints (`token_expired`, `scope_missing_write`, etc.).
    public var lastErrorCode: String?
    public var lastErrorMessage: String?

    public init(
        subjectID: String? = nil,
        syncedStatus: GamePlayStatus? = nil,
        remoteStatus: GamePlayStatus? = nil,
        syncedRating: Int? = nil,
        remoteRating: Int? = nil,
        syncedComment: String? = nil,
        remoteComment: String? = nil,
        remoteUpdatedAt: String? = nil,
        lastSyncedAt: Date? = nil,
        pendingPush: Bool = false,
        conflict: Bool = false,
        lastErrorCode: String? = nil,
        lastErrorMessage: String? = nil
    ) {
        self.subjectID = subjectID
        self.syncedStatus = syncedStatus
        self.remoteStatus = remoteStatus
        self.syncedRating = syncedRating
        self.remoteRating = remoteRating
        self.syncedComment = syncedComment
        self.remoteComment = remoteComment
        self.remoteUpdatedAt = remoteUpdatedAt
        self.lastSyncedAt = lastSyncedAt
        self.pendingPush = pendingPush
        self.conflict = conflict
        self.lastErrorCode = lastErrorCode
        self.lastErrorMessage = lastErrorMessage
    }

    enum CodingKeys: String, CodingKey {
        case subjectID, syncedStatus, remoteStatus, syncedRating, remoteRating
        case syncedComment, remoteComment
        case remoteUpdatedAt, lastSyncedAt
        case pendingPush, conflict, lastErrorCode, lastErrorMessage
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        subjectID = try container.decodeIfPresent(String.self, forKey: .subjectID)
        syncedStatus = try container.decodeIfPresent(GamePlayStatus.self, forKey: .syncedStatus)
        remoteStatus = try container.decodeIfPresent(GamePlayStatus.self, forKey: .remoteStatus)
        syncedRating = try container.decodeIfPresent(Int.self, forKey: .syncedRating)
        remoteRating = try container.decodeIfPresent(Int.self, forKey: .remoteRating)
        syncedComment = try container.decodeIfPresent(String.self, forKey: .syncedComment)
        remoteComment = try container.decodeIfPresent(String.self, forKey: .remoteComment)
        remoteUpdatedAt = try container.decodeIfPresent(String.self, forKey: .remoteUpdatedAt)
        lastSyncedAt = try container.decodeIfPresent(Date.self, forKey: .lastSyncedAt)
        pendingPush = try container.decodeIfPresent(Bool.self, forKey: .pendingPush) ?? false
        conflict = try container.decodeIfPresent(Bool.self, forKey: .conflict) ?? false
        lastErrorCode = try container.decodeIfPresent(String.self, forKey: .lastErrorCode)
        lastErrorMessage = try container.decodeIfPresent(String.self, forKey: .lastErrorMessage)
    }
}

public struct GameActivity: Codable, Equatable, Sendable {
    public var schemaVersion: Int = 1
    public var ownershipGeneration: UInt64 = 0
    public var owner: GameActivityOwner?
    public var lastAppliedSample: GameActivitySampleToken?
    public var playTime: TimeInterval = 0
    /// Observed seconds by local Gregorian date (YYYY-MM-DD).
    /// Legacy cumulative time cannot be reconstructed into daily records.
    public var dailyPlayTime: [String: TimeInterval] = [:]
    public var rating: Int?
    public var lastPlayed: Date?
    /// Confirmed session completion. Legacy lastPlayed samples remain readable separately.
    public var lastSessionEndedAt: Date?
    /// Local play status (`wish` / `playing` / `played` / `on_hold` / `dropped`).
    public var playStatus: GamePlayStatus?
    public var playStatusUpdatedAt: Date?
    /// Bidirectional Bangumi collection sync tracking.
    public var bangumiSync: BangumiSyncState?

    public init() {}

    enum CodingKeys: String, CodingKey {
        case schemaVersion, ownershipGeneration, owner, lastAppliedSample, playTime, rating, lastPlayed
        case lastSessionEndedAt
        case dailyPlayTime
        case playStatus, playStatusUpdatedAt, bangumiSync
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        schemaVersion = try container.decodeIfPresent(Int.self, forKey: .schemaVersion) ?? 1
        owner = try container.decodeIfPresent(GameActivityOwner.self, forKey: .owner)
        lastAppliedSample = try container.decodeIfPresent(GameActivitySampleToken.self, forKey: .lastAppliedSample)
        ownershipGeneration = try container.decodeIfPresent(UInt64.self, forKey: .ownershipGeneration)
            ?? max(owner?.generation ?? 0, lastAppliedSample?.generation ?? 0)
        playTime = try container.decodeIfPresent(TimeInterval.self, forKey: .playTime) ?? 0
        dailyPlayTime = try container.decodeIfPresent([String: TimeInterval].self, forKey: .dailyPlayTime) ?? [:]
        rating = try container.decodeIfPresent(Int.self, forKey: .rating)
        lastPlayed = try container.decodeIfPresent(Date.self, forKey: .lastPlayed)
        lastSessionEndedAt = try container.decodeIfPresent(Date.self, forKey: .lastSessionEndedAt)
        playStatus = try container.decodeIfPresent(GamePlayStatus.self, forKey: .playStatus)
        playStatusUpdatedAt = try container.decodeIfPresent(Date.self, forKey: .playStatusUpdatedAt)
        bangumiSync = try container.decodeIfPresent(BangumiSyncState.self, forKey: .bangumiSync)
    }
}
