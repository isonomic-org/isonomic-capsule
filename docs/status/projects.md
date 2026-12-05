# Projects status

Newest first. Plan: [`docs/plans/projects.md`](../plans/projects.md).

## 2026-12-05 · Re-registration at start

- **A changed built-in preset reaches the host:** a project's preset is skipped only when the host's latest version is at the project's revision or past it with the same text; otherwise it is registered one version past the host's latest. Before, an unchanged revision kept a preset composed from an older built-in `chat` preset.
- **One failing project no longer stops the engine:** `Projects::attach` tries every project and returns those that did not register; the binary logs them and starts.
- **Tests:** `tests/registration.rs` (persist then register then publish, moved from `wire_and_tools.rs`; a changed base preset registers again and later changes go past it; a refused project holds back no other).

## 2026-12-04 · Engine side built

- **Built:** the `projects` crate: the store (projects, text files, memory notes; scoped to the owner app, one transaction per change, revision per change), the project preset composed from the built-in `chat` preset, the project tools (`memory_read`, `memory_write`, `memory_forget`, `project_file`), and the `projects.*` handler over JSON (`projects::wire::handle`).
- **In the engine:** the binary opens the projects on the registry database, offers the project tools to the agents host, and registers every project's preset before the broker serves.
- **Tests:** `crates/projects` unit tests (limits, store, preset), `tests/wire_and_tools.rs` (scoping, errors, persist then register then publish, tools in and out of a project), `tests/project_chat.rs` (a conversation over the socket with a scripted model: the prompt carries the instructions, files and memory; `memory_write` saves a note the next conversation starts with; a restarted engine registers its projects again).
- **Open, needs master:** `projects.*` on the socket needs `Call` variants and fixtures in the SDK's proto crate (an SDK wire interface change). Shapes: the plan's "Wire" table.
- **Not yet:** binary files and blob references; a `project` event for other windows; moving an existing conversation into a project.
