//
//  BangumiCollectionClient.swift
//  WhiskyMetadata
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
import WhiskyCore
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

public struct BangumiUserProfile: Codable, Equatable, Sendable {
    public let id: Int
    public let username: String
    public let nickname: String
    public let avatarURL: String?

    public init(id: Int, username: String, nickname: String, avatarURL: String? = nil) {
        self.id = id
        self.username = username
        self.nickname = nickname
        self.avatarURL = avatarURL
    }
}

public struct BangumiSubjectCollection: Codable, Equatable, Sendable {
    public let subjectID: String
    public let status: GamePlayStatus
    public let rate: Int
    public let comment: String?
    public let updatedAt: String?
    public let isPrivate: Bool

    public init(
        subjectID: String,
        status: GamePlayStatus,
        rate: Int = 0,
        comment: String? = nil,
        updatedAt: String? = nil,
        isPrivate: Bool = false
    ) {
        self.subjectID = subjectID
        self.status = status
        self.rate = rate
        self.comment = comment
        self.updatedAt = updatedAt
        self.isPrivate = isPrivate
    }

    /// Bangumi uses 0 for unrated and 1...10 for rated entries.
    public var normalizedRating: Int? {
        (1 ... 10).contains(rate) ? rate : nil
    }

    /// Trimmed non-empty comment string, or `nil` when absent/blank.
    public var normalizedComment: String? {
        BangumiCommentMerger.normalize(comment)
    }
}

public enum BangumiSyncError: Error, Equatable, Sendable, LocalizedError {
    case tokenMissing
    case tokenInvalid(String?)
    case missingScope(scope: String?, detail: String?)
    case emailUnverified(String?)
    case invalidSubjectID
    case rateLimited(retryAfter: TimeInterval?)
    case offline
    case httpError(Int, String?)
    case networkError(String)

    public var code: String {
        switch self {
        case .tokenMissing: "token_missing"
        case .tokenInvalid: "token_expired"
        case let .missingScope(scope, _):
            if scope == "read:collection" {
                "scope_missing_read"
            } else if scope == "write:collection" {
                "scope_missing_write"
            } else {
                "scope_missing"
            }
        case .emailUnverified: "email_unverified"
        case .invalidSubjectID: "invalid_subject_id"
        case .rateLimited: "rate_limited"
        case .offline: "offline"
        case .httpError: "http_error"
        case .networkError: "network_error"
        }
    }

    public var isAuthFailure: Bool {
        switch self {
        case .tokenMissing, .tokenInvalid, .missingScope, .emailUnverified: true
        case .invalidSubjectID, .rateLimited, .offline, .httpError, .networkError: false
        }
    }

    public var errorDescription: String? {
        switch self {
        case .tokenMissing:
            "Bangumi access token is not configured"
        case let .tokenInvalid(detail):
            detail ?? "Bangumi access token is invalid or expired"
        case let .missingScope(scope, detail):
            if let scope {
                "Bangumi access token is missing required scope: \(scope)"
            } else {
                detail ?? "Bangumi access token lacks required collection permissions"
            }
        case let .emailUnverified(detail):
            detail ?? "Bangumi account email must be verified before using authenticated APIs"
        case .invalidSubjectID:
            "Invalid Bangumi subject ID"
        case let .rateLimited(retryAfter):
            if let seconds = retryAfter {
                "Bangumi API rate limited; retry after \(Int(ceil(seconds)))s"
            } else {
                "Bangumi API rate limited"
            }
        case .offline:
            "Offline mode is enabled"
        case let .httpError(status, detail):
            detail.map { "Bangumi API HTTP \(status): \($0)" } ?? "Bangumi API HTTP \(status)"
        case let .networkError(detail):
            detail
        }
    }
}

public enum BangumiMergeDecision: Equatable, Sendable {
    case noChange
    case inSync(GamePlayStatus)
    case pullRemote(GamePlayStatus)
    case pushLocal(GamePlayStatus)
    case conflict(local: GamePlayStatus, remote: GamePlayStatus)
}

