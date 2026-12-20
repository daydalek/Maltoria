// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation
import WhiskyBridgeProtocol
import WhiskyCore

enum ArchiveRemoval {
    struct Journal: Decodable, Equatable {
        struct Owner: Decodable, Equatable {
            let work: UUID
            let transaction: UUID
            let entry_id: String
            let proof: String
            let container: String
            let library: String
            let directory: String
        }

        let version: Int
        let attempt: UUID
        let owner: Owner
    }

    static func provenance(_ value: JSONValue, node: JSONValue?) throws -> FolderGameLibrary.CloudArchiveInstall {
        guard case let .object(fields) = value,
              let work = fields["work"]?.string.flatMap(UUID.init(uuidString:)),
              let install = fields["install"]?.string.flatMap(UUID.init(uuidString:)),
              let proof = fields["proof"]?.string, proof.utf8.count == 64,
              proof.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
              case let .array(values)? = node, values.count == 2
        else { throw BridgeFailure("invalid_params", "Invalid cloud install provenance") }
        let parts = values.compactMap(\.string)
        guard parts.count == 2, parts.allSatisfy({ UInt64($0) != nil })
        else { throw BridgeFailure("invalid_params", "Invalid installed game identity") }
        return .init(work: work, install: install, proof: proof, gameNode: parts)
    }
}

extension ApplicationService {
    /// No file moves occur in the helper. The worker has the installation and
    /// container leases; the descriptor-bound journal proves that exact owned
    /// directory arrived at its reversible destination before unregistering.
    func removeOwnedArchive(_ params: [String: JSONValue], container: URL) throws -> JSONValue {
        guard let rawAttempt = params["attempt"]?.string, let attempt = UUID(uuidString: rawAttempt)
        else { throw BridgeFailure("invalid_params", "Invalid removal request identity") }
        let rejected = JSONValue.object(["outcome": .string("rejected"), "attempt": .string(rawAttempt)])
        let removed = JSONValue.object(["outcome": .string("removed"), "attempt": .string(rawAttempt)])
        guard let rawEntry = params["entryID"]?.string, let rawOwner = params["cloudProvenance"]
        else { return rejected }
        let folder = try params.path("path").standardizedFileURL
        let library = folder.deletingLastPathComponent()
        let key = FolderGameLibrary.key(for: folder, bottleURL: container)
        guard FolderGameLibrary.entryID(forKey: key, bottleURL: container) == rawEntry else { return rejected }
        let recoveryName = ".maltoria-archive-recovery-" + attempt.uuidString.lowercased()
        let recoveredFolder = library.appendingPathComponent(recoveryName).appendingPathComponent("Recovered game")
        let provenance = try ArchiveRemoval.provenance(rawOwner, node: params["gameNode"])
        let bottle = try ArchiveRegistrationRoot(container, expected: params["containerNode"])
        let destination = try ArchiveRegistrationRoot(library, expected: params["libraryNode"])
        let recovery = try destination.directory(recoveryName)
        try recovery.checkIdentity(expected: params["recoveryNode"])
        let game = try recovery.directory("Recovered game")
        try game.checkIdentity(expected: params["gameNode"])

        func checkStaged() throws {
            try bottle.checkVisible(at: container)
            try destination.checkVisible(at: library)
            try game.checkVisible(at: recoveredFolder)
            try destination.requireAbsent(folder.lastPathComponent)
            let marker: ArchiveRemoval.Journal? = try bottle.load(".maltoria-archive-removal-pending", fallback: nil)
            let pending: ArchiveRemoval.Journal? = try recovery.load("pending.json", fallback: nil)
            guard let marker, marker == pending, marker.version == 1, marker.attempt == attempt,
                  marker.owner.work == provenance.work, marker.owner.transaction == provenance.install,
                  marker.owner.proof == provenance.proof, marker.owner.entry_id == rawEntry,
                  marker.owner.container == container.path,
                  marker.owner.library == library.path || marker.owner.library == ApplicationWorkspace.physicalDirectory(library)?.path,
                  URL(fileURLWithPath: marker.owner.library).appendingPathComponent(folder.lastPathComponent).path == marker.owner.directory
            else { throw BridgeFailure("invalid_params", "Local removal journal does not match the registered game") }
        }
        return try bottle.withLock("Folder Games.json.lock") {
            try checkStaged()
            var catalogue = try bottle.load("Folder Games.json", fallback: FolderGameLibrary())
            guard var existing = catalogue.cloudArchiveInstalls[rawEntry],
                  existing.work == provenance.work, existing.install == provenance.install,
                  existing.proof == provenance.proof, existing.gameNode == provenance.gameNode
            else { return rejected }
            if let removal = existing.removal {
                return removal == attempt ? removed : rejected
            }
            func path(_ stored: String) -> [String] {
                FolderGameLibrary.url(for: stored, bottleURL: container)
                    .resolvingSymlinksInPath().standardizedFileURL.pathComponents
            }
            let original = folder.pathComponents
            let assigned = catalogue.assignedFolders.filter { path($0) == original }
            guard assigned.count == 1 else { return rejected }
            let otherFolders = (catalogue.assignedFolders + catalogue.knownFolders).map(path)
                .filter { $0 != original }
            guard !otherFolders.contains(where: { $0.starts(with: original) || original.starts(with: $0) }),
                  !catalogue.roots.map(path).contains(where: { $0.starts(with: original) })
            else { return rejected }
            catalogue.assignedFolders.removeAll { path($0) == original }
            catalogue.knownFolders.removeAll { path($0) == original }
            catalogue.executables = catalogue.executables.filter { path($0.key) != original }
            catalogue.pendingMetadata = catalogue.pendingMetadata.filter { path($0) != original }
            existing.removal = attempt
            catalogue.cloudArchiveInstalls[rawEntry] = existing
            try checkStaged()
            try bottle.save(catalogue, as: "Folder Games.json")
            // Unknown transport/write outcomes never authorize rollback. The
            // same attempt can obtain this acknowledgement again after reconnect.
            try checkStaged()
            return removed
        }
    }
}
