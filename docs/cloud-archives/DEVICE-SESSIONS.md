# Cloud accounts and interrupted downloads

Cloud accounts are configured per device in **Settings → Cloud accounts**. The
default is session-only. **Remember sign-ins** opts the device into native secure
storage: macOS Keychain (not synchronised) or Linux Secret Service. If the store
is unavailable, sign-in can work for the current session; it does not silently
fall back to plaintext. Cloud clients, grants and this device’s preferences are
not exported in library backups.

| Account role | Current provider permission | Used for |
| --- | --- | --- |
| Google Drive save backups | `drive.appdata` | App-private save backups |
| Google Drive game packages | `drive.file` | Read archives selected in Picker |
| OneDrive Personal save backups | `Files.ReadWrite.AppFolder` | App-folder backups |
| OneDrive Personal game packages | `Files.Read` | Read archives and list supported folders |

OneDrive requests `offline_access` only when remembering the sign-in. Google
Drive uses your desktop OAuth client. OneDrive custom OAuth-client onboarding
is not included: supporting BYOC for personal and work/school tenants would
require separate app registration, redirect and consent validation, and live
account tests. OneDrive works with the Personal client configured in the build.

Changing or disconnecting one account role does not revoke unrelated roles,
unbind game packages, delete saves or remove downloaded files. Turning
**Remember sign-ins** on clears any stale saved vault entries without revoking
an already-active in-memory session; turning it off clears saved entries without
interrupting in-flight downloads. If an old login cannot be erased from a locked
vault, Maltoria blocks that remembered login and shows a retry to finish
removal. A permission change in a provider’s portal can still require you to
sign in again.

**Continue downloads at startup** is off by default. Maltoria runs up to two
downloads for different works at once. For a single work with a multi-part
archive group, Maltoria downloads up to three bound parts concurrently within
the volume's disk-space budget, maintaining independent per-part checkpoints and
resume state. The download panel shows each work separately (with active parts
summarised), while the archive sheet shows every bound part's status. Pausing
waits for the active requests to return and leaves the last verified checkpoints
available for an explicit Resume. Switching offline pauses active downloads, and
switching online does not undo that pause. Queued work can start when the app is
online and a slot is available.

Paused, cancelled, changed-source, invalid-destination, low-space,
sign-in-required and installation-review tasks remain available for manual
action where appropriate. Requests are tied to the recorded version, account,
client and destination. The app verifies cached bytes before showing a
recovered percentage. Restart does not extract or start a game, approve an
installation, or erase the original archive stored in the cloud. Interrupted
registration keeps a receipt; verify the existing copy before choosing to
install again. Successful import can clean only the local temporary downloads
for this import, according to the choice for this task.

## Extracting a downloaded game package

A complete, verified archive group is handled as one input. For a format
that needs a system archive tool, Maltoria copies the group into a private
local workspace, keeps the volumes together, and opens only the entry volume.
It does not extract inside the Google Drive or OneDrive folder or manage the
archive password. Enter any password in the archive tool itself.

If you explicitly selected **Download and install**, the foreground flow can
open that archive tool once while the same task is still visible and its
source and destination are unchanged. A resumed/background task or an
interrupted app session waits for review instead. Seeing a folder with an
executable only makes it a suggested output; Maltoria does not treat the
system opener returning as extraction completion, run a suggested executable,
or register a game without the existing review. Choose from the detected
folders or point Maltoria to the actual result if the tool writes elsewhere.
A restarted app can reopen the review for the exact remembered workspace
without opening the archive tool again.

Once a local install is registered, the offer to clean the download applies to
Maltoria's verified temporary archive copies and recorded external extraction
copies for this task. Pending cleanup state is persisted per task so closing the
panel or restarting keeps the retry available without blocking other works, and
retrying after a partial cleanup is idempotent. It does not erase an extracted
result, an existing game folder, any save, or a cloud original; if Maltoria
cannot prove which copy it owns or a file was replaced, it leaves it in place.

## Artwork and details while installing

The cloud work keeps its selected catalogue identity and a Maltoria-owned
copy of its artwork. Local installation uses that saved information, rather
than searching again. Once the helper confirms the exact local library entry,
registration copies the saved artwork into an independent local cover for that
entry while preserving any local edits, custom cover, or explicit cover reset.
If artwork was unavailable at creation time, a manual cover retry is offered
without automatic background re-searching. Another game with the same title or
folder name is not a match. Older installs without an exact receipt stay
ordinary local entries; Maltoria does not guess which cloud work they belong to.

## Removing an installed cloud game

**Remove from library** keeps local installation files, saves, downloaded
archives and cloud originals. Removing multiple works also only changes the
library. A positively recognized cloud installation can offer to open its
local folder or its existing single-game Saves page. Returning from that page
does not remove anything; removal from the library is a separate choice.
Reinstalling to a path whose prior cloud install directory was removed retires
the stale ownership record only after verifying the recorded identity and live
filesystem state.

This build does not start a local uninstall. It cannot establish an
authoritative, coordinated view of every catalogue that might reference the
same installation. Older versions also did not retain an exact installation
receipt for every game. Neither a matching title nor a path is sufficient
authority to move local files.

If a prior build left a verified interrupted operation, **Cloud archives**
shows the specific attempt and its paths. The app never resolves it
automatically. Review the existing attempt to keep the unmoved installation or
finish bookkeeping for files already moved. If a retained copy is shown, it
still occupies disk space, is not in the operating system's Trash, and can be
opened from its recovery location.
