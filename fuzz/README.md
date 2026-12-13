# Fuzz targets

Fuzz targets for the engine's path handling and archive unpacking, in the
usual `cargo fuzz` layout. This crate is its own workspace: the engine's
workspace, its checks and its tests never build it.

| Target | What it runs | What must hold |
| --- | --- | --- |
| `files_walk` | The files kit's walk (`agents::files::walk`) over a real folder tree, with symbolic links the input places and points anywhere, for paths given as they are or parsed as the kit parses a logical path | What the walk opened is inside the linked folder and is what the path it reports names there; nothing it opened is version-control metadata or inside it |
| `files_names` | The protected-name folding and checks (`agents::files::guard`) and the kit's parsing of a logical path | Folding twice is folding once; a protected name stays protected in any case; every place the kit protects is protected by the engine's names; a parsed place has only plain steps and parses again to itself |
| `unpack` | Unpacking a downloaded `.tar.gz` (`packaging::fuzzing::unpack_tar_gz`). The first input byte says whether the rest is the gzipped archive or a tar archive to gzip first | Nothing panics; nothing outside the destination is made, changed or linked to; a refused archive leaves the destination empty; an unpacked one holds only files, folders and links that lead inside |
| `macho` | Reading Mach-O headers (`packaging::macho::archs`, `packaging::minos::minimums`) and macOS versions as text | Nothing panics; no more architectures than the header has room for; a version shown parses back to itself |

The walk and the guard are already public in the `agents` crate. The
unpacking is private to `packaging`; its `fuzzing` feature adds a hidden
module, `packaging::fuzzing`, that calls it unchanged. Only this crate turns
the feature on.

## Running

The targets need a nightly toolchain and `cargo-fuzz`:

```sh
rustup toolchain install nightly
cargo install cargo-fuzz
```

From the repository root, with the sibling checkouts the engine builds on
in place (see the root `README.md`):

```sh
cargo +nightly fuzz list
cargo +nightly fuzz run files_walk -- -max_total_time=600
cargo +nightly fuzz run unpack -- -max_total_time=600
```

A run starts from `corpus/<target>/` and adds what it finds there. Inputs
that fail land in `artifacts/<target>/` (not kept); replay one with
`cargo +nightly fuzz run <target> artifacts/<target>/<file>`. A failure
that is fixed gets a test in the crate's own tests, and its input joins the
corpus.

Before the corpus is kept, it is made small again:

```sh
cargo +nightly fuzz cmin <target>
```

## The corpus

`seeds.py` writes the starting inputs (`python3 -I fuzz/seeds.py`): paths
with `..`, links, Unicode, NUL and protected names; small archives, valid
and broken, with links in and out, hard links, pipes and shut folders;
thin and universal Mach-O headers. The rest of `corpus/` is what the
fuzzer found and kept. Every input is small, and none is a program.

The targets write only below a fresh temporary folder (in `/dev/shm` when
there is one).
