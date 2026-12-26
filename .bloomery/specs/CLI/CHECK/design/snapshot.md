# Source snapshots

Nix caches a flake record only for a locked source. A directory without Git
and a dirty checkout have none, so `bloomery check` records what Nix would read
and evaluates flake records, projections, profiles, hunts and confirmations
from a locked reference to it.

- A clean checkout: `git+file://<checkout>?rev=<HEAD>`, with `shallow=1` in a
  shallow clone.
- Otherwise: the content is committed to a private repository, copied to the
  Nix store from there and named `path:<store path>?narHash=<hash>`. The
  record depends on the content, so unchanged content in any directory,
  workspace or checkout shares it. Nix remembers the store path of a commit.

## Content

The snapshot holds what Nix reads in place.

- A directory with no `.git` in it or above it: every file and symlink,
  ignored or not, executable bits and empty directories, including the files of
  nested repositories. `.git` and `.jj` are left out at every depth: they hold
  version control state, which changes without the source changing.
- A Git checkout: the tracked files of the whole repository as they are on
  disk, with `dir` naming a flake below the top. Untracked, ignored and deleted
  files are left out.

Contents are stored byte for byte: no user or system configuration, hooks,
attributes, filters or line ending conversion applies to the private
repository. Nix reads a clean checkout from Git's objects rather than from
disk, so a checkout whose bytes differ from them is not snapshotted.

## Revisions

Only a clean checkout has `self.rev`, `self.shortRev` and `self.revCount`, and
they are its commit's. A flake that requires a revision is refused as in place.

`self.lastModified` and `self.lastModifiedDate` are `HEAD`'s commit time in a
checkout. In a directory without `.git` they are the newest modification time,
which differs between copies of the same content, so it is included only when
a Nix file in the directory names `lastModified`. Otherwise Nix reports 0 or no
attribute, also to a flake input that reads it. A locked reference cannot
carry `self.dirtyRev` or `self.dirtyShortRev`, so a dirty checkout whose tracked
Nix files name either is evaluated in place. A flake input reading them sees
neither.

In a directory, enumerate all entries and look for the time in Nix files
before reading modification times. Only a dated source needs the newest
timestamp. Include the root, nested and empty directories, regular files and
symlinks themselves in that maximum.

## Evaluating in place

Nix reads the workspace in place, as without snapshots, when the snapshot
cannot be faithful or cannot be made: Git is missing, submodules, unmerged
entries, converted checkouts, dirty checkouts that read the dirty revision, names Git refuses, special files, a cache
directory inside the workspace, or unreadable Nix settings. The run reports one
`SourceSnapshotUnavailable` notice with the reason.

## Records

The evaluation cache is keyed by the locked source, not by what else decides a
result. Record reads keep it in directories named after the Nix version and the
evaluator settings, separately for the strict and the permissive policy, so a
permissive entry never answers a strict read.

When Nix cannot recreate a cached record's derivation, drop the cache files that
record it and record again, reading the catalog again when the plan was stale, or
else read without the cache. The latest source, catalog and plan of each
workspace are garbage collection roots, which keeps every check derivation they
name.

Record direct input paths and explicit output paths by immutable derivation
path within the workspace, system and Nix settings of a snapshot generation.
Confirm that the store still has the derivations before reuse. A valid record
keeps its input closure valid. Use the record as proof for locally present
derivations that Nix lists among its input sources. Check other derivations
directly. Omit incomplete rows. Query Nix for changed or missing rows and
for outputs whose paths need resolution. Query recursive graphs separately. Check output validity and time-sensitive policies
on every run.

Keep one bounded, checksummed metadata file per scope. Replace it atomically
after a miss. Unreadable, corrupt or oversized files count as misses. A failed
cache write leaves the check result unchanged.

## Edits during a run

Evaluation reads the snapshot taken before planning, after the formatter. After
the builds, snapshot again. When the two differ, or the second cannot be taken,
no Nix check passes and the run is an operational error naming the changed
paths. In a directory without `.git` every file is source, so a file written
into it during the run, such as a log, fails the run.

A rewrite that keeps size and modification time within one second is invisible
to Git's index, so an index is published only when every file was last changed
before the second the snapshot began, and is dated at that second.
If Git leaves the copied index's timestamp unchanged, discard that private
copy without checking every file's change time. This shortcut only avoids
publishing an index. Always stage the current files and compare trees to
detect edits.

## Storage

The repository, its per-workspace indexes and the roots live in a directory per
week. Directories older than the previous week are removed. Each run uses a
private copy of its index, so concurrent runs share only immutable objects.
Evaluation cache files older than two weeks and the caches of settings unused
for five weeks are removed. When an object of the repository is damaged, the
repository is built again once. Only a failed object check counts as damage.