public enum BangumiStatusMerger {
    /// Deterministic 3-way merge between local status, last synced base status,
    /// and current remote Bangumi status.
    public static func merge(
        local: GamePlayStatus?,
        synced: GamePlayStatus?,
        remote: GamePlayStatus?
    ) -> BangumiMergeDecision {
        switch (local, remote) {
        case (nil, nil):
            return .noChange
        case let (local?, nil):
            return .pushLocal(local)
        case let (nil, remote?):
            return .pullRemote(remote)
        case let (local?, remote?):
            if local == remote {
                return .inSync(remote)
            }
            if synced == local {
                // Local did not change since last sync; remote moved ahead.
                return .pullRemote(remote)
            }
            if synced == remote {
                // Remote did not change since last sync; local moved ahead.
                return .pushLocal(local)
            }
            return .conflict(local: local, remote: remote)
        }
    }
}

public enum BangumiRatingMergeDecision: Equatable, Sendable {
    case noChange
    case inSync(Int)
    case pullRemote(Int?)
    case pushLocal(Int?)
    case conflict(local: Int?, remote: Int?)
}

public enum BangumiRatingMerger {
    /// Deterministic 3-way merge for 1...10 ratings (`nil` = unrated / Bangumi `rate == 0`).
    public static func merge(
        local: Int?,
        synced: Int?,
        remote: Int?
    ) -> BangumiRatingMergeDecision {
        let localValue = local.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        let syncedValue = synced.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        let remoteValue = remote.flatMap { (1 ... 10).contains($0) ? $0 : nil }
        switch (localValue, remoteValue) {
        case (nil, nil):
            return .noChange
        case let (value?, nil):
            return localOnly(value, synced: syncedValue)
        case let (nil, value?):
            return remoteOnly(value, synced: syncedValue)
        case let (value?, other?):
            return bothPresent(local: value, remote: other, synced: syncedValue)
        }
    }

    private static func localOnly(_ value: Int, synced: Int?) -> BangumiRatingMergeDecision {
        if synced == nil { return .pushLocal(value) }
        if synced == value { return .pullRemote(nil) }
        return .conflict(local: value, remote: nil)
    }

    private static func remoteOnly(_ value: Int, synced: Int?) -> BangumiRatingMergeDecision {
        if synced == nil { return .pullRemote(value) }
        if synced == value { return .pushLocal(nil) }
        return .conflict(local: nil, remote: value)
    }

    private static func bothPresent(
        local: Int, remote: Int, synced: Int?
    ) -> BangumiRatingMergeDecision {
        if local == remote { return .inSync(remote) }
        if synced == local { return .pullRemote(remote) }
        if synced == remote { return .pushLocal(local) }
        return .conflict(local: local, remote: remote)
    }
}

public enum BangumiCommentMergeDecision: Equatable, Sendable {
    case noChange
    case inSync(String)
    case pullRemote(String?)
    case pushLocal(String?)
    case conflict(local: String?, remote: String?)
}

public enum BangumiCommentMerger {
    public static func normalize(_ raw: String?) -> String? {
        guard let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty
        else {
            return nil
        }
        return trimmed
    }

    /// Deterministic 3-way merge for notes <-> Bangumi comment.
    public static func merge(
        local: String?,
        synced: String?,
        remote: String?
    ) -> BangumiCommentMergeDecision {
        let localValue = normalize(local)
        let syncedValue = normalize(synced)
        let remoteValue = normalize(remote)
        switch (localValue, remoteValue) {
        case (nil, nil):
            return .noChange
        case let (value?, nil):
            return localOnly(value, synced: syncedValue)
        case let (nil, value?):
            return remoteOnly(value, synced: syncedValue)
        case let (value?, other?):
            return bothPresent(local: value, remote: other, synced: syncedValue)
        }
    }

    private static func localOnly(_ value: String, synced: String?) -> BangumiCommentMergeDecision {
        if synced == nil { return .pushLocal(value) }
        if synced == value { return .pullRemote(nil) }
        return .conflict(local: value, remote: nil)
    }

    private static func remoteOnly(_ value: String, synced: String?) -> BangumiCommentMergeDecision {
        if synced == nil { return .pullRemote(value) }
        if synced == value { return .pushLocal(nil) }
        return .conflict(local: nil, remote: value)
    }

    private static func bothPresent(
        local: String, remote: String, synced: String?
    ) -> BangumiCommentMergeDecision {
        if local == remote { return .inSync(remote) }
        if synced == local { return .pullRemote(remote) }
        if synced == remote { return .pushLocal(local) }
        return .conflict(local: local, remote: remote)
    }
}

