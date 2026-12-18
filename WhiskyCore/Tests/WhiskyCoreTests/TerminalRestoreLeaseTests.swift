//
//  TerminalRestoreLeaseTests.swift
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
import Testing
@testable import WhiskyCore
#if os(Linux)
import Glibc
#elseif os(macOS)
import Darwin
#endif

@Test func guardedTerminalCommandPreservesArgumentsAndRespectsRestoreLease() throws {
    let temporary = FileManager.default.temporaryDirectory.appendingPathComponent("terminal lease ' 日本語 \(UUID())")
    try FileManager.default.createDirectory(at: temporary, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: temporary) }
    let text = "ready: '準備完了'"
    let command = try TerminalScriptWriter.guardedWineCommand(
        container: temporary,
        loader: URL(fileURLWithPath: "/usr/bin/printf"),
        arguments: ["%s", text],
        environment: [:]
    )
    let script = try TerminalScriptWriter.write(command: command, directory: temporary)

    func run() throws -> (Int32, String) {
        let process = Process()
        let output = Pipe()
        process.executableURL = URL(fileURLWithPath: "/bin/bash")
        process.arguments = [script.path]
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        try process.run()
        let result = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return (process.terminationStatus, String(decoding: result, as: UTF8.self))
    }

    let descriptor = open(temporary.path, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
    try #require(descriptor >= 0)
    defer { close(descriptor) }
    try #require(flock(descriptor, LOCK_EX | LOCK_NB) == 0)
    let blocked = try run()
    #expect(blocked.0 != 0)
    #expect(blocked.1.isEmpty)
    try #require(flock(descriptor, LOCK_UN) == 0)

    let marker = temporary.appendingPathComponent(".maltoria-restore-pending")
    try Data().write(to: marker)
    let pending = try run()
    #expect(pending.0 != 0)
    #expect(pending.1.isEmpty)
    try FileManager.default.removeItem(at: marker)

    let allowed = try run()
    #expect(allowed.0 == 0)
    #expect(allowed.1 == text)
}
