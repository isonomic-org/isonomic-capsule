# Tool kits: deviations of the file service, changing (#89)

Moved out of [kits-deviations.md](kits-deviations.md), whose rules hold:
a deviation without an entry is a defect; newest entries at the end.

Writes, moves, moves to the Trash, undo and forget (`agents::files`).

1. **A change over the kept limit keeps nothing.** A write keeps what it
   replaces, up to 16 MiB. The service answers `reversible_at(place)` no
   for a larger file as it is when asked (no size is looked at for an app
   that may not read the folder now), so the approval says the change
   cannot be undone, and the change is told that answer (`write_with`):
   it is then made as one that cannot be undone, with nothing kept, and
   its undo, or the undo of an earlier change on the same place, answers
   `files.not_found`, saying it cannot be undone (the contract has no
   code for it). A change told it can be undone, to a file over the limit
   by then, is refused with `files.too_large` and left as it is. The
   answer is about the place, not the act: a move or a move to the Trash
   of such a file also asks as one that cannot be undone, although moves
   and the Trash keep no content, have no limit and are made and undone
   as before.
2. **The undo record lives in memory.** After a restart an undo finds
   nothing and changes nothing; the kept content stays in the blob store
   until the session is purged. At most 4,096 changes are kept; past
   that the oldest is let go, and its undo answers `files.not_found`,
   saying it can no longer be undone (the contract has no code for it).
3. **An undo leaves what another program changed since.** Besides the
   contract's rule on later changes (`files.changed_since`), an undo is
   refused with `files.undo_conflict` when its place is not as the change
   left it, or a folder above it is gone or no longer a folder: a
   write's file by the digest of what was written, a moved or trashed
   item by its file numbers and, for a file, its time of writing and
   size; a moved folder also by what it holds (each entry's path, kind,
   file numbers and, for a file, time of writing and size), noted again
   after each change or undo of the engine's own inside it (wherever the
   engine has moved it, or a folder above it, since; and once the
   folders that undo made are gone) only if it held just before what was
   noted; a folder that cannot be read when
   moved or when undone (over 100,000 entries, or holding a folder whose
   name is not text) is a conflict too. An item no longer in the Trash
   (emptied, or taken out by the person) answers `files.not_found`,
   saying so. An undo of a new file removes it (its content is exactly what
   was written) rather than trashing it: the file opened and checked
   must be the one named, it is moved aside under a fresh name without
   replacing anything, checked again there and only then removed; a file
   that arrived at the name in between is moved back. An undo of a move
   is refused (`files.protected`) when the name it moves back to, or a
   folder it moves back, is or holds a protected place now. The undo itself needs the
   folder linked for changes now, and asks no grant: the person asked
   for it. A folder a change made stays after its undo while a later
   change still to be undone has a place in it (moved or trashed out),
   and goes once the last of them is undone.
4. **A change acts only on an allow at its moment.** `Permissions::act`
   for the call's session and call: on "ask first" the call's one-use
   approval is taken then. No approval, or a deny, refuses with
   `grant.revoked` and changes nothing. The host's own check at run lets
   a grant switched to "ask first" since the verdict pass; here such a
   change is refused.
5. **The Trash.** On Linux, the desktop trash rules' home trash only,
   with the record written first; its date is in UTC, where the rules
   say local time. An item on another disk than the Trash is refused
   (`files.not_found`, saying so), never copied and deleted. On macOS,
   the person's Trash folder by name, with no record for putting back
   from the system's own Trash window; it is not exercised here (it needs a Mac).
6. **Whole writes.** The new content goes to a temporary file beside the
   old (`.<name>.<random>-<n>.isonomic-partial`), reaches the disk, and
   is renamed over the name only if the old file is untouched since it
   was read (same file, time of writing and size; else `files.not_found`,
   saying it changed); folders made on the way reach the disk in
   their parent first. A stop in between leaves the old file and possibly
   the temporary one, which nothing removes yet. The replaced file's
   permission bits are kept, never its set-user-id or set-group-id bits;
   its owner, extended attributes and other names (hard links) are not:
   another name of the old file keeps the old content.
7. **The last moment.** Between the last look at a name and the rename
   over it, a file changed in place by another program loses that
   change. A name swapped for a link then is itself replaced, never what
   it names.
8. **Protected spellings** are compared folded: lower case over all of
   Unicode, and the long s, dotless i, Kelvin and Angstrom signs folded
   to their letters. A name that reaches the same file as a protected
   name beside it (a second name, a file system without case) is
   protected too; a new file the file system takes for one is removed
   again. Other character forms are left to the Mac tier, not run here.
   A folder that is moved or trashed is first checked for protected
   places, to at most 100,000 entries (more: `files.too_large`).
9. **Changes go one at a time** in a service, undos and forgets with
   them; reads do not wait for them.
10. **What a write replaces is the app's blob,** linked to the session
    as one the host made: in the app's quota (a change whose content
    cannot be kept is refused with `files.too_large`), deleted by the
    undo, by `forget`, or with the session's other host blobs on purge.
11. **Not here:** the timed three-step task on the Intel Mac tier, for
    which neither the engine nor the harness at its pin defines a command
    yet.
12. **Links as the last step.** A write follows a link at the last step
    while it stays inside the folder, as the contract does: the file it
    names changes and the link stays. A move (its source and its
    destination) and the Trash take the last name as written: a link is
    moved or trashed as itself, and nothing is moved onto one. Links on
    the way to the last name are followed inside the folder for every
    change.
13. **No-replace moves need the file system's support.** Where the
    no-replace rename is not supported (the call answers `EINVAL`), a
    move, a move to the Trash and a write of a new file are refused,
    saying so; a plain rename, which could replace what appeared at the
    destination, is never used instead.
14. **An undo told to overwrite** (`undo_with(.., true)`, sent once the
    person confirms after a `files.undo_conflict`) moves what is in the
    way to the Trash, never away, then puts the change back: at a
    written file's place, whatever is there other than what was
    written; at a trashed or moved item's place, whatever is there now;
    a folder above a place that was removed is made again. A move keeps
    no content, so for a moved folder only what was added inside it
    since, at a path it did not hold, goes to the Trash; a file edited
    in place inside it, or a moved file edited since, goes back as it is
    now, and a folder of over 4,096 entries when noted, or one that could
    not be read then, goes back whole, with what was added. An added
    entry whose name is not text is not told apart from the ones noted,
    so it stays and goes back with the folder. A file the change made
    under a folder removed since is gone with it: nothing is removed.
    A moved item that is no longer the one moved (replaced or gone) is
    refused, as is a trashed item no longer in the Trash; one changed in
    the Trash comes back as it is. Every place, both ends of a move and
    the folders above are checked before anything moves, what a write
    kept and a protected place to move back to included; a folder above
    that is now a file, a protected place, what was kept no longer being
    there, a later change still to be undone and the permission checks
    refuse it, changing nothing. Should
    putting back fail after that, what went to the Trash comes back. An
    undo that moved something to the Trash is noted, with what it moved
    (`EngineFiles::overwritten(app)`, in memory: the last 4,096 such
    undos of all apps together, so one app's many overwrites can push
    out another's; a purged session's go with it).
