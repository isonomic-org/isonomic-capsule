# What the bundled programs' licences ask of us

The app redistributes four programs: the database and the cache as builds we make from their pinned sources, and the model server and the vector database as their projects' own releases. None of the four licences asks for source code to be shipped or offered. Each asks for its copyright notice and licence text to travel with every copy, which `NOTICES.txt` does. The engine is also built with one library whose licence asks the same and more: [the identity library](#the-identity-library), below.

| Program | Licence | What it requires when we redistribute it |
|---|---|---|
| The database (`postgres`, built from source) | PostgreSQL License | The copyright notice and the licence's paragraphs appear in all copies. |
| The cache (`valkey`, built from source) | BSD 3-Clause | A binary copy reproduces the copyright notice, the list of conditions and the disclaimer in its documentation or other materials. The contributors' names may not be used to endorse or promote the app without written permission. |
| The model server (`llama-server`, the project's release) | MIT | The copyright notice and the permission notice are included in all copies or substantial portions. |
| The vector database (the project's release) | Apache-2.0 | Every copy comes with a copy of the licence. Copyright and attribution notices are kept, and a `NOTICE` file, where the work has one, travels with it; this release has none. We change nothing, so there are no changes to mark. |

How it is kept:

- Each sidecar names its licence file in `sidecars.json` (`licenseFiles`). `fetch-sidecars` reads it from the archive or source tree it installs and refuses an archive without one, so a licence never silently goes missing.
- A release archive that holds the program alone (the vector database's) names its licence as a download of its own (`licenseUrl`), pinned by `licenseSha256` and checked like the program.
- After installing, `fetch-sidecars` writes `sidecars/NOTICES.txt`: each program's name, version, licence and source address, followed by its licence text in full; then the identity library's copyright notice and GPL-3.0 text in full, compiled into the packaging crate from the pinned checkout, with the commit it was built from.
- The app bundle ships `NOTICES.txt` in `Contents/Resources/` (the window's release step).
- We change none of the programs' sources; our builds differ only in build options (the macOS they target and the features left out).

## The identity library

The engine is built with the Isonomic ID library (`id-core`, `id-check`, `id-grants`, `id-keys`, `id-eth`, `id-resource`), at the commit in `ID_REF`. It is licensed GPL-3.0-or-later. The engine is AGPL-3.0-or-later, and section 13 of each licence allows a work under one to be combined with a work under the other into one program: the library keeps the GPL's terms, and the AGPL's network clause applies to the combination as a whole. Its source is public, at the same commit. `NOTICES.txt` carries its copyright notice, the GPL-3.0 text in full and where its source is, at that commit, so they travel with every copy of the app.

The dependency licence check in CI does not list either licence: it skips crates marked `publish = false`, which the engine's own crates and the library's all are.
