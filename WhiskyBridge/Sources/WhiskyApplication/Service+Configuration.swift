//
//  Service+Configuration.swift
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

// MARK: - Container configuration methods

extension ApplicationService {
    func configurationCall(_ method: String, params: [String: JSONValue]) async throws -> JSONValue {
        switch method {
        case "configuration.schema": return try .array(Self.schemaFields(params).map(Self.describe))
        case "configuration.read":
            let file = try configuration(params)
            return try await Self.encodeValues(file.values(for: Self.fields(params)))
        case "configuration.set": return try await setConfiguration(params)
        case "configuration.setHitodeUserDataSharing": return try await setHitodeUserDataSharing(params)
        default: return try await nativeCall(method, params: params)
        }
    }

    private func setHitodeUserDataSharing(_ params: [String: JSONValue]) async throws -> JSONValue {
        guard AdvRunPlatform.isSupported else {
            throw BridgeFailure("capability_unavailable", "Hitode (adv-run) is only supported on Apple Silicon macOS")
        }
        let container = try workspace.resolve(params)
        let enabled = try params.flag("enabled")
        let resolution: HitodeUserDataSharing.Resolution?
        if let raw = params["resolution"], raw != .null {
            guard let text = raw.string,
                  let parsed = HitodeUserDataSharing.Resolution(rawValue: text)
            else {
                throw BridgeFailure("invalid_params", "Expected resolution keepWine or keepHitode")
            }
            resolution = parsed
        } else {
            resolution = nil
        }
        try requireContainerIdleForHitodeSharing(container)
        let lease = try SaveLaunchLease(container: container)
        defer { withExtendedLifetime(lease) {} }

        guard let field = Self.containerFields.first(where: { $0.id == "shareHitodeUserData" }) else {
            throw BridgeFailure("operation_failed", "shareHitodeUserData configuration field is missing")
        }

        let backupPath: URL?
        if enabled {
            let outcome = try await Task.detached(priority: .userInitiated) {
                try HitodeUserDataSharing.enable(bottleURL: container, resolution: resolution)
            }.value
            switch outcome {
            case let .conflict(summary):
                return .object([
                    "status": .string("conflict"),
                    "conflict": summary.jsonValue()
                ])
            case .alreadyLinked:
                backupPath = nil
            case let .enabled(path):
                backupPath = path
            }
        } else {
            try await Task.detached(priority: .userInitiated) {
                try HitodeUserDataSharing.disable(bottleURL: container)
            }.value
            backupPath = nil
        }

        let file = try configuration(params, containerOnly: true)
        try await file.update(field, to: .boolean(enabled))
        let updatedValues = try await Self.encodeValues(file.values(for: Self.containerFields))
        return .object([
            "status": .string("applied"),
            "enabled": .bool(enabled),
            "backupPath": backupPath.map { .string($0.path) } ?? .null,
            "values": updatedValues
        ])
    }

    private func requireContainerIdleForHitodeSharing(_ container: URL) throws {
        if jobs.hasLifecycleOperation || jobs.isRunningProgram || runtime?.containerIsBusy(container) == true {
            throw BridgeFailure(
                "container_busy",
                "Stop running programs and wait for active bottle tasks to finish before changing Hitode save sharing",
                retryable: true
            )
        }
    }

    private func setConfiguration(_ params: [String: JSONValue]) async throws -> JSONValue {
        let container = try workspace.resolve(params)
        let lease = try SaveLaunchLease(container: container)
        defer { withExtendedLifetime(lease) {} }
        let fieldID = try params.text("field")
        let fields = Self.fields(params)
        guard let field = fields.first(where: { $0.id == fieldID }), let input = params["value"] else {
            throw BridgeFailure("invalid_params", "Unknown field or missing value")
        }
        let value = try Self.decode(input)
        try field.validate(value)
        #if os(Linux)
        guard let supported = field.filtered(for: .linux),
              !ContainerConfiguration.linuxUnavailableFields.contains(fieldID)
        else { throw BridgeFailure("capability_unavailable", "This setting requires a platform host service") }
        try supported.validate(value)
        #endif
        let file = try configuration(params)
        let current = try await file.values(for: fields)
        if current[field.id] != value {
            if params["executable"] == nil, field.id == "shareHitodeUserData", case let .boolean(enabled) = value {
                guard AdvRunPlatform.isSupported else {
                    throw BridgeFailure(
                        "capability_unavailable",
                        "Hitode (adv-run) is only supported on Apple Silicon macOS"
                    )
                }
                try requireContainerIdleForHitodeSharing(container)
                if enabled {
                    let outcome = try await Task.detached(priority: .userInitiated) {
                        try HitodeUserDataSharing.enable(bottleURL: container, resolution: nil)
                    }.value
                    if case .conflict = outcome {
                        throw BridgeFailure(
                            "confirmation_required",
                            "Both Wine and Hitode contain save data; resolve the conflict before enabling sharing"
                        )
                    }
                } else {
                    try await Task.detached(priority: .userInitiated) {
                        try HitodeUserDataSharing.disable(bottleURL: container)
                    }.value
                }
            } else if params["executable"] == nil, field.requires.contains("wine.configuration") {
                guard let native else { throw BridgeFailure(
                    "capability_unavailable",
                    "This setting requires the Wine host adapter"
                ) }
                try await native.configurationChanged(field, value: value, values: current, container: container)
            }
            try await file.update(field, to: value)
        }
        return try await Self.encodeValues(file.values(for: fields))
    }

