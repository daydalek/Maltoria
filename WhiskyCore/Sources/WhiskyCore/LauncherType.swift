//
//  LauncherType.swift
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

/// Storefront clients that launch the games they install.
///
/// These are the clients Maltoria lists under Launchers instead of the game
/// library and gives client-specific compatibility settings. A product earns
/// a case here only when it is the storefront client itself; game launchers
/// and wrappers (Steam emulators, locale launchers) are launched as games.
/// Detection uses exact executable names for clients that can be confused
/// with other software; see ``detect(from:)``.
public enum LauncherType: String, Codable, CaseIterable, Sendable, Identifiable {
    /// Valve Steam platform
    case steam = "Steam"
    /// Rockstar Games Launcher
    case rockstar = "Rockstar Games Launcher"
    /// Electronic Arts App (formerly Origin)
    case eaApp = "EA App"
    /// Epic Games Store launcher
    case epicGames = "Epic Games Store"
    /// Ubisoft Connect (formerly Uplay)
    case ubisoft = "Ubisoft Connect"
    /// Blizzard Battle.net launcher
    case battleNet = "Battle.net"
    /// Paradox Launcher
    case paradox = "Paradox Launcher"
    /// HIKARI FIELD CLIENT storefront client
    case hikariField = "Hikari Field Client"

    public var id: String {
        rawValue
    }

    /// Display name for the launcher.
    public var displayName: String {
        switch self {
        case .steam:
            "Steam"
        case .rockstar:
            "Rockstar Games Launcher"
        case .eaApp:
            "EA App"
        case .epicGames:
            "Epic Games Store"
        case .ubisoft:
            "Ubisoft Connect"
        case .battleNet:
            "Battle.net"
        case .paradox:
            "Paradox Launcher"
        case .hikariField:
            "Hikari Field Client"
        }
    }
}

public extension LauncherType {
    /// Whether this launcher is known to use the clipboard for multiplayer features.
    var usesClipboard: Bool {
        switch self {
        case .steam, .epicGames, .battleNet:
            true
        default:
            false
        }
    }

    /// Extra command-line switches this client needs when Wine starts it.
    ///
    /// Hikari Field Client is an Electron app. Under Wine's macOS driver, a
    /// separate Chromium GPU process cannot present to the main process's
    /// window, leaving the client area blank white. `--in-process-gpu` keeps
    /// ANGLE/D3D11 rendering in the main process alongside DXVK (without
    /// `--disable-gpu`, which disables hardware compositing and leaves a white
    /// window), while `--no-sandbox` and `--disable-gpu-sandbox` avoid Windows
    /// sandbox failures under Wine. These switches belong to the client's own
    /// executable only, never to the games it starts.
    var launchArguments: [String] {
        switch self {
        case .hikariField:
            ["--no-sandbox", "--in-process-gpu", "--disable-gpu-sandbox"]
        default:
            []
        }
    }
}
