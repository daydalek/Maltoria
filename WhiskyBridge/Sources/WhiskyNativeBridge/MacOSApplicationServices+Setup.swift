//
//  MacOSApplicationServices+Setup.swift
//  WhiskyNativeBridge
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
import WhiskyApplication
import WhiskyBridgeProtocol
import WhiskyCore
import WhiskyKit

// MARK: - WhiskyWine runtime setup

extension MacOSApplicationServices {
    /// `setup.status` answers immediately; `setup.install` downloads the
    /// published runtime in a job so the helper stays responsive.
    func setupCall(
        _ method: String,
        params: [String: JSONValue]
    ) async throws -> JSONValue {
        switch method {
        case "setup.status":
            return self.setupStatus()
        case "setup.gptk.status":
            return await Task.detached(priority: .utility) {
                if HostArchitecture.isAppleSilicon {
                    // Status reads stand in for the old settings page's task:
                    // a runtime install clears Libraries and takes a deployed
                    // payload with it, so the store redeploys here.
                    GPTKImporter.deployStoredPayloadIfCapable()
                }
                return Self.gptkStatus()
            }.value
        case "setup.gptk.import":
            guard HostArchitecture.isAppleSilicon else {
                throw BridgeFailure(
                    "unsupported_architecture",
                    "Game Porting Toolkit (D3DMetal) requires Apple Silicon"
                )
            }
            let url = try params.path("path")
            return try await Task.detached(priority: .userInitiated) {
                var mountsToDetach: [URL] = []
                defer {
                    for mount in mountsToDetach.reversed() {
                        GPTKDiskImage.detach(mount)
                    }
                }
                do {
                    let resolved = try GPTKDiskImage.resolvePayload(at: url)
                    mountsToDetach = resolved.mounts
                    let payload = try GPTKImporter.validatePayload(at: resolved.libRoot)
                    _ = try GPTKImporter.importPayload(payload)
                    if GPTKImporter.isRuntimeGPTKCapable() {
                        try GPTKImporter.deployStoredPayload()
                    }
                    return Self.gptkStatus()
                } catch {
                    throw BridgeFailure("import_failed", error.localizedDescription)
                }
            }.value
        case "setup.gptk.remove":
            return try await Task.detached(priority: .userInitiated) {
                try GPTKImporter.removeDeployedPayload()
                try GPTKImporter.removeStore()
                return Self.gptkStatus()
            }.value
        case "setup.checkUpdate":
            // `shouldUpdateWhiskyWine` reads the shared `checkWhiskyWineUpdates`
            // default, so the frontend's persisted toggle is honoured here.
            return try jobs.start(name: "setup.checkUpdate") {
                $0(.object(["stage": .string("checking")]))
                let result = await WhiskyWineInstaller.shouldUpdateWhiskyWine()
                return .object([
                    "updateAvailable": .bool(result.0),
                    "remoteVersion": .string(String(result.1)),
                    "localVersion": WhiskyWineInstaller.whiskyWineVersion()
                        .map { JSONValue.string(String($0)) } ?? .null
                ])
            }
        case "setup.installRosetta":
            guard HostArchitecture.isAppleSilicon else {
                throw BridgeFailure(
                    "unsupported_architecture",
                    "Rosetta 2 is only needed on Apple Silicon Macs"
                )
            }
            return try jobs.start(name: "setup.installRosetta") { progress in
                progress(.object(["stage": .string("rosetta")]))
                let installed = try await Rosetta2.installRosetta()
                guard installed else {
                    throw BridgeFailure("install_failed", "Rosetta 2 installation did not complete")
                }
                return .object(["installed": .bool(true)])
            }
        case "setup.install":
            return try await installWineRuntime(params: params)
        case "setup.advrun.status", "setup.advrun.setDirectory":
            var requested = false
            if AdvRunPlatform.supportsLocalDirectory {
                let local = try HitodeDirectory.call(method, params: params, preferences: hitodePreferences)
                if local.object?["customDirectory"]?.string != nil { return local }
                requested = local.object?["win64"]?.bool == true
            } else if method == "setup.advrun.setDirectory" {
                throw BridgeFailure("capability_unavailable", "Hitode requires Apple Silicon")
            }
            return await Task.detached(priority: .utility) { [requested] in
                Self.advRunStatusValue(Self.currentAdvRunStatus(), requested: requested)
            }.value
        case "setup.advrun.install":
            return try await installAdvRunRuntime(params: params)
        case "setup.advrun.checkUpdate":
            return try await checkAdvRunUpdate(params: params)
        case "setup.advrun.remove":
            return try await Task.detached(priority: .userInitiated) {
                try Self.removeAdvRun()
            }.value
        default:
            throw BridgeFailure("method_unavailable", "Native method is unavailable")
        }
    }