/// Client for Bangumi API v0 game collection bidirectional sync.
public struct BangumiCollectionClient: Sendable {
    public static let defaultBaseURL = URL(string: "https://api.bgm.tv") ?? URL(fileURLWithPath: "/")
    public static let userAgent = "daydalek/Maltoria (https://github.com/daydalek/Maltoria)"
    private static let gameSubjectType = 4
    private static let pageLimit = 50
    private static let maxPages = 100

    let baseURL: URL
    let session: URLSession
    let networkAccess: MetadataNetworkAccess
    let token: String?

    public init(
        token: String?,
        session: URLSession = .shared,
        baseURL: URL = Self.defaultBaseURL,
        networkAccess: @escaping MetadataNetworkAccess
    ) {
        let trimmed = token?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.token = (trimmed?.isEmpty == false) ? trimmed : nil
        self.session = session
        self.baseURL = baseURL
        self.networkAccess = networkAccess
    }

    public func verifyToken() async throws -> BangumiUserProfile {
        let accessToken = try requireToken()
        try await requireOnline()
        let url = baseURL.appendingPathComponent("v0/me")
        let (data, response) = try await perform(request(url: url, method: "GET", token: accessToken))
        if response.statusCode == 200 {
            let decoded = try decodeJSON(BangumiMeResponse.self, from: data)
            return BangumiUserProfile(
                id: decoded.id,
                username: decoded.username,
                nickname: decoded.nickname,
                avatarURL: decoded.avatar?.medium ?? decoded.avatar?.small ?? decoded.avatar?.large
            )
        }
        throw classifyError(status: response.statusCode, data: data, response: response, expectedScope: nil)
    }

