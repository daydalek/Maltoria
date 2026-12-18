# Cloud setup for Maltoria release maintainers

Players install the official package, select a provider, and sign in in their system browser. They do not register an OAuth app, set shell variables, enter a client secret, or reuse an account token. A developer build or fork without publisher credentials can still use local ZIP and non-cloud destinations.

## Register once for the publisher

- **Google:** set up Maltoria OAuth branding, verify the website in Search Console, and enable the Drive API. Enable the Google Picker API in the game-archive project as well. Create separate **Desktop app** registrations for save backups (only `drive.appdata`) and selecting game archives (only `drive.file`). Publish the External audience and consent-screen branding. The publisher website must describe the app and link its privacy policy and terms of service. A client still restricted to a test-user list is not a public release configuration. See [desktop OAuth](https://developers.google.com/identity/protocols/oauth2/native-app), [Drive scopes](https://developers.google.com/workspace/drive/api/guides/api-specific-auth) and [desktop Picker](https://developers.google.com/workspace/drive/picker/guides/desktop-mobile-picker).
- **Microsoft:** create distinct public desktop apps that accept personal Microsoft accounts. Register `http://localhost/oauth/maltoria` as the mobile/desktop redirect. Request delegated `Files.ReadWrite.AppFolder` for saves, and delegated `Files.Read` for game archives, with separate consent. Do not create a Microsoft client secret for this flow. See [public-client redirects](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url) and [App Folder](https://learn.microsoft.com/en-us/graph/onedrive-sharepoint-appfolder).

Configure these **repository Actions variables**, not settings in each user's app:

- `MALTORIA_GOOGLE_DRIVE_CLIENT_ID`
- `MALTORIA_GOOGLE_ARCHIVE_CLIENT_ID`
- `MALTORIA_ONEDRIVE_CLIENT_ID`
- `MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID`

Set `MALTORIA_GOOGLE_DRIVE_DESKTOP_SECRET` and `MALTORIA_GOOGLE_ARCHIVE_DESKTOP_SECRET` as **repository Actions secrets**. These are parameters of Google installed-app clients and become discoverable in the shipped desktop binary; they are not server-side credentials. Store them as secrets so the build does not log them. Never supply an OAuth web application secret, test-account password, user access token or refresh token.

Official release packaging checks the configuration before building and embeds the registrations in macOS and Linux binaries. Feature-branch, pull-request and fork builds need no OAuth credentials or provider login. Publish after using a non-author test account to exercise all four independent authorizations in the **built packages**, including Google Picker opening, selection, confirmed download and restore/import boundaries. A passing configuration check confirms presence and basic shape, not working OAuth consent, real provider behavior, or public availability.

For staging, set only your test registrations in a trusted local build environment. Do not submit values in a PR, issue, or chat. Reuse the same public registration across Mac and Linux and across releases; changing the save client changes which app-owned backup namespace is available.
