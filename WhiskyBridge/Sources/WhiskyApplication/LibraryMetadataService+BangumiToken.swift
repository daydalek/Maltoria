//
//  LibraryMetadataService+BangumiToken.swift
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
import WhiskyTranslation

extension LibraryMetadataService {
    static let bangumiTokenMethods = [
        "metadata.bangumiToken.status",
        "metadata.bangumiToken.set",
        "metadata.bangumiToken.delete"
    ]

    func loadBangumiAccessToken() async -> String? {
        guard let bangumiCredentials else { return nil }
        guard let raw = try? await bangumiCredentials.secret(for: BangumiAccessCredentials.reference) else {
            return nil
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    func bangumiToken(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        guard let bangumiCredentials else {
            throw BridgeFailure("credential_unavailable", "Credential storage is unavailable")
        }
        do {
            switch method {
            case "metadata.bangumiToken.status":
                let hasToken = try await bangumiCredentials.hasSecret(for: BangumiAccessCredentials.reference)
                return try await tokenStatus(hasToken, store: bangumiCredentials)
            case "metadata.bangumiToken.set":
                let key = try params.text("key").trimmingCharacters(in: .whitespacesAndNewlines)
                guard !key.isEmpty else {
                    throw BridgeFailure("invalid_params", "Expected a nonempty string: key")
                }
                try await bangumiCredentials.store(key, for: BangumiAccessCredentials.reference)
                bangumiAccessToken = key
                return try await tokenStatus(true, store: bangumiCredentials)
            case "metadata.bangumiToken.delete":
                let hasToken = try await bangumiCredentials.hasSecret(for: BangumiAccessCredentials.reference)
                if hasToken {
                    try await bangumiCredentials.remove(reference: BangumiAccessCredentials.reference)
                }
                bangumiAccessToken = nil
                return .object([
                    "deleted": .bool(hasToken),
                    "hasToken": .bool(false),
                    "storage": .string(await bangumiCredentials.availability().rawValue)
                ])
            default:
                throw BridgeFailure("method_unavailable", "Native method is unavailable")
            }
        } catch let failure as BridgeFailure {
            throw failure
        } catch let error as TranslationError {
            throw BridgeFailure("credential_unavailable", error.localizedDescription)
        } catch {
            throw BridgeFailure("credential_unavailable", "Secure credential storage is unavailable")
        }
    }

    private func tokenStatus(_ hasToken: Bool, store: any CredentialStore) async throws -> JSONValue {
        .object([
            "hasToken": .bool(hasToken),
            "storage": .string(await store.availability().rawValue)
        ])
    }
}
