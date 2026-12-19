# Cloud setup for release maintainers

## Google Drive: user-provided desktop client (BYOC)

Official and fork builds use the same model. No Google OAuth client or secret
is injected by a packaging workflow. Do not add a personal client to Actions,
commit its JSON, or ask a player to send credentials in an issue. Google
Personal mode authorizes only the account that created the client; one
maintainer's personal registration cannot be used as a shared login.

Players who opt in can [set up their own client](GOOGLE-BYOC.md). Save backup
uses `drive.appdata`; the archive picker requests only `drive.file`. These are
separate consent requests and sessions, not one combined permission. Other
players can still use local and offline features without any cloud project.
A future publisher-managed Google login would be a separate product decision,
a different project's registration and a migration plan, not an automatic
upgrade of someone's Personal project.

## OneDrive Personal: publisher-provided public clients (unchanged)

Create distinct desktop public-client registrations that accept personal
Microsoft accounts. Register `http://localhost/oauth/maltoria` as the mobile/
desktop redirect. Request delegated `Files.ReadWrite.AppFolder` for backups;
for archives request `Files.Read` and offline access. No Microsoft client
secret is needed. See [public-client redirects](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url)
and [app-folder permissions](https://learn.microsoft.com/en-us/graph/onedrive-sharepoint-appfolder).

Configure these **repository Actions variables**, not settings in each player's
app:

- `MALTORIA_ONEDRIVE_CLIENT_ID`
- `MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID`

Official promotable builds require both distinct Microsoft IDs. Feature-branch,
PR and fork builds require neither publisher registrations nor provider login.
The packaging check is not proof of working OAuth or verified cloud access.
Validate in the **built packages** using a creator-owned disposable Personal
project for Google and a test personal Microsoft account for OneDrive. Exercise
backup, retrieval, picking, confirmed download, failed/declined authorization
and explicit restore/import boundaries; use synthetic data, never player saves.
