//
//  LauncherDetector.swift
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

private extension LauncherType {
    /// Executables that ship with (or install) the Steam client itself.
    ///
    /// Steam detection must not be a substring match on "steam": Steam
    /// emulator loaders (`SmartSteamLoader.exe`), and games with Steam in
    /// their name or install directory are not the client and must stay in
    /// the game library.
    static let steamClientExecutables: Set<String> = [
        "steam.exe",
        "steamsetup.exe",
        "steamwebhelper.exe",
        "steamservice.exe",
        "steamerrorreporter.exe",
        "steamerrorreporter64.exe",
        "steam_monitor.exe",
        "steamsysinfo.exe",
        "steamxboxutil.exe",
        "gameoverlayui.exe",
        "gameoverlayui64.exe"
    ]

    /// Exact executable names of the other storefront clients.
    static let hikariFieldClientExecutables: Set<String> = [
        "hikari field client.exe"
    ]

    /// The storefront client an executable belongs to when its exact name
    /// identifies one. Steam's check also excludes the games Steam installed
    /// under `steamapps/common`.
    static func exactClientType(filename: String, path: String) -> LauncherType? {
        // Windows-style URLs can keep backslashes in `path`; normalize them
        // so the executable name and the library check work on both hosts.
        let normalizedPath = path.replacingOccurrences(of: "\\", with: "/")
        let executableName = normalizedPath.split(separator: "/").last.map(String.init) ?? filename
        let isLibraryGame = normalizedPath.contains("steamapps/common")
        if !isLibraryGame, steamClientExecutables.contains(executableName) {
            return .steam
        }
        if hikariFieldClientExecutables.contains(executableName) {
            return .hikariField
        }
        return nil
    }
}

public extension LauncherType {
    /// Detects a known launcher from an executable's filename and path.
    ///
    /// Detection is case-insensitive and purely string-based. Steam and
    /// Hikari Field Client are matched by the client's own executable names,
    /// never by an arbitrary keyword substring: a SmartSteamEmu loader or a
    /// Steam-named game is not the client. Executables under
    /// `steamapps/common` are games bought on Steam, not the Steam client:
    /// they skip the Steam check and fall through to the other launcher
    /// heuristics (a Rockstar title in a Steam library still detects
    /// Rockstar), otherwise detecting as no launcher at all.
    ///
    /// - Parameter url: The URL to the Windows executable file.
    /// - Returns: The detected launcher type, or `nil` if no launcher detected.
    static func detect(from url: URL) -> LauncherType? {
        let filename = url.lastPathComponent.lowercased()
        let path = url.path.lowercased()

        // Clients with exact executable names come first; the remaining
        // launchers use their path heuristics below.
        if let client = exactClientType(filename: filename, path: path) {
            return client
        }

        // Rockstar Games Launcher detection
        // Be specific about generic "launcher.exe" to avoid false positives
        if filename.contains("rockstar") ||
            filename.contains("launcherpatcher") ||
            path.contains("rockstar games") ||
            path.contains("rockstar games launcher") ||
            (filename == "launcher.exe" &&
                (path.contains("rockstar games") || path.contains("social club"))) {
            return .rockstar
        }

        // EA App / Origin detection
        if filename.contains("eadesktop") ||
            filename.contains("eaapp") ||
            filename.contains("origin.exe") ||
            path.contains("/ea app/") ||
            path.contains("\\ea app\\") ||
            path.contains("/origin/") {
            return .eaApp
        }

        // Epic Games Store detection
        if filename.contains("epicgames") ||
            filename.contains("epiclauncher") ||
            filename.contains("epicwebhelper") ||
            path.contains("/epic games/") ||
            path.contains("\\epic games\\") {
            return .epicGames
        }

        // Ubisoft Connect detection
        if filename.contains("ubisoft") ||
            filename.contains("uplay") ||
            filename.contains("upc.exe") ||
            path.contains("/ubisoft") {
            return .ubisoft
        }

        // Battle.net detection
        if filename.contains("battle.net") ||
            filename.contains("battlenet") ||
            path.contains("/battle.net/") ||
            path.contains("\\battle.net\\") {
            return .battleNet
        }

        // Paradox Launcher detection
        // Be specific to avoid false positives
        if filename.contains("paradox launcher") ||
            filename.contains("paradoxlauncher") ||
            path.contains("paradox launcher") ||
            ((filename == "launcher.exe" || filename == "launcher") &&
                path.contains("paradox interactive")) {
            return .paradox
        }

        return nil
    }
}
