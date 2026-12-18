# Interrupted storage maintenance

The repository writer lock covers materialization and cleanup. At lock acquisition a
recognized, abandoned materialization directory at the root of repository staging is
moved intact to `recovered-staging/<UUID>/`. Its contents are not followed or deleted,
and these recovered trees do **not** count as purgeable space. Inspect them manually
if disk space matters. Other unfinished/unknown staging or journal entries still block
pruning. Within the manifest directory only the ordinary Finder `.DS_Store` file is
ignored; unknown entries remain errors.

Quarantine has a seven-day grace period. A generation dated zero (clock unset) is
not eligible to purge. Applying a review after the clock is set gives that generation
a fresh timestamp and the full grace period; previewing it does not reset the clock.

## Save capture roots

Each selected save root is pinned as a directory descriptor. A separately pinned
root may be on a mounted volume, but recursively scanning through a nested mount
or onto a different filesystem is refused. Linux checks each opened descendant's
device and mount ID, including bind mounts on the same device. If neither
`statx` nor process descriptor information can identify the mount, the Linux scan
stops rather than weakening the check. macOS checks the device of each opened
descriptor; aliases that preserve the same device number are not distinguishable
by this check.

A child's device and inode at lookup must match the opened descriptor. A directory
whose listing changes during the scan is rejected, and the root's
original path binding and identity are checked again before accepting the scan.
This is not an atomic filesystem snapshot; active games should be stopped before
backing up or restoring their saves.
