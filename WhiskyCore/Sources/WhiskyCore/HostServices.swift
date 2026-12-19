//
//  HostServices.swift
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

@MainActor
public protocol DirectoryPicking {
    func chooseDirectory(initialDirectory: URL?) async -> URL?
}

@MainActor
public protocol TerminalLaunching {
    func openScript(at url: URL) async throws
}

@MainActor
public protocol ProgramUserInteraction {
    var launchMode: LibraryLaunchRequest.Mode { get }
    func showLaunchFailure(programName: String, message: String)
    func decideClipboard(_ snapshot: ClipboardSnapshot) -> ClipboardDecision
}

public struct TerminalLaunchError: LocalizedError, Equatable, Sendable {
    public let message: String
    public init(message: String) {
        self.message = message
    }

    public var errorDescription: String? {
        message
    }
}

public enum TerminalScriptWriter {
    /// Native Terminal.app opens commands asynchronously. The terminal-side
    /// process must acquire the bottle's lease itself before it starts Wine.
    /// The fixed Perl program receives only argv and does not interpret a shell
    /// command. Its parent waits for the foreground Wine loader with the lease.
    public static func guardedWineCommand(
        container: URL, loader: URL, arguments: [String], environment: [String: String]
    ) throws -> String {
        let perl = "/usr/bin/perl"
        guard FileManager.default.isExecutableFile(atPath: perl) else {
            throw TerminalLaunchError(message: "A save-safe Terminal launch is unavailable on this host.")
        }
        let path = container.resolvingSymlinksInPath().standardizedFileURL.path
        let attributes = try FileManager.default.attributesOfItem(atPath: path)
        guard let device = attributes[.systemNumber] as? NSNumber,
              let inode = attributes[.systemFileNumber] as? NSNumber
        else { throw TerminalLaunchError(message: "Cannot identify the container for Terminal launch.") }

        let guardProgram = """
        use Fcntl qw(O_RDONLY O_DIRECTORY O_NOFOLLOW LOCK_SH LOCK_NB);
        use Errno qw(ENOENT);
        my ($path, $device, $inode, @argv) = @ARGV;
        sysopen(my $scope, $path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
            or die "Cannot open the save coordination scope.\n";
        my @identity = stat($scope);
        @identity && $identity[0] == $device && $identity[1] == $inode
            or die "The container moved before Terminal started.\n";
        flock($scope, LOCK_SH | LOCK_NB) or die "A save restore is in progress.\n";
        opendir(my $original, ".") or die "Cannot retain the working directory.\n";
        chdir($scope) or die "Cannot verify interrupted save recovery.\n";
        my @marker = lstat(".maltoria-restore-pending");
        !@marker && $! == ENOENT or die "Recover the interrupted save restore before launching.\n";
        my @removal = lstat(".maltoria-archive-removal-pending");
        !@removal && $! == ENOENT or die "Review the interrupted game removal before launching.\n";
        chdir($original) or die "Cannot restore the working directory.\n";
        my $status = system { "/usr/bin/env" } "/usr/bin/env", @argv;
        exit($status == -1 ? 127 : ($status & 127 ? 128 + ($status & 127) : ($status >> 8)));
        """
        let environmentArgs = environment.keys.sorted().compactMap { key -> String? in
            guard let value = environment[key], !key.isEmpty, !key.contains("="), !key.hasPrefix("-") else {
                return nil
            }
            return key + "=" + value
        }
        let unsetOverrides = environment["WINEDLLOVERRIDES"] == nil ? ["-u", "WINEDLLOVERRIDES"] : []
        let wrapper = [
            "/usr/bin/env",
            "-u",
            "PERL5OPT",
            "-u",
            "PERL5LIB",
            "-u",
            "PERLLIB",
            perl,
            "-e",
            guardProgram,
            "--",
            path,
            device.stringValue,
            inode.stringValue
        ]
        let command = unsetOverrides + environmentArgs + [loader.path] + arguments
        return "exec " + (wrapper + command).map { "'" + $0.replacingOccurrences(of: "'", with: "'\"'\"'") + "'" }
            .joined(separator: " ")
    }

    /// POSIX hosts hand a prepared command to their chosen terminal as an executable script.
    public static func write(
        command: String, directory: URL = FileManager.default.temporaryDirectory
    ) throws -> URL {
        guard directory.isFileURL else { throw CocoaError(.fileWriteUnsupportedScheme) }
        let url = directory.appendingPathComponent("whisky-run-\(UUID().uuidString).sh")
        do {
            try "#!/bin/bash\n\(command)\n".write(to: url, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
            return url
        } catch {
            try? FileManager.default.removeItem(at: url)
            throw error
        }
    }
}