    /// Downloads, verifies and installs the published Wine runtime in a job so
    /// progress events keep flowing to the frontend.
    private func installWineRuntime(params: [String: JSONValue]) async throws -> JSONValue {
        try jobs.start(name: "setup.install") { progress in
            progress(.object(["stage": .string("checking")]))
            let manifest = try await DistributionConfig.fetchWineManifest(useCache: false)
            let url = try DistributionConfig.librariesURL(for: manifest)

            // Skip the download when the installed runtime is already current.
            let force = params["force"].map {
                if case .bool(true) = $0 {
                    true
                } else {
                    false
                }
            } ?? false
            if !force, WhiskyWineInstaller.isWhiskyWineInstalled(),
               let local = WhiskyWineInstaller.whiskyWineVersion(), !(local < manifest.version) {
                // A current runtime can still hold no GPTK payload when
                // Libraries was replaced outside this path.
                await Task.detached(priority: .utility) {
                    _ = GPTKImporter.deployStoredPayloadIfCapable()
                }.value
                return self.setupStatus()
            }

            // A previously fetched archive whose hash still verifies
            // skips the download entirely.
            var archive = await Self.reusableArchive(sha256: manifest.sha256)
            if archive == nil {
                progress(.object(["stage": .string("downloading")]))
                archive = try await Self.downloadArchive(from: url) { received, total in
                    progress(.object([
                        "stage": .string("downloading"),
                        "received": .integer(received),
                        "total": .integer(total)
                    ]))
                }
            }
            guard let archive else {
                throw BridgeFailure("download_failed", "Wine runtime download produced no archive")
            }
            if let expected = manifest.sha256 {
                progress(.object(["stage": .string("verifying")]))
                // Hashed off the main actor — the archive is well over a
                // hundred megabytes.
                let matches = await Task.detached(priority: .userInitiated) {
                    WhiskyWineInstaller.sha256(ofFileAt: archive) == expected
                }.value
                guard matches else {
                    ResumableDownloader.discardArtifacts(at: archive)
                    throw BridgeFailure(
                        "checksum_mismatch",
                        "Downloaded Wine runtime failed its SHA-256 check"
                    )
                }
            }

            try Task.checkCancellation()
            try NetworkSettings.requireNetwork()
            progress(.object(["stage": .string("installing")]))
            // Extraction is synchronous and can take a while; keep the
            // helper's actor free so `jobs.get` keeps answering.
            let installed = try await Task.detached(priority: .userInitiated) {
                try WhiskyWineInstaller.install(from: archive)
                WhiskyWineInstaller.cleanupTarball(at: archive)
                let installed = WhiskyWineInstaller.isWhiskyWineInstalled()
                if installed {
                    // The install replaced Libraries, so any deployed GPTK
                    // payload went with it; the store outlives it and
                    // redeploys here.
                    GPTKImporter.deployStoredPayloadIfCapable()
                }
                return installed
            }.value
            guard installed else {
                throw BridgeFailure(
                    "install_failed",
                    "The Wine runtime was extracted but is not usable"
                )
            }
            return self.setupStatus()
        }
    }

