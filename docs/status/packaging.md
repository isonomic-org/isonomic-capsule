# Packaging: status

Newest first.


## 2026-12-09 · Mach-O checks: other files with the universal magic, and programs that are not Mac executables

- **A file that only shares the universal binary's magic is not a binary**: one whose slice table does not fit in the file, whose slices lie past its end, or whose load commands are cut short has no macOS minimum, and the install goes on. Before, a short read there failed the whole install (`minos::minimums`).
- **For an Apple target, a program that is not a Mac executable fails the architecture check** ("expected arm64, found no Mac executable"); before, it passed. Other files in the tree are still not checked, and non-Apple targets are unchanged (`macho::problem`).
- **Tested:** `minos.rs` (a class file, a slice past the end, cut load commands, and a tree of them), `macho.rs` (a script for an Apple target and for a Linux one).

## 2026-12-09 · Fuzz targets for unpacking and Mach-O headers

- **`fuzz/unpack`** unpacks generated `.tar.gz` archives (or tar archives it gzips first) into an empty folder: nothing outside it is made, changed or linked to, a refused archive leaves the folder empty, and an unpacked one holds only files, folders and links that lead inside. **`fuzz/macho`** reads generated headers (`macho::archs`, `minos::minimums`) and versions. The unpacking is reached through the `fuzzing` feature, a hidden `packaging::fuzzing` module that calls it unchanged; only the fuzz crate turns it on.
- **Fixed:** an archive that made one of its own folders unreadable or unchangeable and was then refused left what it had unpacked in place, as emptying the folder stopped there. The destination is now emptied through folder handles: each folder is opened from the one it sits in, never through a link, opened up to its owner and then emptied and removed; one swapped for a link after it was looked at is removed as the link, and what it points to is left as it is (`unpack_tests::a_refused_archive_is_removed_with_its_shut_folders`, `emptying_never_follows_a_folder_swapped_for_a_link`; the input is in the corpus).
- **Ten minutes each, no other failure:** `unpack` 2.0 million runs (coverage 2,866 edges), and again after the fix 1.6 million (3,188, the handle-based emptying included); `macho` 18.4 million (518). The `unpack` target also holds the modes of everything outside the destination. Unpacking has no size limit of its own: what an archive holds is bounded by the pinned download it comes from.

## 2026-12-10 · The notice carries the identity library

