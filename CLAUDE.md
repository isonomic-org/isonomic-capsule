# isonomic-capsule

Headless engine for Isonomic Desktop. A Rust workspace. The spec is `isonomic-desktop/docs/architecture/`, one folder per area with `spec.md` and `status.md`.

## Rules

1. **Hermetic tests only.** Injected clocks and hardware, stand-in binaries, fake protocol servers. No test may depend on free memory, real timers, the network or an installed service.
2. **Allow-listed child environments.** Every child gets a `ChildEnv`. Nothing is inherited from the engine's own environment.
3. **Persist, then publish.** Write the registry before notifying any subscriber.
4. **The engine owns ports and paths.** Nothing hardcodes one. Services listen on Unix sockets inside the Capsule directory where they can.
5. **Probes speak the real protocol.** No probe shells out to a client tool.
6. **Small files.** Every source and doc file stays under 20 KB. Split by responsibility.
7. **Names.** `ISONOMIC_` for environment variables, `com.isonomic.` for identifiers. No other product, repo or account name anywhere: code, comments, commits, branches, issues, docs.
8. **Binaries are never committed.** Bundled services are downloaded, pinned and verified.
9. **The engine knows nothing about windows.**
10. **Ported code keeps its behaviour and its tests.** A behaviour change to a ported module is a decision, not a fix: it needs explicit approval first.

## Workflow

- One task per branch and pull request. A merge needs every required check green (see Contributing).
- Before pushing: `cargo fmt --all`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`.
- Docs change with behaviour: update `docs/status.md` (newest first) in this repo.
- The SDK is a sibling checkout (`../isonomic-sdk`). CI checks it out at the commit in `SDK_REF`.
- Commit style: `feat|fix|docs|chore(scope): summary`.

## Contributing

- Only change this repository. A change another repository needs is filed there, in its `docs/requests.md` or as an issue.
- Start from main, the open pull requests and `docs/status.md`. Finish, update or close open pull requests and branches rather than starting over.
- Commit as Omar Qadmiri <omar@isonomic.com>; check `git config user.email` first. Commit and push work in progress often.
- This repository is public and licensed AGPL-3.0-or-later: keep LICENSE at the root unmodified, keep `license = "AGPL-3.0-or-later"` in every Cargo.toml, and start every new source file with `Copyright 2026 Anud Inc.` and `SPDX-License-Identifier: AGPL-3.0-or-later`. Never remove an existing copyright or licence notice. Never rename or delete a repository. Never commit secrets, keys or tokens.
- In code, comments, commits, branches, issues and pull requests, never name a third-party product or company, another AI system, or an older product name.
- No attribution lines in commit messages or pull request descriptions: no assistant or tool credits, session links or "generated with" lines.
- Branch from main and open a pull request. Required checks: "rust / fmt, clippy, test (ubuntu-latest)" and "rust / file sizes and names"; the dependency licence check must pass too. Pull requests and pushes to main run on Linux only; the macOS job runs only when the workflow is started by hand.
- A pull request merges once every required check is green and it has been reviewed. Changes to the session event schema (harness-core), the SDK wire interface (isonomic-sdk proto) or isonomic-org/.github get the label `needs-master` and wait for maintainer approval before merging.
- CI time is limited: run fmt, clippy and the tests locally first, push each pull request once, batch related changes, and don't trigger extra macOS runs.
- If something needed is missing (a repository, a secret, a tool, access), say exactly what and stop. Don't mock or guess around it.
- Performance targets are measured on a 2020 13-inch x86-64 laptop running macOS.
