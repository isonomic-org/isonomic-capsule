# Contributing to isonomic-capsule

## Design rules

1. **Hermetic tests only.** Injected clocks and hardware, stand-in binaries, fake protocol servers. No test may depend on free memory, real timers, the network or an installed service.
2. **Allow-listed child environments.** Every child gets a `ChildEnv`. Nothing is inherited from the engine's own environment.
3. **Persist, then publish.** Write the registry before notifying any subscriber.
4. **The engine owns ports and paths.** Nothing hardcodes one. Services listen on Unix sockets inside the Capsule directory where they can.
5. **Probes speak the real protocol.** No probe shells out to a client tool.
6. **Small files.** Every source and doc file stays under 20 KB. Split by responsibility.
7. **Names.** `ISONOMIC_` for environment variables, `com.isonomic.` for identifiers.
8. **Binaries are never committed.** Bundled services are downloaded, pinned and verified.
9. **The engine knows nothing about windows.**
10. **Ported code keeps its behaviour and its tests.** A behaviour change to a ported module needs a maintainer's approval first.

## Pull requests

- Branch from main and open a pull request with one topic. Required checks: "rust / fmt, clippy, test (ubuntu-latest)" and "rust / file sizes and names". The dependency licence check must pass too.
- Before pushing: `cargo fmt --all`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`.
- The SDK is a sibling checkout (`../isonomic-sdk`). CI checks it out at the commit in `SDK_REF`.
- Docs change with behaviour.
- Commit style: `feat|fix|docs|chore(scope): summary`.
- Never commit secrets, keys or tokens. Report a security problem as `SECURITY.md` describes.

## Licence

- This repository is licensed AGPL-3.0-or-later. Keep `LICENSE` unmodified, keep `license = "AGPL-3.0-or-later"` in every `Cargo.toml`, and start every new source file with `Copyright 2026 Anud Inc.` and `SPDX-License-Identifier: AGPL-3.0-or-later`. Keep existing copyright and licence notices.