- **`NOTICES.txt` now ends with the identity library** the engine is built with: its name, licence (GPL-3.0-or-later), where its source is and the commit in `ID_REF`, its copyright notice and the GPL-3.0 text in full. They are compiled into the packaging crate from the pinned checkout (`crates/packaging/src/notices.rs`), so the notice always matches the library that was built. What the licence asks is in [the notices page](../third-party-notices.md#the-identity-library).
- **Tested:** `licence_tests` (with no program installed, the notice still carries the library's notice and whole licence text and its commit).

## 2026-12-09 · What the engine's login item should set for a start that stops on the registry

The login item (`~/Library/LaunchAgents/com.isonomic.engine.plist`) is written by the desktop app, not by this repository. A start that stops on the registry (a damaged registry whose set-aside cannot begin, or a set-aside that cannot finish) now exits with code **75** (`start::UNFINISHED_EXIT`), after waiting itself (see [Registry](engine-registry.md)): at once for the first three identical failures in a row, then 30 s, doubling up to 10 min. For that pacing to hold, the login item should set:

- `KeepAlive` as a dictionary with `SuccessfulExit` set to `false`, so an exit with 0 (a second engine) is not restarted and an exit with 75 is;
- `ThrottleInterval` left at its default of 10 s or more: the engine's own wait comes on top of it.

A stop signal (SIGTERM or SIGINT) during that wait ends it at once and the engine exits with **0**, so a deliberate stop is not restarted.

The engine does not depend on any other setting for this. A desktop app that shows the engine's state can tell this exit from a crash by its code, and finds the problem report it wrote in `reports/pending/`.

## 2026-12-09 · Every bundled service for Linux arm64 and x86_64

- **`sidecars.json` declares all four bundled services for `aarch64-unknown-linux-gnu`**, the triple the engine resolves on Linux arm64, and the two that were missing (`llama-server`, `valkey`) for `x86_64-unknown-linux-gnu`. `cargo xtask fetch-sidecars` on either now installs the database, the cache, the vector database and the model server instead of skipping them.
- **Pins:** the database's arm64 tree `569984d4…` (equal to its release's published `.sha256`); the vector database's arm64 program `d608764d…`, the release's statically linked build, as it has no glibc one for arm64; the model server `b12387` for arm64 `cb6acd00…` and x86_64 `9c58ebcd…` (equal to the release's recorded digests); the cache from the same source archive as the Macs (`7d7232ac…`).
- **The cache's Mac build flags apply to the Apple targets only.** Each Apple target carries its own build (the same recipe as before, so a Mac install stays current); the shared build is plain `make -j4 valkey-server`, which Linux uses with the defaults.
- **The model server needs no library path:** its program finds the shared libraries beside it (its run path is its own folder).
- **Checked on Linux arm64:** all four fetched, verified and installed, each program runs, and the engine started against that bundle brings the database and the cache up ready.
- **Tested:** the pinned manifest declares every bundled service for both Linux targets, and no Linux build carries a Mac flag.

## 2026-12-09 · A target is one plain name

- **Every target triple in `sidecars.json` is one plain name** (`manifest::check_triple`): letters, digits, `_`, `.` and `-`, not `.` or `..`, and its architecture part (what `{arch}` becomes) too. Install folders are named after it (`<name>-<triple>`), so a target can no longer name a folder outside `outDir`. `cargo xtask fetch-sidecars --target=` takes only such a name.
- **A build's `producesPath` is checked with `{arch}` filled in**, for every target it runs for, and checked again before the build runs.

## 2026-12-09 · Packaging: nothing from a download lands outside its folder

- **An archive is checked before it is unpacked.** One entry that is absolute or climbs out with `..`, a symbolic link that points outside the archive's folder, a hard link to anything but a file (or a hard link to one) earlier in the archive, an entry below a link of the same archive, or a device or pipe refuses the whole archive, and nothing of it is written (`crates/packaging/src/unpack.rs`). On macOS, names that differ only in case count as one. Links inside the folder (a library's versioned names, `bin/lib -> ../lib`) unpack as before.
- **The unpacked tree is checked again.** It is walked without following any link, and each symbolic link is resolved from the folder it really sits in; one that leads outside refuses the archive and everything unpacked is removed. This holds where a file system folds or rewrites names in a way the first check does not foresee.
- **Nothing is read, copied or made executable through a link that leads out.** The licence text, the program kept by a file install (a build's output included), `bin/` of a directory install and the program made executable are each looked up inside their folder first. A directory install's `pathInArchive` must be a directory, not a link.
- **A directory install is walked again with `pathInArchive` (or the built tree) as the root**, before it moves into place and once more after: a link that climbs out of that folder, even one that stays inside the unpacked archive, refuses the install, since after the move it would lead beside the install. The files the installer writes into an install (`.sha256`, `.license`) never follow a link: whatever is in their place is removed first and the file is created new.
- **Every path in `sidecars.json` stays inside its folder:** `outDir`, `binaryInDir`, `keepInBin` (single names), `licenseFiles`, `pathInArchive` and `build.producesPath` are refused when absolute, with a `..`, `.` or empty part, or empty. The pinned manifest passes.
- **Tested:** archives built byte for byte in the tests, with `..`, absolute paths, outward links and hard links, writes through a link and a pipe, a hard link to a link, to a directory or to a later entry, each refused with nothing unpacked and the file beside the folder untouched; a program that is a link to outside, and a build that leaves one, install nothing; `pkg/.sha256` or `pkg/.license` linked to `../victim` (beside the install once it moves) and `pkg/share/up -> ../../other` refused with the file beside untouched; a stamp written over a link replaces the link, not its target; each path field broken each way; the walk on its own refusing trees with an outward link (a hard link to a link among them) and keeping ones that stay inside; on macOS, `q/D -> ..` with a link below `q/d` refused.

## 2026-12-06 · Packaging: the vector database ships

- The vector database (1.20.1) is no longer deferred in `sidecars.json` (decided 6 Dec; it had been held for wave 3). `fetch-sidecars` installs it for both Macs and Linux, and the app's bundle step, which ships every entry that is neither deferred nor draft, takes it as a single program: fused for both Macs into its own folder under `sidecars/`, where the engine finds it.
- **The pins are unchanged** and were checked again against the release: arm64 `5deb80df…`, x86_64 `5f3ae5d6…`, Linux x86_64 `bf0b7d2c…`. Each archive holds the one program. Run through `install_one` with this manifest, all three install: the hashes and architectures match, and both Mac programs are within the 13.3 minimum (they say 11.0 on Apple Silicon and 10.12 on Intel) and link only the system's own libraries.
- **Its licence text is a pinned download.** The archive carries no licence file, and a bundled program without its licence fails the fetch. A sidecar can now name `licenseUrl` with `licenseSha256`: the text is downloaded, checked against its hash, and kept for `NOTICES.txt`. A text that does not match, or cannot be downloaded, stops the install and leaves it without a stamp, so it is never taken as current. The stamp covers the licence pin as well, so a changed `licenseSha256` with the same program pin installs again and replaces the text. The pin here is the project's `LICENSE` at the release's tag (Apache-2.0); the project has no separate notice file.
- **Size:** 75 MB (arm64) and 84 MB (x86_64) unpacked, about 30 and 34 MB compressed. The universal app grows by both. The app's size report, in the window's repo, needs a fresh run.
- **Tested:** a licence outside the archive fetched, verified and in the notice; a mismatch and a failed download refused; an install whose licence went missing done again; a changed licence pin installed again with the new text; the manifest rules; and this repo's manifest bundling the vector database for the three targets (`bin/isonomic-capsule/tests/vector_bundled.rs`).

## 2026-11-16 · Packaging: every bundled program's licence is in the notice, or the fetch fails

- On the Mac run of `fetch-sidecars`, the model server had no licence text in `NOTICES.txt`. Its install predated `licenseFiles`, and its stamp still matched, so it was never installed again.
- **An install without its licence text is no longer current.** When the manifest names licence files and the install has none, it is installed again. The model server's archive carries `LICENSE`.
- **`fetch-sidecars` now fails** when any bundled program installed for this build has no licence text. This includes one whose manifest entry names no licence files. Programs installed for no target are not in the build and are not named. A release build cannot go out without every licence.
- Checked: an install with its licence removed is named as missing, then installed again with it, after which nothing is missing; the Linux fetch passes.

## 2026-11-16 · Packaging: every bundled file runs on macOS 13.3

- **Found on the Intel Mac:** the release refused the disk image because the database said it needs macOS 26.0 (both architectures) and the cache 15.0. The model server was already 13.3.
- **The cache** was built on the Mac with no deployment target, so it took that Mac's macOS. Its recipe now sets `MACOSX_DEPLOYMENT_TARGET=13.3` and `-mmacosx-version-min=13.3`.
- **The database** was the vendor's prebuilt 18.4.0, whose minimum follows its build machines. Read here from the archives:
  - 18.0.0 and 18.1.0 say 13.0 on Intel and 15.0 on Apple Silicon;
  - 18.3.0 says 15.0 on both;
  - 18.4.0 says 26.0 on both.

  None targets 13.3 on Apple Silicon, and its tree carries OpenSSL, libxml and readline from the build machine.
- **On the Mac, the database is now built by `fetch-sidecars` from the official 18.4 source** (hash checked against the project's published `.sha256`), for macOS 13.3:
  - only what the engine uses: no ICU, readline, OpenSSL or XML, so it links only the system's own libraries;
  - layout and settings as before (`--without-icu`, `initdb --locale=C --encoding=UTF8`, default page and WAL sizes), so existing Capsules open unchanged;
  - install names rewritten relative to each file (`@loader_path`), as the vendor's were, and each file signed ad hoc;
  - Apple Silicon cross-built from an Intel Mac (`--host=aarch64-apple-darwin`).

  The developer tools (clang, bison, flex, perl) are needed. The Linux tree stays the prebuilt download.
- **`minimumMacos: "13.3"` in `sidecars.json`.** `fetch-sidecars` reads every Mach-O file it installs, every slice, and refuses (and removes) an install that says it needs a newer macOS, naming each file, architecture and minimum. An install already in place that fails the check is built again rather than kept.
- **The manifest takes a build per target** (the Mac's built from source, Linux's a download), and a build may produce a directory tree.
- **Tested:** thin and universal files' minimums; a tree with one too-new library refused and removed; a tree built from source per Mac target; a stale install rebuilt; no check without a stated minimum or off the Mac. The recipe's configure options build here on Linux; the macOS steps are for the Mac.
- **Built once, then cached:** an install's stamp holds the download's hash and, for a build, the digest of its recipe. A release build compiles the database only when its source or its options change. A clean build takes 92 s here (4 cores, Linux); on the Intel Mac, expect about 3 to 5 minutes per architecture, once.
- **Existing Capsules open unchanged:** a data directory made by the prebuilt 18.4.0 opens under the 18.4 built from source. An app's schema and row written under the old one are read, and written to, under the new one (`crates/appdb/tests/database_build.rs`, opt-in, run here as a normal user with both builds).
- **Licences:** each sidecar names its licence file (`licenseFiles`); `fetch-sidecars` keeps the text and refuses an archive without it, then writes `sidecars/NOTICES.txt` for the bundle to ship. What each licence asks is in [docs/third-party-notices.md](third-party-notices.md).
- **Not changed: the product's minimum, 13.3.**

## 2026-11-15 · Packaging: the llama.cpp server ships

- `llama-server` is no longer deferred in `sidecars.json`, so the app bundles it and the gateway finds it at `sidecars/llama-server-<triple>/llama-server`.
- Pinned to llama.cpp `b12387`, the build isonomic-inference smoke-tested and benchmarked on the Intel Mac (the earlier pin, `b10331`, was never run against the models in the manifest). Hashes recorded from the release archives: arm64 `a654e602…`, x86_64 `624b91b4…`; 17 MB and 13 MB compressed. The whole directory ships (the server needs its `libggml*` and `libllama*` libraries beside it).

## 2026-11-15 · Every bundled service ships, and single programs are fused

**Built** (`cargo xtask bundle`, with the engine's install shapes from capsule #14)

- The app ships what the engine repo's `sidecars.json` bundles (not deferred, not draft), no longer PostgreSQL alone. A tree ships once per architecture as `<name>-<triple>/`, minus headers, readmes, stamps and build logs. A single program (the cache, built from source) is fused for every target into `<name>/<program>`, where the engine finds it when it has no per-architecture tree.
- Object storage stays out: deferred to Milestone 4 (decided 15 Nov), because its program is 134 MB (arm64) and 146 MB (x86_64) and stripping doesn't shrink it.

**Measured** (Intel Mac, one architecture)

| Part | Size |
| --- | --- |
| Window | 24.4 MB |
| Engine | 3.9 MB |
| PostgreSQL tree | 27.2 MB |
| Cache, one program | 3.8 MB |
| **The app** | **59.5 MB** (universal: about 113 MB) |

The cache build is 3.6 MB (x86_64) and 3.4 MB (arm64); the engine builds it from the pinned source on the Intel Mac for both architectures.

Earlier entries: [Packaging, earlier](packaging-earlier.md).
