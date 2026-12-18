# OneDrive Personal as a game archive source

Official packages use [publisher-owned OAuth registration](../cloud-archives/PUBLISHER.md). Players do not configure environment variables.

This is separate from OneDrive save backups. Saving uses an App Folder grant;
importing a game archive uses an explicit read-only Files.Read grant. Microsoft
does not offer a general consumer Graph per-file permission for this native
flow. The app lists only the root or a folder the user opens, and downloads
only the versions the user selected. That is a narrower product behavior than
the cloud permission. Do not imply that Microsoft granted access only to the
selected files.

## Entra configuration (release gate)

Set `MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID` at build or runtime to the client ID
of a separate desktop/public application registration supporting Personal
Microsoft accounts. Register `http://localhost/oauth/maltoria` as its native
redirect. Use delegated `Files.Read` and offline access, not a client secret,
`Files.Read.All`, or any write permission. The `consumers` authority is
deliberate. Archive OAuth is disabled without this separate registration;
the save backup registration never substitutes for it.

Microsoft's [consumer File Picker v8](https://learn.microsoft.com/en-us/onedrive/developer/controls/file-pickers/#onedrive-consumer-configuration)
uses a browser-hosted picker and a consumer read token, not per-file consent.
This app uses a native selector over Graph and requires the same honest
read-access disclosure before opening it.

## Selection and transport

- Select multiple files or explicitly open one folder and confirm its direct
  archive children. The selector never recurses through folders and never
  follows shared-drive shortcut targets.
- A confirmed part is bound to the verified Personal drive ID, file ID, exact
  version ID, display filename, expected byte count, and SHA-256 if Graph has
  one. The application records the selected part order; storage does not infer
  hidden parts. Changes between selection and verification fail closed.
- Downloads target [version content](https://learn.microsoft.com/en-us/graph/api/driveitemversion-get-contents?view=graph-rest-1.0),
  not the mutable current file. Only a validated consumer storage host receives
  the signed URL and Range, never the Graph token. Chunks require exact HTTP
  206, Content-Range and byte count, including the total length. A 200 response
  to a Range request is rejected, not inserted into a partial file.
- Version/length checks precede resumed reads. If a provider deletes the bound
  version or cannot expose it, stop and require reselection. The app does not
  download the current revision instead. Presigned URLs stay in-memory only,
  cache briefly, and are reacquired after a CDN authorization failure.

Before advertising support, test desktop consent with an isolated OneDrive
Personal account on macOS and Linux, folder navigation, a real multipart ZIP or
7z set, cancellation and resume, replacing/deleting the original, and a
different account. Mocked ranges and consent URLs do not establish live
provider/account behavior.
