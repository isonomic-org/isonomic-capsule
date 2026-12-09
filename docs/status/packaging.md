# Packaging: status

Newest first.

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

- The vector database (1.20.1) is no longer deferred in `sidecars.json` (Omar, 6 Dec; it had been held for wave 3). `fetch-sidecars` installs it for both Macs and Linux, and the app's bundle step, which ships every entry that is neither deferred nor draft, takes it as a single program: fused for both Macs into its own folder under `sidecars/`, where the engine finds it.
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
- Object storage stays out: deferred to Milestone 4 (Omar, 15 Nov), because its program is 134 MB (arm64) and 146 MB (x86_64) and stripping doesn't shrink it.

**Measured** (Intel Mac, one architecture)

| Part | Size |
| --- | --- |
| Window | 24.4 MB |
| Engine | 3.9 MB |
| PostgreSQL tree | 27.2 MB |
| Cache, one program | 3.8 MB |
| **The app** | **59.5 MB** (universal: about 113 MB) |

The cache build is 3.6 MB (x86_64) and 3.4 MB (arm64); the engine builds it from the pinned source on the Intel Mac for both architectures.

## 2026-11-14 (night) · The universal app (PR #4)

**Built** (`cargo xtask bundle` in this repo)

- `dist/Isonomic.app`, bundle id `com.isonomic.desktop`. The window and the engine are each built in release for `x86_64-apple-darwin` and `aarch64-apple-darwin` and fused with `lipo`. Both PostgreSQL trees ship under `Contents/Resources/sidecars/`; the engine picks the tree for its own slice, so the app needs no launcher logic.
- The engine repo must be cloned beside this one. The task runs its `cargo xtask fetch-sidecars`, which verifies every hash and architecture, cache hits included.
- From each PostgreSQL tree the app ships `bin` (`postgres`, `initdb`), `lib`, `share` and the two licence files. Headers and the upstream readme stay out.
- Signing is ad hoc: every Mach-O file inside, then the bundle. `codesign --verify --strict` must pass or the task fails.
- `--host-only` builds one architecture for quick local runs.

**Measured** (on the Intel test Mac)

| Part | Size |
| --- | --- |
| Window, both architectures | 42.4 MB |
| Engine, both architectures | 7.8 MB |
| PostgreSQL tree, Intel | 27.2 MB |
| PostgreSQL tree, Apple Silicon | 28.3 MB |
| **The app** | **106.0 MB** (one architecture only: 52.8 MB) |

- Leaving out the headers took each PostgreSQL tree from about 36 MB to 27 to 28 MB.
- First universal build from clean: about 75 minutes on the Intel Mac while other sessions were compiling (window: about 40 minutes for Intel, 26 for Apple Silicon; engine: 7 and 3). A rebuild with nothing changed takes seconds.
- `codesign --verify --strict` passes. `lipo` confirms both programs hold x86_64 and arm64.
- Launched from `dist/` the app runs the window, the engine and PostgreSQL from inside the bundle, and its Capsule goes to the default location under Application Support.

**Found on the Mac and fixed**

- Signing everything in one call failed: `codesign` refuses an app's main program while nested code is unsigned. Nested programs are now signed first and the bundle last.

**Deviations**

- The bundling task lives in this repo's xtask, not the engine's (the engine-supervisor spec lists `dist` there). The app's main program is the window, and the report that measures the app is here too.
- `LSMinimumSystemVersion` is 11.0, the first macOS that runs on Apple Silicon. The real minimum is open decision 1.
- No app icon: there is no approved design for one.
- `Cargo.lock` on `main` lacked the menu bar's dependencies because CI builds without `--locked`; this PR regenerates it.

## 2026-11-14 (later) · Fetch task and bundle lookup ported; local only

**Built** (`packaging` crate and `cargo xtask fetch-sidecars`)

- The pinned manifest is carried over as `sidecars.json`, with every URL and hash unchanged. Entries for services outside Milestone 0 are marked `deferred`: pinned, validated, not fetched.
- Every manifest rule is ported and tested: versions and licenses required, both Apple slices required, no universal target declared, https only, hashes well-formed, a missing hash fails closed unless the entry is a draft or the run is recording.
- The installer: download, verify the SHA-256 against the pin, unpack, move into place, then check the Mach-O architecture against the target. An install already in place is architecture-checked again. Nothing is unpacked before its hash matches.
- `keepInBin`: a directory install keeps only the listed programs. PostgreSQL keeps `postgres` and `initdb`, the two the engine runs.
- Modes: default, `--check`, `--record`, `--target=`.
- `Bundle`: finds bundled binaries at run time. An explicit directory wins; inside an app bundle it is `Contents/Resources/sidecars`; otherwise `sidecars` beside the engine. The engine never looks on the user's `PATH`.
- Pure Rust: no Node, no shelling out to `tar`.

**Verified**

- Hermetic tests with an archive built in memory.
- A real run from Linux: both Apple builds of PostgreSQL 18.4.0 downloaded, matched their pinned hashes and passed the architecture check (x86_64 and arm64). The Intel hash also matches the vendor's published `.sha256` file.
- A Linux build was added and pinned from the vendor's published hash, so the engine could be run with the PostgreSQL it fetched itself. It ran end to end: first-time setup, healthy, force-kill and restart, ordered stop.

**Measured**

- PostgreSQL tree after trimming `bin`: 36 MB (Intel), 37 MB (Apple Silicon). Both ship in a universal app, so about 73 MB before any further trimming. The tree still carries headers and other files the engine never reads.

**Deviations**

- Only the directory install shape is implemented. The single-file shape (with the fuse into a universal binary) and build-from-source validate in the manifest and are refused by the installer until a service that needs them is bundled.
- New manifest fields: `deferred` and `keepInBin`.
- The downloader uses the system trust store and proxy settings, so it also works behind a corporate proxy.

**Deferred**

- Trimming the tree further (headers, unused shared files): measure in the Milestone 0 report.
- The universal `.app` and ad-hoc signing. **Done since:** the window's release step (build 96 on the Intel Mac: both architectures, ad-hoc signed).

## 2026-11-14 · Not started
