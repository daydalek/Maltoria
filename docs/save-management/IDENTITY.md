# Save identities and rebinding

Names, scraper bindings, account names and paths are not global game IDs. An
installation has its own UUID; each backend/account scope has its own set UUID
and each pinned folder has its own location UUID. Copying a game into another
bottle creates a separate installation on the first pin. Changing its title,
scraping provider or binding does not move its history.

In **Library Saves**, select one profile and choose **Link to an installation**
to inspect its association. Choose from installed entries, check the source,
target bottle, executable/entry and backend, then confirm. Relinking to a new
installation clears the physical folder assignments of the moved installation
(including custom folders); history is preserved. Choose and confirm each
folder separately under **Assign folders**. Assignments never create a target
directory or copy/delete game files. A target already associated with a
different installation is rejected rather than merged. An archive from another
device initially has no local targets. Read-only M0 histories have no backend
evidence: use the Restore tab to map them to an explicitly selected local
profile instead of turning hints in an old manifest into write permissions.

The matching metadata contains the literal bindings for all known and unknown
providers, original/display title, developer, container label and launch Steam
App ID. The latter is independent of the scraped Steam binding. The current
helper resolves the executable and configured backend (including native engine,
shared/independent Hitode or explicit Hitode data directory) on demand.
Unavailable helpers, malformed configurations and missing containers must not
silently become Wine profiles. A configured sharing preference alone never
proves that two files are physically shared.

A logical root names a purpose such as game directory, Documents, Saved Games,
Roaming, Local, LocalLow, Steam userdata or container. It has a relative path.
Custom locations keep a label, not a remote write target. Local registry
selection and canonical destination are stored separately; if a link has
changed since confirmation, the next read fails rather than following it.
Account isolation is based on an actual matching Steam userdata path or an
explicitly selected profile, not a scraper ID. Pinning folders belonging to a
second Steam account selects a separate profile without unpinning the first.
When the helper cannot attest which Steam account just exited, automatic exit
capture is deferred; use the named profile and manual backup.

## Headless maintenance (same local registry as GPUI)

Use the installed GPUI executable instead of a separate tool:

```
whisky-gpui --save-identity list
whisky-gpui --save-identity move INSTALL_UUID /absolute/bottle ENTRY_ID
whisky-gpui --save-identity detach INSTALL_UUID
whisky-gpui --save-identity select INSTALL_UUID SET_UUID
whisky-gpui --save-identity bind-folder SET_UUID LOCATION_UUID /existing/save/folder
whisky-gpui --save-identity bind-scope SET_UUID /existing/hitode/data
```

`list` is read-only and prints **local** paths. Do not share its output as a
portable backup. `move` and `detach` clear current physical targets; they do not
alter historical manifests or delete files. After moving a Hitode profile,
assign its new data scope as well as each folder. Use the graphical confirmation
flow when selecting a destination from the live library.
