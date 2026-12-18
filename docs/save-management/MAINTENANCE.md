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
