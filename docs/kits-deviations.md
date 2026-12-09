# Tool kits: deviations

Every place the engine's kit code differs from the tool kits design: what,
and why. A deviation without an entry is a defect. Newest entries go at the
end of their section.

## Planned deviations

The design's own rules (grants, access before the verdict, flat inputs,
result caps, the three-flag rule) are listed in the harness's
`docs/kits-deviations.md`. They hold here unchanged.

## Linked folders, grants and the permissions calls (#88)

Built on the identity library at `ID_REF` (grants, the check function,
the chain cache) and on the capability-handle crate, version 4.0.3, as a
dependency, for opening a folder as a handle and reading the handle's own
metadata. No code was ported or vendored. The SDK's test engine
(`crates/testkit/src/permissions.rs`) is the reference behaviour for the
four calls, and the engine follows its deviations 4 to 8 and 14 to 17 as
the SDK records them.

1. **Folder and kit grants are kept apart from the app's data grants.**
   The design calls a linked folder "the identity library's grant, already
   issued and checked by the engine for app data". They are the same
   library's grants, signed by the same key and checked by the same
   function, but kept in `registry.db` (`id_kit_grants`) and not in
   `identity/grants/<app>.grants`: that file is replaced whole whenever an
   app is approved again, which would end every linked folder at each
   launch. Revocations go to the one shared list, `identity/revoked`.
2. **A folder is a resource on its own, not in the app's space.** An app
   holds read and write on its whole space. A folder recorded there would
   be readable and writable through that grant, without asking. Each
   folder, and what a kit's switch covers (`web`, `site`), is a resource
   of its own that only a grant naming it reaches.