    private static func encodeValues(_ source: [String: ConfigurationValue]) -> JSONValue {
        var values = source
        #if os(Linux)
        if values["enhancedSync"] == .text("msync") {
            values["enhancedSync"] = .text("esync")
        }
        if values["graphicsBackend"] == .text("d3dMetal") || values["graphicsBackend"] == .text("dxmt") {
            values["graphicsBackend"] = .text("recommended")
        }
        if values["resolutionPreset"] == .text("matchDisplay") {
            values["resolutionPreset"] = .text("r1920x1080")
        }
        #endif
        return .object(values.mapValues(Self.encode))
    }

    private static var containerFields: [ConfigurationField] {
        ContainerConfiguration.fields
    }

    private static func fields(_ params: [String: JSONValue]) -> [ConfigurationField] {
        params["executable"] == nil ? containerFields : ContainerConfiguration.programFields
    }

    private static func schemaFields(_ params: [String: JSONValue]) throws -> [ConfigurationField] {
        let base = fields(params)
        let rawPlatform = params["platform"]?.string ?? ConfigurationPlatform.current.rawValue
        guard let platform = ConfigurationPlatform(rawValue: rawPlatform) else {
            throw BridgeFailure("invalid_params", "Unknown configuration platform: \(rawPlatform)")
        }
        return params["executable"] == nil
            ? ContainerConfiguration.fields(for: platform) : base.compactMap { $0.filtered(for: platform) }
    }

    private nonisolated static func encode(_ value: ConfigurationValue) -> JSONValue {
        switch value {
        case let .boolean(boolean): .bool(boolean)
        case let .integer(integer): .integer(Int64(integer))
        case let .text(text): .string(text)
        }
    }

    private nonisolated static func decode(_ value: JSONValue) throws -> ConfigurationValue {
        switch value {
        case let .bool(boolean): return .boolean(boolean)
        case let .integer(raw):
            guard let integer = Int(exactly: raw) else { break }
            return .integer(integer)
        case let .string(string): return .text(string)
        default: break
        }
        throw BridgeFailure("invalid_params", "Expected a boolean, integer or string setting")
    }

    /// Emits the configuration schema. `titleKey` is the primary display string (a
    /// localization key to be resolved by the client); `title` is only a plain-text fallback.
    private nonisolated static func describe(_ field: ConfigurationField) -> JSONValue {
        var result: [String: JSONValue] = [
            "id": .string(field.id),
            "title": .string(field.title),
            "titleKey": .string(field.titleKey),
            "default": encode(field.defaultValue),
            "requires": .array(field.requires.map(JSONValue.string)),
            "platforms": .array(field.platforms.map(\.rawValue).sorted().map(JSONValue.string))
        ]
        switch field.input {
        case .toggle: result["input"] = .string("toggle")
        case .text: result["input"] = .string("text")
        case let .number(range):
            result["input"] = .string("number")
            result["min"] = .integer(Int64(range.lowerBound))
            result["max"] = .integer(Int64(range.upperBound))
        case let .choice(options):
            result["input"] = .string("choice")
            result["options"] = .array(options.map { option in
                .object([
                    "id": .string(option.id),
                    "title": .string(option.title),
                    "titleKey": .string(option.titleKey),
                    "platforms": .array(option.platforms.map(\.rawValue).sorted().map(JSONValue.string))
                ])
            })
        }
        return .object(result)
    }
}
