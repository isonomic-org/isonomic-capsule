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

Writes, moves, moves to the Trash, undo and forget: in
[kits-deviations-files.md](kits-deviations-files.md).
