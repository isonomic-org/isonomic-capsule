# Projects status

Newest first. Plan: [`docs/plans/projects.md`](../plans/projects.md).

## 2026-12-04 · Engine side built

- **Built:** the `projects` crate: the store (projects, text files, memory notes; scoped to the owner app, one transaction per change, revision per change), the project preset composed from the built-in `chat` preset, the project tools (`memory_read`, `memory_write`, `memory_forget`, `project_file`), and the `projects.*` handler over JSON (`projects::wire::handle`).
- **In the engine:** the binary opens the projects on the registry database, offers the project tools to the agents host, and registers every project's preset before the broker serves.
- **Tests:** `crates/projects` unit tests (limits, store, preset), `tests/wire_and_tools.rs` (scoping, errors, persist then register then publish, tools in and out of a project), `tests/project_chat.rs` (a conversation over the socket with a scripted model: the prompt carries the instructions, files and memory; `memory_write` saves a note the next conversation starts with; a restarted engine registers its projects again).
- **Open, needs master:** `projects.*` on the socket needs `Call` variants and fixtures in the SDK's proto crate (an SDK wire interface change). Shapes: the plan's "Wire" table.
- **Not yet:** binary files and blob references; a `project` event for other windows; moving an existing conversation into a project.
