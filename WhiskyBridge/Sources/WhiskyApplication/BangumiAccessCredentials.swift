//
//  BangumiAccessCredentials.swift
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
import WhiskyTranslation

public enum BangumiAccessCredentials {
    public static let reference = "access-token"

    public static func platform() -> any CredentialStore {
        #if canImport(Security)
        KeychainCredentialStore(service: "com.daydalek.Maltoria.bangumi")
        #elseif os(Linux)
        SecretServiceCredentialStore(
            service: "com.daydalek.Maltoria.bangumi",
            label: "Maltoria Bangumi access token"
        )
        #else
        SessionOnlyCredentialStore()
        #endif
    }
}