    /// Where the runtime archive is cached. A stable location lets
    /// interrupted downloads resume across retries and relaunches.
    private nonisolated static var archiveDestination: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appending(path: Bundle.whiskyBundleIdentifier)
            .appending(path: "RuntimeDownload")
            .appending(path: "Libraries.tar.gz")
    }

    /// Returns the cached archive when its SHA-256 still matches the manifest;
    /// clears a stale one so the next download starts clean.
    private nonisolated static func reusableArchive(sha256 expected: String?) async -> URL? {
        let archive = archiveDestination
        guard let expected,
              FileManager.default.fileExists(atPath: archive.path(percentEncoded: false))
        else { return nil }
        let matches = await Task.detached(priority: .userInitiated) {
            WhiskyWineInstaller.sha256(ofFileAt: archive) == expected
        }.value
        if matches {
            return archive
        }
        ResumableDownloader.discardArtifacts(at: archive)
        return nil
    }

    /// Downloads the archive to disk, resuming interrupted transfers and
    /// retrying transient failures. Runs off the main actor so a saturated
    /// connection can't starve other requests; byte progress hops onto the
    /// main actor at most a few times per second.
    private nonisolated static func downloadArchive(
        from url: URL,
        progress: @escaping @MainActor @Sendable (Int64, Int64) -> Void
    ) async throws -> URL {
        let destination = archiveDestination
        let config = URLSessionConfiguration.ephemeral
        config.waitsForConnectivity = true
        config.timeoutIntervalForRequest = 60
        let downloader = ResumableDownloader(sessionConfiguration: config)
        let gate = ProgressReportGate()
        do {
            try await downloader.download(from: url, to: destination, progress: { update in
                guard gate.shouldReport() else { return }
                let received = update.bytesOnDisk
                let total = update.expectedBytes ?? 0
                Task { @MainActor in progress(received, total) }
            })
        } catch let ResumableDownloadError.httpStatus(code, _) {
            throw BridgeFailure("download_failed", "Wine runtime download returned HTTP \(code)")
        }
        let size = Int64((try? destination.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0)
        await progress(size, size)
        return destination
    }

    private func setupStatus() -> JSONValue {
        let installed = WhiskyWineInstaller.isWhiskyWineInstalled()
        let version = WhiskyWineInstaller.whiskyWineVersion().map { version in
            "\(version.major).\(version.minor).\(version.patch)"
        }
        // Registered external engines count toward "a usable Wine exists":
        // containers bound to them work without the managed runtime, so the
        // UI must not force the managed install flow on their account.
        let externalUsable = engineStore.list().contains {
            !$0.isManaged && $0.isAvailable
        }
        return .object([
            "installed": .bool(installed),
            "managedInstalled": .bool(installed),
            "anyEngineAvailable": .bool(installed || externalUsable),
            "version": version.map(JSONValue.string) ?? .null,
            "path": .string(WhiskyWineInstaller.applicationFolder.path),
            "rosettaInstalled": .bool(Rosetta2.isRosettaInstalled),
            "appleSilicon": .bool(HostArchitecture.isAppleSilicon)
        ])
    }

    private nonisolated static func gptkStatus() -> JSONValue {
        let record = GPTKImporter.storedRecord()
        let capable = HostArchitecture.isAppleSilicon && GPTKImporter.isRuntimeGPTKCapable()
        let deployed = GPTKImporter.isDeployed()
        var unverified = false
        var failureReason: String?
        if record != nil {
            let verdict = GPTKImporter.verifyStoredPayload()
            if case let .failed(reason) = verdict {
                unverified = true
                failureReason = reason
            }
        }
        return .object([
            "installed": .bool(record != nil),
            "version": record.map { JSONValue.string($0.gptkVersion) } ?? .null,
            "deployed": .bool(deployed),
            "capable": .bool(capable),
            "unverified": .bool(unverified),
            "error": failureReason.map(JSONValue.string) ?? .null
        ])
    }

    private nonisolated static func currentAdvRunStatus() -> AdvRunRuntimeStatus {
        AdvRunInstaller.status(
            downloadConfigured: AdvRunDistribution.isDownloadConfigured,
            repository: AdvRunDistribution.repository
        )
    }

    private nonisolated static func advRunStatusValue(
        _ status: AdvRunRuntimeStatus, requested: Bool = HitodeDirectory.managedWin64Requested
    ) -> JSONValue {
        .object([
            "supported": .bool(status.supported),
            "installed": .bool(status.installed),
            "version": status.version.map(JSONValue.string) ?? .null,
            "path": status.path.map(JSONValue.string) ?? .null,
            "source": status.source.map(JSONValue.string) ?? .null,
            "managed": .bool(status.managed),
            "win64": .bool(requested),
            "managedInstalled": .bool(status.managedInstalled),
            "downloadConfigured": .bool(status.downloadConfigured),
            "repository": .string(status.repository)
        ])
    }

    /// Downloads, verifies, and atomically installs/updates the Hitode `adv-run`
    /// CLI and companion Wine 11 runtime in a background job so byte-level
    /// progress keeps flowing to the frontend.
    private func installAdvRunRuntime(params: [String: JSONValue]) async throws -> JSONValue {
        guard AdvRunPlatform.isSupported else {
            throw BridgeFailure(
                "unsupported_platform",
                AdvRunInstaller.InstallError.unsupportedPlatform.localizedDescription
            )
        }
        guard AdvRunDistribution.isDownloadConfigured else {
            throw BridgeFailure(
                "release_unavailable",
                AdvRunInstaller.InstallError.downloadPlaceholderNotConfigured(
                    repository: AdvRunDistribution.repository
                ).localizedDescription
            )
        }
        let force = params["force"]?.bool == true

        return try jobs.start(name: "setup.advrun.install") { progress in
            progress(.object(["stage": .string("checking")]))
            let archives = try await Self.advRunArchives()
            let manifest = archives.manifest
            let cliSHA256 = archives.cliHash
            let wineSHA256 = archives.wineHash

            let managedRoot = AdvRunRuntimeLocator.defaultInstallRoot()
            let existing = AdvRunInstaller.installedManifest(in: managedRoot)
            let wants64 = HitodeDirectory.managedWin64Requested || existing?.wine64RuntimeSHA256 != nil
            let wine64Hash = wants64 ? manifest.wine64RuntimeSHA256 : nil
            if let existing, AdvRunInstaller.compareVersions(existing.version, manifest.version) == .orderedDescending {
                return Self.advRunStatusValue(Self.currentAdvRunStatus())
            }
            guard !wants64 || wine64Hash != nil else {
                throw BridgeFailure("release_unavailable", "The selected channel does not provide Wine64")
            }
            if !force, AdvRunInstaller.isManagedCurrent(
                managedRoot: managedRoot,
                remoteVersion: manifest.version,
                remoteCLISHA256: cliSHA256,
                remoteWineSHA256: wineSHA256,
                remoteWine64SHA256: wine64Hash
            ) {
                return Self.advRunStatusValue(Self.currentAdvRunStatus())
            }

            let cliArchive = try await Self.fetchVerifiedAdvRunArchive(
                url: archives.cliURL,
                filename: AdvRunDistribution.cliArchiveName(version: manifest.version),
                expectedSHA256: cliSHA256,
                label: "Hitode CLI",
                downloadStage: "downloading",
                verifyStage: "verifying",
                progress: progress
            )

            let reuseExistingWine = !force && AdvRunInstaller.canReuseWineDist(
                in: managedRoot,
                expectedSHA256: wineSHA256
            )
            let wineArchive: URL? = if reuseExistingWine {
                nil
            } else {
                try await Self.fetchVerifiedAdvRunArchive(
                    url: archives.wineURL,
                    filename: AdvRunDistribution.wineRuntimeAssetName,
                    expectedSHA256: wineSHA256,
                    label: "Hitode Wine 11 runtime",
                    downloadStage: "downloading_wine",
                    verifyStage: "verifying_wine",
                    progress: progress
                )
            }

            let wine64Archive: URL? = if let hash = wine64Hash,
                                         let url = manifest.wine64RuntimeDownloadURL.flatMap(URL.init(string:)),
                                         force || AdvRunInstaller
                                         .managedWine64(in: managedRoot, matching: hash) == nil {
                try await Self.fetchVerifiedAdvRunArchive(
                    url: url, filename: AdvRunDistribution.wine64RuntimeAssetName, expectedSHA256: hash,
                    label: "Hitode Wine64", downloadStage: "downloading_wine",
                    verifyStage: "verifying_wine", progress: progress
                )
            } else {
                nil
            }
            try Task.checkCancellation()
            progress(.object(["stage": .string("installing")]))

            let installedManifest = AdvRunInstalledManifest(
                version: manifest.version,
                tag: manifest.tag,
                cliSHA256: cliSHA256,
                wineRuntimeSHA256: wineSHA256,
                wine64RuntimeSHA256: wine64Hash
            )
            try await Task.detached(priority: .userInitiated) {
                do {
                    _ = try AdvRunInstaller.stageAndActivate(
                        managedRoot: managedRoot,
                        manifest: installedManifest,
                        populateCLI: { binDir in
                            try Tar.untar(tarBall: cliArchive, toURL: binDir)
                        },
                        populateWine: wineArchive.map { archive in
                            { stagingRoot in
                                try Tar.untar(tarBall: archive, toURL: stagingRoot)
                            }
                        },
                        populateWine64: wine64Archive.map { archive in
                            { stagingRoot in try Tar.untar(tarBall: archive, toURL: stagingRoot) }
                        }
                    )
                } catch {
                    throw BridgeFailure("install_failed", error.localizedDescription)
                }
                WhiskyWineInstaller.cleanupTarball(at: cliArchive)
                if let wine64Archive { WhiskyWineInstaller.cleanupTarball(at: wine64Archive) }
                if let wineArchive {
                    WhiskyWineInstaller.cleanupTarball(at: wineArchive)
                }
            }.value

            return Self.advRunStatusValue(Self.currentAdvRunStatus())
        }
    }

    private struct AdvRunArchives: Sendable {
        let manifest: AdvRunDistribution.ReleaseManifest
        let cliURL: URL
        let wineURL: URL
        let cliHash: String
        let wineHash: String
    }

    private nonisolated static func advRunArchives() async throws -> AdvRunArchives {
        do {
            let manifest = try await AdvRunDistribution.fetchCompatibleManifest(
                useCache: false, beta: ProcessInfo.processInfo.environment["MALTORIA_HITODE_BETA"] == "1"
            )
            guard let cliHash = manifest.cliSHA256, let wineHash = manifest.wineRuntimeSHA256 else {
                throw AdvRunDistribution.ManifestError.invalidManifest
            }
            return try AdvRunArchives(
                manifest: manifest,
                cliURL: AdvRunDistribution.cliDownloadURL(for: manifest),
                wineURL: AdvRunDistribution.wineRuntimeDownloadURL(for: manifest),
                cliHash: cliHash,
                wineHash: wineHash
            )
        } catch let error as AdvRunDistribution.ManifestError {
            switch error {
            case .notConfigured, .httpStatus(404):
                throw BridgeFailure("release_unavailable", error.localizedDescription)
            case .httpStatus, .invalidManifest:
                throw BridgeFailure("download_failed", error.localizedDescription)
            }
        }
    }

    private nonisolated static func fetchVerifiedAdvRunArchive(
        url: URL,
        filename: String,
        expectedSHA256: String,
        label: String,
        downloadStage: String,
        verifyStage: String,
        progress: @escaping @MainActor @Sendable (JSONValue) -> Void
    ) async throws -> URL {
        let destination = advRunArchiveDestination(filename: filename)
        var archive = await reusableArchive(at: destination, sha256: expectedSHA256)
        if archive == nil {
            await progress(.object(["stage": .string(downloadStage)]))
            archive = try await downloadArchive(
                from: url,
                to: destination,
                label: label
            ) { received, total in
                progress(.object([
                    "stage": .string(downloadStage),
                    "received": .integer(received),
                    "total": .integer(total)
                ]))
            }
        }
        guard let archive else {
            throw BridgeFailure("download_failed", "\(label) download produced no archive")
        }
        await progress(.object(["stage": .string(verifyStage)]))
        let matches = await Task.detached(priority: .userInitiated) {
            WhiskyWineInstaller.sha256(ofFileAt: archive) == expectedSHA256
        }.value
        guard matches else {
            ResumableDownloader.discardArtifacts(at: archive)
            throw BridgeFailure(
                "checksum_mismatch",
                "Downloaded \(label) archive failed its SHA-256 check"
            )
        }
        return archive
    }

    private nonisolated static func advRunArchiveDestination(filename: String) -> URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appending(path: Bundle.whiskyBundleIdentifier)
            .appending(path: "AdvRunDownload")
            .appending(path: filename)
    }

    private nonisolated static func reusableArchive(at archive: URL, sha256 expected: String?) async -> URL? {
        guard let expected,
              FileManager.default.fileExists(atPath: archive.path(percentEncoded: false))
        else { return nil }
        let matches = await Task.detached(priority: .userInitiated) {
            WhiskyWineInstaller.sha256(ofFileAt: archive) == expected
        }.value
        if matches {
            return archive
        }
        ResumableDownloader.discardArtifacts(at: archive)
        return nil
    }

    private nonisolated static func downloadArchive(
        from url: URL,
        to destination: URL,
        label: String,
        progress: @escaping @MainActor @Sendable (Int64, Int64) -> Void
    ) async throws -> URL {
        let config = URLSessionConfiguration.ephemeral
        config.waitsForConnectivity = true
        config.timeoutIntervalForRequest = 60
        let downloader = ResumableDownloader(sessionConfiguration: config)
        let gate = ProgressReportGate()
        do {
            try await downloader.download(from: url, to: destination, progress: { update in
                guard gate.shouldReport() else { return }
                let received = update.bytesOnDisk
                let total = update.expectedBytes ?? 0
                Task { @MainActor in progress(received, total) }
            })
        } catch let ResumableDownloadError.httpStatus(code, _) {
            throw BridgeFailure("download_failed", "\(label) download returned HTTP \(code)")
        }
        let size = Int64((try? destination.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0)
        await progress(size, size)
        return destination
    }

    private func checkAdvRunUpdate(params: [String: JSONValue]) async throws -> JSONValue {
        let status = Self.currentAdvRunStatus()
        guard status.supported else {
            throw BridgeFailure(
                "unsupported_platform",
                AdvRunInstaller.InstallError.unsupportedPlatform.localizedDescription
            )
        }
        guard status.downloadConfigured else {
            return .object([
                "updateAvailable": .bool(false),
                "downloadConfigured": .bool(false),
                "repository": .string(status.repository),
                "localVersion": status.version.map(JSONValue.string) ?? .null,
                "remoteVersion": .null
            ])
        }
        let automatic: Bool = params["automatic"].map {
            if case .bool(true) = $0 {
                true
            } else {
                false
            }
        } ?? false
        let useCache: Bool = params["useCache"].map {
            if case .bool(true) = $0 {
                true
            } else {
                false
            }
        } ?? automatic

        let managedRoot = AdvRunRuntimeLocator.defaultInstallRoot()
        if automatic,
           !status.managedInstalled || !NetworkSettings.shouldCheckWineUpdates() {
            return .object([
                "updateAvailable": .bool(false),
                "downloadConfigured": .bool(true),
                "repository": .string(status.repository),
                "localVersion": status.version.map(JSONValue.string) ?? .null,
                "remoteVersion": .null
            ])
        }

        let manifest: AdvRunDistribution.ReleaseManifest
        do {
            manifest = try await AdvRunDistribution.fetchCompatibleManifest(
                useCache: useCache, beta: ProcessInfo.processInfo.environment["MALTORIA_HITODE_BETA"] == "1"
            )
        } catch let error as AdvRunDistribution.ManifestError {
            switch error {
            case .notConfigured, .httpStatus(404):
                throw BridgeFailure("release_unavailable", error.localizedDescription)
            case .httpStatus, .invalidManifest:
                throw BridgeFailure("download_failed", error.localizedDescription)
            }
        } catch {
            throw BridgeFailure("download_failed", error.localizedDescription)
        }

        let managedVersion = AdvRunInstaller.installedManifest(in: managedRoot)?.version ?? status.version
        let managedInstalled = AdvRunRuntimeLocator.locate(
            environment: ["PATH": ""],
            managedRoot: managedRoot
        ) != nil
        let updateAvailable = if managedInstalled {
            AdvRunInstaller.isUpdateAvailable(
                managedRoot: managedRoot,
                remoteVersion: manifest.version,
                remoteCLISHA256: manifest.cliSHA256 ?? "",
                remoteWineSHA256: manifest.wineRuntimeSHA256,
                remoteWine64SHA256: HitodeDirectory.managedWin64Requested ||
                    AdvRunInstaller.installedManifest(in: managedRoot)?.wine64RuntimeSHA256 != nil
                    ? manifest.wine64RuntimeSHA256 : nil
            )
        } else {
            !automatic
        }
        return .object([
            "updateAvailable": .bool(updateAvailable),
            "downloadConfigured": .bool(true),
            "repository": .string(status.repository),
            "localVersion": managedVersion.map(JSONValue.string) ?? .null,
            "remoteVersion": .string(manifest.version)
        ])
    }

    private nonisolated static func removeAdvRun() throws -> JSONValue {
        do {
            let before = currentAdvRunStatus()
            let after = try AdvRunInstaller.removeManagedInstallation(
                downloadConfigured: AdvRunDistribution.isDownloadConfigured,
                repository: AdvRunDistribution.repository
            )
            var value = advRunStatusValue(after)
            if case var .object(object) = value {
                object["removed"] = .bool(before.managedInstalled && !after.managedInstalled)
                value = .object(object)
            }
            return value
        } catch let error as AdvRunInstaller.InstallError {
            switch error {
            case .unsupportedPlatform:
                throw BridgeFailure("unsupported_platform", error.localizedDescription)
            case .downloadPlaceholderNotConfigured:
                throw BridgeFailure("release_unavailable", error.localizedDescription)
            case .missingBinaryAfterExtraction, .incompleteWineRuntime, .activationFailed:
                throw BridgeFailure("operation_failed", error.localizedDescription)
            }
        }
    }
}

/// Rate-limits download progress hops onto the main actor: `shouldReport()`
/// returns `true` at most four times per second.
private final class ProgressReportGate: @unchecked Sendable {
    private let lock = NSLock()
    private var lastReport = Date.distantPast

    func shouldReport(now: Date = Date()) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard now.timeIntervalSince(lastReport) > 0.25 else { return false }
        lastReport = now
        return true
    }
}
