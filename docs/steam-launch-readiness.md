# Steam launch readiness

The macOS and Linux game libraries launch the Windows Steam client inside the
selected Wine Bottle. They share Steam session log parsing and process ownership
rules in `WhiskyCore`. `WhiskyCmd launch` uses the macOS launch adapter. A Steam
process or an accepted Wine invocation is not proof that a game has started.

## Sequence

1. Find/start Windows Steam in the selected bottle.
2. Wait for that Steam session's UI initialization and successful login, or
   explicit offline-mode evidence. Cold starts require a new session marker.
3. Send `steam.exe -applaunch <appid>` without copying an executable's arguments.
4. Confirm a matching game process in the same bottle. Only then report success.

After ten seconds of readiness waiting, show this bottle's Windows Steam window
to expose login/connection prompts. Steam process startup allows 150 seconds;
subsequent readiness times out after 180 seconds; game
process confirmation allows 120 seconds. Library cards show the current phase.
Their context menu can cancel a pending Steam launch without stopping the client
or terminating a game. Concurrent library launches share client startup; cancelling
one does not cancel the others.

## Conservative retry

Record a console-log cursor before sending the request. A new GameAction for the
App ID is an acknowledgement, including cloud/statistics synchronization. Such a
request is never resent, even if the game exits between process polls. Without an
acknowledgement, recheck readiness, receipt and process state, and allow at most
one retry. Missing, truncated or rotated logs suppress automatic retries.

## Evidence and limitations

Cold-start process waiting first requires a new bootstrap session in the selected
bottle, then confirms `steam.exe` through the Unicode Windows process snapshot.
Host process names remain diagnostic information. Registry imports capture output
to temporary files and complete when the import command itself exits, with a
120-second limit and checked exit status. This lets cold-boot services retain their
inherited output handles while launch preparation advances. The same path serves
DLL overrides, GPU/audio settings and font aliases. Game output streaming keeps
its existing lifecycle. Registry logs retain command details, captured output and
exit status.

A cold-prefix probe reproduced the original wait: `reg import` exited successfully
in about 1.4 seconds, while snapshot polling kept its output pipes open throughout
a 22-second observation. A quiet control reached EOF in about 4.5 seconds. The
regression checks command completion while a descendant retains output handles,
and checks that Steam's cold-start polling waits for a new bootstrap marker.

There is no authenticated Steam IPC readiness API integrated here. The production
probe conservatively uses observed Steam log markers, bounded to 512 KiB per
file. Timestamps are compared only within Steam's log timeline, not against the
macOS clock. Old login/UI markers before the most recent bootstrap session do
not count. Log contents and account identifiers are not emitted by the probe.

The current client's online markers were observed during the Stella of The End
investigation. Offline-mode markers are covered by fixtures but still require a
live offline-mode test; future Steam versions may use different markers. Missing
or unrecognized evidence times out and exposes the Steam window rather than
silently treating a process as ready. This is not a guarantee that every Steam
version's offline mode is recognized.

On Linux, `inotify` wakes the Bottle's process observer when Steam appends a
game process event. On macOS the observer uses `DispatchSource`. Log records are
hints, not proof: the observer checks the App ID and Windows PID against a fresh
Bottle-local process snapshot, with periodic reconciliation as a fallback.
Steam ownership evidence can identify executables below the shallow library scan.
Games that exit before a process can be observed are not automatically relaunched
after an acknowledgement. This feature does not control native Linux Steam or Proton.

Run `swift test --package-path WhiskyKit --filter Steam` on macOS and
`swift test --package-path WhiskyBridge --filter LinuxSteamLaunchTests` on Linux.
The Linux fixtures exercise the platform watcher and launch sequencing without a
real Steam account. A real cold start must be tested after the user has closed
the game and Steam normally; do not terminate an active play session to test it.
