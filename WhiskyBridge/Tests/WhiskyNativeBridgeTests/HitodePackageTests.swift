//
//  HitodePackageTests.swift
//  WhiskyNativeBridgeTests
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
import Testing
@testable import WhiskyApplication
import WhiskyKit

/// Run only with the pinned, digest-checked release fetched by HitodeIntegration.yml.
@Test(.enabled(if: ProcessInfo.processInfo.environment["HITODE_FIXTURE"] != nil))
func hitodePackagedRuntime() throws {
    let env = ProcessInfo.processInfo.environment
    let fixture = try URL(fileURLWithPath: #require(env["HITODE_FIXTURE"]))
    let data = try Data(contentsOf: fixture.appendingPathComponent("adv-run-manifest.json"))
    let release = try JSONDecoder().decode(AdvRunDistribution.ReleaseManifest.self, from: data)
    try AdvRunDistribution.validateManifest(release)
    try #require(release.schemaVersion == 2 && release.tag == env["HITODE_TAG"])
    let files = FileManager.default
    let root = files.temporaryDirectory.appendingPathComponent("Hitode 测试 \(UUID())")
    defer { try? files.removeItem(at: root) }
    let installed = try AdvRunInstaller.stageAndActivate(
        managedRoot: root.appendingPathComponent("adv-run"),
        manifest: .init(
            version: release.version,
            tag: release.tag,
            cliSHA256: #require(release.cliSHA256),
            wineRuntimeSHA256: release.wineRuntimeSHA256,
            wine64RuntimeSHA256: release.wine64RuntimeSHA256
        ),
        populateCLI: { target in
            let name = AdvRunDistribution.cliArchiveName(version: release.version)
            try Tar.untar(tarBall: fixture.appendingPathComponent(name), toURL: target)
        },
        populateWine: { target in
            try Tar.untar(
                tarBall: fixture.appendingPathComponent(AdvRunDistribution.wineRuntimeAssetName),
                toURL: target
            )
        },
        populateWine64: { target in
            try Tar.untar(
                tarBall: fixture.appendingPathComponent(AdvRunDistribution.wine64RuntimeAssetName),
                toURL: target
            )
        }
    )
    for (arch, code): (String, Int32) in [("i686", 32), ("x86_64", 64)] {
        let process = Process()
        process.executableURL = installed.executableURL
        process.arguments = AdvRunCommandBuilder.arguments(
            installation: installed, settings: AdvRunSettings(), programLocale: "en",
            dataDir: root.appendingPathComponent(arch), executableURL: fixture.appendingPathComponent("\(arch).exe"),
            extraArguments: ""
        ) + ["--headless", "--seconds", "20"]
        try process.run()
        process.waitUntilExit()
        #expect(process.terminationReason == .exit && process.terminationStatus == code)
    }
}
