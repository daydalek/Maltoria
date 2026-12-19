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
unbind game packages, delete saves or remove downloaded files. If an old login
cannot be erased from a locked vault, Maltoria blocks that remembered login
and shows a retry to finish removal. A permission change in a provider’s portal
can still require you to sign in again.

**Continue downloads at startup** is off by default. Maltoria runs up to two
downloads for different works at once. The download panel shows each work
separately. Pausing waits for the current request to return and leaves the last
verified checkpoint available for an explicit Resume. Switching offline pauses
active downloads, and switching online does not undo that pause. Queued work
can start when the app is online and a slot is available.

Paused, cancelled, changed-source, invalid-destination, low-space,
sign-in-required and installation-review tasks remain available for manual
action where appropriate. Requests are tied to the recorded version, account,
client and destination. The app verifies cached bytes before showing a
recovered percentage. Restart does not extract or start a game, approve an
installation, or erase the original archive stored in the cloud. Interrupted
registration keeps a receipt; verify the existing copy before choosing to
install again. Successful import can clean only the local temporary downloads
for this import, according to the choice for this task.