    /// Probes `read:collection` permission by requesting 1 game collection entry.
    public func probeReadCollection(username: String) async throws -> Bool {
        let accessToken = try requireToken()
        try await requireOnline()
        guard let encodedUser = username.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed),
              var components = URLComponents(
                  url: baseURL.appendingPathComponent("v0/users/\(encodedUser)/collections"),
                  resolvingAgainstBaseURL: false
              )
        else {
            throw BangumiSyncError.networkError("Invalid Bangumi username")
        }
        components.queryItems = [
            URLQueryItem(name: "subject_type", value: String(Self.gameSubjectType)),
            URLQueryItem(name: "limit", value: "1"),
            URLQueryItem(name: "offset", value: "0")
        ]
        guard let url = components.url else {
            throw BangumiSyncError.networkError("Could not build collections URL")
        }
        let (data, response) = try await perform(request(url: url, method: "GET", token: accessToken))
        if response.statusCode == 200 {
            return true
        }
        throw classifyError(
            status: response.statusCode,
            data: data,
            response: response,
            expectedScope: "read:collection"
        )
    }

    /// Fetches a single subject's collection state. Returns `nil` when the user
    /// has not collected the subject on Bangumi (HTTP 404).
    public func fetchCollection(username: String, subjectID: String) async throws -> BangumiSubjectCollection? {
        let accessToken = try requireToken()
        let normalizedID = try validateSubjectID(subjectID)
        try await requireOnline()
        guard let encodedUser = username.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) else {
            throw BangumiSyncError.networkError("Invalid Bangumi username")
        }
        let url = baseURL.appendingPathComponent("v0/users/\(encodedUser)/collections/\(normalizedID)")
        let (data, response) = try await perform(request(url: url, method: "GET", token: accessToken))
        if response.statusCode == 404 {
            return nil
        }
        if response.statusCode == 200 {
            let decoded = try decodeJSON(BangumiCollectionItemResponse.self, from: data)
            guard let status = GamePlayStatus(bangumiCollectionType: decoded.type) else {
                return nil
            }
            return BangumiSubjectCollection(
                subjectID: String(decoded.subjectID),
                status: status,
                rate: decoded.rate ?? 0,
                comment: BangumiCommentMerger.normalize(decoded.comment),
                updatedAt: decoded.updatedAt,
                isPrivate: decoded.isPrivate ?? false
            )
        }
        throw classifyError(
            status: response.statusCode,
            data: data,
            response: response,
            expectedScope: "read:collection"
        )
    }

    /// Fetches all game (`subject_type=4`) collections for `username`.
    public func fetchAllGameCollections(username: String) async throws -> [BangumiSubjectCollection] {
        let accessToken = try requireToken()
        try await requireOnline()
        guard let encodedUser = username.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) else {
            throw BangumiSyncError.networkError("Invalid Bangumi username")
        }
        var results: [BangumiSubjectCollection] = []
        var offset = 0
        for _ in 0 ..< Self.maxPages {
            try Task.checkCancellation()
            let page = try await fetchCollectionPage(
                encodedUser: encodedUser,
                offset: offset,
                accessToken: accessToken
            )
            for item in page.data {
                guard let status = GamePlayStatus(bangumiCollectionType: item.type) else { continue }
                results.append(BangumiSubjectCollection(
                    subjectID: String(item.subjectID),
                    status: status,
                    rate: item.rate ?? 0,
                    comment: BangumiCommentMerger.normalize(item.comment),
                    updatedAt: item.updatedAt,
                    isPrivate: item.isPrivate ?? false
                ))
            }
            offset += page.data.count
            if page.data.isEmpty || offset >= page.total {
                break
            }
        }
        return results
    }

    private func fetchCollectionPage(
        encodedUser: String,
        offset: Int,
        accessToken: String
    ) async throws -> BangumiCollectionPageResponse {
        guard var components = URLComponents(
            url: baseURL.appendingPathComponent("v0/users/\(encodedUser)/collections"),
            resolvingAgainstBaseURL: false
        )
        else {
            throw BangumiSyncError.networkError("Could not build collections URL")
        }
        components.queryItems = [
            URLQueryItem(name: "subject_type", value: String(Self.gameSubjectType)),
            URLQueryItem(name: "limit", value: String(Self.pageLimit)),
            URLQueryItem(name: "offset", value: String(offset))
        ]
        guard let url = components.url else {
            throw BangumiSyncError.networkError("Could not build collections URL")
        }
        let (data, response) = try await perform(request(url: url, method: "GET", token: accessToken))
        guard response.statusCode == 200 else {
            throw classifyError(
                status: response.statusCode,
                data: data,
                response: response,
                expectedScope: "read:collection"
            )
        }
        return try decodeJSON(BangumiCollectionPageResponse.self, from: data)
    }

    /// Upserts ONLY the collection `type` (play status) so existing Bangumi
    /// rating, comment, tags, and privacy flags are preserved untouched.
    public func upsertCollectionStatus(subjectID: String, status: GamePlayStatus) async throws {
        _ = try await upsertCollection(
            subjectID: subjectID,
            status: status,
            rating: nil,
            includeRating: false,
            comment: nil,
            includeComment: false
        )
    }

    /// Upserts play status (`type`), rating (`rate`: 1...10 or 0 to clear), and/or
    /// short review (`comment`: string or empty string to clear).
    /// Uses `POST` when `status` is provided, or `PATCH` when updating only rating/comment
    /// on an existing collection (returns `false` if Bangumi responds 404).
    @discardableResult
    public func upsertCollection(
        subjectID: String,
        status: GamePlayStatus?,
        rating: Int?,
        includeRating: Bool,
        comment: String? = nil,
        includeComment: Bool = false
    ) async throws -> Bool {
        guard status != nil || includeRating || includeComment else { return false }
        let accessToken = try requireToken()
        let normalizedID = try validateSubjectID(subjectID)
        try await requireOnline()
        let url = baseURL.appendingPathComponent("v0/users/-/collections/\(normalizedID)")
        let method = (status != nil) ? "POST" : "PATCH"
        var req = request(url: url, method: method, token: accessToken)
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let ratePayload: Int? = includeRating ? (rating.flatMap { (1 ... 10).contains($0) ? $0 : nil } ?? 0) : nil
        let commentPayload: String? = includeComment ? (BangumiCommentMerger.normalize(comment) ?? "") : nil
        let payload = BangumiCollectionUpdatePayload(
            type: status?.bangumiCollectionType,
            rate: ratePayload,
            comment: commentPayload
        )
        req.httpBody = try JSONEncoder().encode(payload)
        let (data, response) = try await perform(req)
        if response.statusCode == 200 || response.statusCode == 202 || response.statusCode == 204 {
            return true
        }
        if method == "PATCH", response.statusCode == 404 {
            return false
        }
        throw classifyError(
            status: response.statusCode,
            data: data,
            response: response,
            expectedScope: "write:collection"
        )
    }

    private func requireToken() throws -> String {
        guard let token, !token.isEmpty else {
            throw BangumiSyncError.tokenMissing
        }
        return token
    }

    private func validateSubjectID(_ raw: String) throws -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, UInt64(trimmed) != nil else {
            throw BangumiSyncError.invalidSubjectID
        }
        return trimmed
    }

    private func requireOnline() async throws {
        do {
            try await networkAccess()
        } catch {
            throw BangumiSyncError.offline
        }
    }

    private func request(url: URL, method: String, token: String) -> URLRequest {
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.timeoutInterval = 15
        req.setValue(Self.userAgent, forHTTPHeaderField: "User-Agent")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return req
    }

    private func perform(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let (data, response): (Data, URLResponse)
        do {
            (data, response) = try await session.data(for: request)
        } catch let urlError as URLError where urlError.code == .notConnectedToInternet {
            throw BangumiSyncError.offline
        } catch {
            throw BangumiSyncError.networkError(error.localizedDescription)
        }
        guard let http = response as? HTTPURLResponse else {
            throw BangumiSyncError.networkError("Invalid HTTP response")
        }
        return (data, http)
    }

    private func decodeJSON<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        do {
            return try JSONDecoder().decode(type, from: data)
        } catch {
            throw BangumiSyncError.networkError("Unexpected Bangumi response: \(error.localizedDescription)")
        }
    }

    private func classifyError(
        status: Int,
        data: Data,
        response: HTTPURLResponse,
        expectedScope: String?
    ) -> BangumiSyncError {
        let detail = parseErrorDetail(data)
        let lowered = (detail ?? "").lowercased()
        let mentionsEmail = lowered.contains("email") && (lowered.contains("verif") || lowered.contains("confirm"))
            || lowered.contains("验证邮箱") || lowered.contains("邮箱未验证")
        if mentionsEmail {
            return .emailUnverified(detail)
        }
        switch status {
        case 401:
            return .tokenInvalid(detail)
        case 403:
            if lowered.contains("write:collection") {
                return .missingScope(scope: "write:collection", detail: detail)
            }
            if lowered.contains("read:collection") {
                return .missingScope(scope: "read:collection", detail: detail)
            }
            return .missingScope(scope: expectedScope, detail: detail)
        case 429:
            return .rateLimited(retryAfter: PublicGameMetadataProvider.parseRetryAfter(
                response.value(forHTTPHeaderField: "Retry-After")
            ))
        default:
            return .httpError(status, detail)
        }
    }

    private func parseErrorDetail(_ data: Data) -> String? {
        guard !data.isEmpty else { return nil }
        if let decoded = try? JSONDecoder().decode(BangumiErrorResponse.self, from: data) {
            let parts = [decoded.title, decoded.description]
                .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
            if !parts.isEmpty {
                return parts.joined(separator: ": ")
            }
        }
        guard let raw = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty
        else { return nil }
        return String(raw.prefix(200))
    }
}

