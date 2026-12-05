# Plan: Chat V2 projects and memory (`crates/projects`)

Status: engine side built and tested; the wire methods wait on an SDK change that needs master approval (see "Wire" below).

## What it is

A **project** groups an app's conversations under a name, its own instructions and its own files. Each project has a **memory**: short notes the model reads and updates across the project's conversations, and the person can see and edit.

Projects belong to an app, as sessions do. Chat owns its projects; the shell may name an app, as for `sessions.purge`. Another app's project is `not_found`, never `capability_denied`, so ids leak nothing.

## Model

| Thing | Fields | Limits |
| --- | --- | --- |
| Project | `id` (`project-<n>`, minted by the engine), `app`, `name`, `instructions`, `revision`, `created_at`, `updated_at`, `archived` | name 1–120 characters, no control characters; instructions ≤ 16 KiB |
| File | `name`, `text`, `bytes`, `added_at` | ≤ 64 KiB each, ≤ 32 files, names unique in the project |
| Memory note | `key`, `text`, `by` (`person` or `model`), `updated_at` | key 1–64 of `[a-z0-9_-]`; text ≤ 2 KiB; ≤ 64 notes |

Files are text: the app turns a document into text before adding it. Binary files and blob references are a later step.

`revision` goes up by one on every change to the project, its files or its memory, in the same transaction as the change.

## Storage

Tables `projects`, `project_files` and `project_memory` in the registry database (`CapsulePaths::registry_db`), beside the session tables. Every change is one transaction. Deleting a project deletes its files and memory; its conversations stay (they are the person's) and keep their preset version.

**Persist, then publish:** a change is committed before its preset is registered with the host and before any subscriber hears of it.

## How a conversation joins a project

A project is offered to the host as a **preset of the owner app**, with the id of the project (`project-<n>`) and the project's revision as its version (or one past the host's latest, when the host already has that revision with other text, as after a change to the built-in `chat` preset). The engine composes it from the built-in `chat` preset:

- its name is the project's;
- a prompt section `project` follows the persona: the instructions, then the files (whole, up to a 24 KiB budget; the rest by name only), then the memory as it stood;
- `memory_read`, `memory_write`, `memory_forget` and `project_file` join the allowed tools.

So with the wire as it is:

- `sessions.create { preset: "project-3" }` starts a conversation in project 3;
- `sessions.list { preset: "project-3" }` lists the project's conversations;
- `presets.list` shows the projects as presets.

A conversation keeps the preset version it was created with, as every session does. Changes to the instructions and files reach the next conversation; memory is current in every conversation through `memory_read`. The host keeps presets in memory, so the engine registers every live project's preset again at start, before the broker serves. A project is skipped only when the host's latest version is at its revision or past it with exactly the text the engine composes now; a changed built-in preset registers again. A project that fails to register is logged and left out; the engine and the other projects still start, and its next change registers it.

## Memory tools

Engine tools, offered to sessions of an app that has a project; the project is the one the session's preset names. In any other session they answer an error the model can read.

- `memory_read {}`: every note, newest first. Reads private data.
- `memory_write { key, text }`: add or replace a note, marked `by: model`. Local only: no approval.
- `memory_forget { key }`: remove a note.
- `project_file { name }`: one file's text, for files left out of the prompt.

The tools reach models that call tools; the prompt section carries the memory for those that do not. Neither reaches another project's memory.

## Wire (needs master)

Additive only: new methods on the existing `agents` interface (the caller needs the `agents` capability) and no change to any existing shape. The engine implements them now in `projects::wire` over JSON, with the shapes below, and its tests call them there. Plugging them into the broker needs the matching `Call` variants in `isonomic-sdk` `crates/proto`, which is the SDK wire interface: **needs-master**, filed for the orchestrator rather than made here.

| Method | Params | Result |
| --- | --- | --- |
| `projects.create` | `{ name, instructions? , app? }` | `Project` |
| `projects.list` | `{ archived?, app? }` | `{ projects: [Project] }` |
| `projects.get` | `{ project }` | `{ project: Project, files: [FileSummary], memory: [MemoryNote] }` |
| `projects.update` | `{ project, name?, instructions?, archived? }` | `Project` |
| `projects.delete` | `{ project }` | `{}` |
| `projects.file_put` | `{ project, name, text }` | `FileSummary` |
| `projects.file_get` | `{ project, name }` | `ProjectFile` |
| `projects.file_remove` | `{ project, name }` | `{}` |
| `projects.memory_put` | `{ project, key, text }` | `MemoryNote` (`by: person`) |
| `projects.memory_remove` | `{ project, key }` | `{}` |

`app` is for the shell only (an app naming one is `capability_denied`; the shell naming none is `bad_request`). Errors: `bad_request` for a field outside its limits, `not_found` for an unknown project, file or note, `too_large` for a file or instructions over their limit or a project over its counts.

Later, also needs-master: a `project` event on the app's subscription, so a second window sees edits.

## Not in this step

- Binary files and blob references.
- Recall by relevance (the harness's `MemoryStore` trait): memory is small enough to read whole.
- Moving an existing conversation into a project: it would need a session's preset to change, which the host does not allow.