3. **A session approval is the check function's `approved`.** The design
   says the engine holds session approvals in memory. They are held in
   memory, and reach the decision as the identity check's own "a person
   approved exactly this use", so one answers a grant's "ask first" and
   allows nothing once that grant is gone. "Allow for this chat" is not a
   signed one-use approval: it covers the same act on the same folder or
   site (the scope's kind and id), in that session only, and the host
   narrows it to the same tool. The identity library's approvals are for
   exactly one use, and a session answer covers every later use in the
   session, so none is signed for it.
4. **"Always" is kept only where a grant on exactly that scope stands.**
   For a scope covered only by a grant on every scope of its kind (a
   site, under the web grant), "always" records nothing: the design's
   scope table gives a site a session approval and nothing else, and the
   harness offers no more than "this session" there. Should one arrive
   anyway, the person is asked again on the next call. The harness's
   in-memory grants would issue a standing grant for the site.
5. **A grant for one session or until a time answers `unsupported`.** The
   design gives `permissions.grant` an optional session and end time. The
   design also says narrowing a folder to one session arrives later, with
   agents as principals, and the SDK has not defined how such a grant is
   listed. The test engine answers the same.
6. **`permissions.request` is refused for everyone.** The call needs a
   verified user-action token, and nothing mints one for a permission
   request (the SDK's open points, its deviation 9). The engine verifies
   none, shows nothing and records nothing. This needs the owner's
   decision before the call can complete.
7. **A switch for a kit other than `web` is a switch alone.** The design
   says every kit switch is a grant. Web access is two grants. Commands in
   a folder are not on the wire yet (the SDK's deviation 7), and no other
   kit has a grant defined, so their switches record the person's answer
   and issue nothing.
8. **A folder that cannot be opened answers `not_linkable`.** The design
   names the code for places that can never be linked. A path that does
   not exist, is not a folder or cannot be opened is answered the same
   way, in other words, and nothing is written.
9. **The never-linkable list is broader than the design's five names.**
   Under the home folder every hidden folder and the library folder are
   refused as other apps' data, a folder that holds the home folder or
   the Capsule directory is refused with it, and names are compared
   without regard to letter case. System folders are a fixed list; the
   person's scratch space inside them (the temporary folders) is not
   refused. Another person's home folder has no rules of its own.
10. **A folder is resolved, judged, opened and confirmed, every time.**
    The design says a path is resolved by the engine and that nothing may
    be swapped between the check and the use. One function
    (`permissions/folder.rs`) links a folder and opens a linked one
    again: it resolves the path, requires a linked folder to resolve to
    the very path it was linked under, judges it against the
    never-linkable list, opens it without following a final link (the
    capability-handle crate holds the handle), and keeps the handle only
    if it is the folder the path itself names and the path still resolves
    to itself. A folder
    moved away or swapped for a link is not reachable and yields no
    handle, also when the link points somewhere harmless. Resolving
    paths inside a folder step by step is the file service's (#89).
11. **Without the person's key nothing can be granted.** Grants are signed
    by the person. On a computer with no key store the engine can make no
    ID, so linking a folder or turning web access on answers
    `identity_unavailable`. Ending a grant needs no key.
12. **Invariant 4 uses a property-testing crate;**
    the harness walks its closed sets instead (its deviation 6). Invariant
    4: a session approval for one scope never covers another scope (tool,
    action, folder or site), a fork, a session after purge, or the same
    scope after its grant is revoked. Here the sequences of approvals,
    forks, purges and folders revoked and linked again are generated; the
    tool part is held by the harness host.
13. **The usage texts are a module, not a property list.** The engine has
    no app bundle of its own. `packaging::usage` holds the keys and texts
    and renders the fragment; whatever assembles the app's property list
    takes it from there.
14. **The permissions calls answer through the identity seam.** The
    broker hands `permissions.*` to the service that holds the person's
    ID, since every answer is a grant from that ID. No host interface of
    the harness changed.
15. **With no home folder known, nothing is linked.** The design does not
    say what an engine started without a home path does. The home rules
    cannot be applied then, so every link answers `not_linkable`.
16. **A path that is not full answers `not_linkable`.** The design has the
    window pass what its folder picker chose. A relative path would be
    resolved against the engine's working directory; it is refused before
    it is resolved.
17. **"Allow once" is a signed one-use approval, held in memory.** When the
    person allows a kit call once, the engine signs an approval of that
    one use (`id_grants::Approval`) with the person's key and holds it by
    session and call, for five minutes. It is signed before the host
    takes the decision, so it is there when the call runs; it is kept
    once the host has verified the person's user-action token, and else
    withdrawn. Each answer is its own hold: a refused one withdraws only
    its own, and the call spends the first that verifies. For a site
    under the web grant, the signed resource is the web grant's, which
    covers every site; the one site is bound by the hold, which is taken
    only for the call's own scope. A restart forgets the hold, and the
    person is asked again. A kit's service calls `Permissions::act` as it
    acts, which verifies the approval and records it as used before the
    check allows the call. The file service asks the standing grant at
    every read and calls `act` at every change (#89).

## The file service, reading (#89)

The harness's `FileSystem` over the person's linked folders
(`agents::files`). The harness's files kit at the pinned commit is the
reference behaviour; its contract suite is the measure.

1. **Changing files needs somewhere to keep what a change replaces.**
   A service made without the engine's blob store and Trash
   (`EngineFiles::new` alone) offers every folder for reading only and
   answers a change `files.read_only`. The engine binary gives it both.
2. **The whole contract suite runs** against the real service
   (`tests/files_contract.rs`), over folders linked through
   `permissions.grant`. The suite names its own apps and folder ids; the
   bench maps them to the engine's, both ways.
3. **A read's grant is checked without a session.** The trait's read
   calls carry no session or call, so the service asks
   `Permissions::standing`: the standing grant's answer alone, as `act`
   gives it under the empty session id. Nothing is ever remembered or
   approved once for that id, so no session's answer can reach it. A read
   grant never asks first, so nothing a session approved is lost.
4. **The walk is the engine's own.** Neither the harness nor the
   capability-handle crate gives a walk that both follows links inside a
   folder and tells the path they really reach (the crate refuses every
   full-path link; the version-control check needs the real path). It is
   built from single-name opens that follow no link, relative to a held
   folder, and tested by the path table, the swaps and invariant 6. Full
   paths are compared by whole names only.
5. **A link that steps out and back in stays out.** `sub/../../Design/x`
   from inside `Design` leaves the folder on the way and is refused, even
   though it would name a place inside again.
6. **Fuzz targets** (`fuzz/`, run by hand on a nightly toolchain, not
   in CI): `files_walk` walks generated paths over a real folder tree
   with generated links, and `files_names` runs the protected-name
   checks and `files::resolve`. Generated paths (from `files::resolve`
   to the service) and generated changes also run as property tests
   (invariants 6 and 7). The matcher (`edit_file`'s ladder) is the
   harness's, so no target here runs it; the service only reads and
   writes whole files.
7. **What the walk does not catch.** It resolves names and links; it
   cannot tell where a file's data really lives.
   - A hard link inside the folder to a file outside it, or to a metadata
     file elsewhere in the folder, is read as the file it names. A second
     name is caught only beside the metadata it names.
   - Bind mounts and other mounts inside the folder are followed like
     folders.
   - A folder that another program moves out of the linked folder while
     the walk holds it open is still read through the handle the walk
     already has.
   - Files that are slow or fetched on demand (network mounts, files that
     download when opened) can make a read wait. They are out of scope.
8. **A search answers at most 10,000 hits,** the first in its order, and
   checks the folder's link and grant again on entering each folder and
   before it answers: a search whose folder was revoked meanwhile answers
   `files.not_linked`. The trait's answer is a list, so hits past the cap
   are not counted; the tool counts the rest of what it was given.
9. **A listing answers the first 100,000 names in order,** however many
   the folder holds; the trait has no way to say more were left out.

## The file service, changing (#89)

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
   after each change or undo of the engine's own inside it only if it
   held just before what was noted; a folder that cannot be read when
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