private struct BangumiMeResponse: Decodable {
    struct Avatar: Decodable {
        let large: String?
        let medium: String?
        let small: String?
    }

    let id: Int
    let username: String
    let nickname: String
    let avatar: Avatar?
}

private struct BangumiCollectionItemResponse: Decodable {
    let subjectID: Int
    let type: Int
    let rate: Int?
    let comment: String?
    let updatedAt: String?
    let isPrivate: Bool?

    enum CodingKeys: String, CodingKey {
        case subjectID = "subject_id"
        case type
        case rate
        case comment
        case updatedAt = "updated_at"
        case isPrivate = "private"
    }
}

private struct BangumiCollectionPageResponse: Decodable {
    let data: [BangumiCollectionItemResponse]
    let total: Int
}

private struct BangumiCollectionUpdatePayload: Encodable {
    let type: Int?
    let rate: Int?
    let comment: String?

    enum CodingKeys: String, CodingKey {
        case type
        case rate
        case comment
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        if let type {
            try container.encode(type, forKey: .type)
        }
        if let rate {
            try container.encode(rate, forKey: .rate)
        }
        if let comment {
            try container.encode(comment, forKey: .comment)
        }
    }
}

private struct BangumiErrorResponse: Decodable {
    let title: String?
    let description: String?
}
