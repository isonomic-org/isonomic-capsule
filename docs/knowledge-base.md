# The shared knowledge base

Design note. Status: storage, the Markdown shadow, search and the agent tools are built (`crates/knowledge`). **The wire interface needs a change to the SDK's wire types** that is not made yet (see [Wire](#wire-proposed-needs-the-sdk)). History: [status/knowledge.md](status/knowledge.md).

## What it is

The Capsule's shared documents, readable by everyone who works in it: the person (through the window and Isonomic Editor), agents in their sessions, and apps such as Chat. Each document is stored in the editor's own format. Next to it is a **Markdown shadow**: the same content as plain Markdown, which the engine keeps in step. The editor file is what the editor opens. The shadow is what models, command-line tools and people with a text editor read and write. Every document is indexed for full-text search.

The engine knows nothing about windows (rule 9). It stores, syncs, indexes and answers. How a document is shown and edited is the editor toolkit's business.

## The editor's format, version 1

**Provisional.** The editor toolkit (`isonomic_app::editor` in the SDK) is reserved and still empty, so there is no editor format to follow yet. The engine defines the smallest one that serves a knowledge base. The editor's owner should adopt it or replace it. A replacement is a new `version` that the engine learns to read; documents already stored are migrated forward and never rewritten silently. Identifier: `com.isonomic.editor`.

```json
{
  "format": "com.isonomic.editor",
  "version": 1,
  "title": "Release checklist",
  "blocks": [
    {"type": "heading", "level": 1, "content": [{"text": "Before the release"}]},
    {"type": "paragraph", "content": [
      {"text": "Run "}, {"text": "cargo test", "marks": ["code"]},
      {"text": " and read the "}, {"text": "whole", "marks": ["bold"]},
      {"text": " log. See "}, {"text": "the notes", "link": "https://example.com/notes"}
    ]},
    {"type": "list", "ordered": true, "items": [[{"type": "paragraph", "content": [{"text": "Tag"}]}]]},
    {"type": "code", "language": "sh", "text": "make release"},
    {"type": "quote", "blocks": []},
    {"type": "rule"}
  ]
}
```

- **Blocks:** `heading` (level 1 to 6), `paragraph`, `list` (`ordered`, each item a list of blocks), `code` (optional one-word `language`), `quote` (blocks), `rule`.
- **Text** is a list of runs. Each run has `text`, optional `marks` (`bold`, `italic`, `strike`, `code`) and an optional `link`. A newline inside a paragraph's text is a line break.
- **Rules:** the format and version must match. The title is one line, 1 to 200 characters. Quotes and lists nest at most 16 deep. A stored document is at most 1 MiB. Unknown fields and block types are refused, not dropped, so nothing is lost by a round trip through an engine that does not know them.
- **Canonical form:** before storing, the engine sorts and dedupes marks, drops empty runs, joins neighbouring runs that look the same, trims the title, trims line breaks at a paragraph's edges and trailing newlines in code, and drops empty paragraphs and lists (Markdown has nothing that stands for them).

## On disk

Everything is under the Capsule directory, at `CapsulePaths::knowledge_dir()` (`<capsule>/knowledge`, rule 4):

| Path | What |
|---|---|
| `docs/<id>.editor.json` | The document in the editor's format. **The truth.** |
| `docs/<id>.md` | Its Markdown shadow. |
| `docs/<id>.conflict.md` | Kept only when both files changed at once (below). |
| `index.db` | SQLite: one row per document (title, revision, time, a hash and a file stamp of both files) and an FTS5 table of titles and text. |

Ids are `kb_` and 16 lowercase hex digits from the system's random source. Only ids of that shape are accepted, so an id is always safe in a file name. Files are replaced whole: written to a hidden file beside the target, synced, renamed, and then the folder is synced.

**Revisions** start at 1 and go up by one with each saved change. They are kept in the index. An index lost with the files kept is rebuilt with every document at revision 1, so a client holding an older revision gets a conflict and fetches again.

## Keeping the shadow in sync

Every save writes the editor file, then the shadow, then the index row and the searchable text in one transaction, and only then announces the change (rule 3). A *pass* brings files and index back into agreement. It runs in full when the engine starts, hashing every file. Before each list, read, write and search it runs again, reading only files whose stamp (file number, size, modification time) moved.

| Found | Done |
|---|---|
| The shadow changed | Read it back into the editor's format and save it as the next revision. The shadow is rewritten in canonical form. If it reads back as the same document (only the spelling of the Markdown changed), the file is left as it is. A shadow with no front matter title keeps the document's title. |
| The editor file changed | Save it as the next revision with a new shadow. |
| Both changed | The editor file wins. The edited shadow is moved to `<id>.conflict.md` and reported. A shadow that already matches the new editor file (a crash between the two writes) is not a conflict. |
| The shadow cannot be read back (nested too deep, too large) | Moved to `<id>.conflict.md` and reported; a new shadow is written from the editor file. |
| The shadow is missing | Write it again. |
| The editor file is gone | The document is deleted: its shadow and index row go too. |
| The editor file does not parse | Reported as damaged and left alone. The last good text stays searchable. |
| A Markdown file with no document | A new document under a new id. Its title is the front matter's, or a leading level-1 heading, or the file name. The original file is removed. One the format cannot hold is reported and left where it is. |

A write through the interface first takes in edits made from outside, so a client whose `base_revision` predates an agent's shadow edit gets `revision_conflict` and loses nothing.

**The shadow's Markdown** is CommonMark plus `~~strike~~`, with the title in front matter:

```markdown
---
title: Release checklist
---

# Before the release

Run `cargo test` and read the **whole** log. See [the notes](https://example.com/notes).
```

Rendering is canonical: rendering what was read from a rendering gives the same bytes. Characters that Markdown would read as markup are escaped. Spaces at the edge of a marked run go outside the delimiters. Two lists in a row use different markers so they stay two lists. Markdown from elsewhere is read as well as it can be: raw HTML and tables become plain text, an image becomes its alt text linked to the image, indented code becomes a code block. A rare known gap: emphasis wedged between punctuation and a letter (`a**"b"**c`) can read back unmarked. The editor file keeps the marks either way.

## Search

SQLite FTS5 on titles and plain text, using the Porter stemmer and Unicode folding (so `creme` finds `crème`). Every word of the query must match; the last word may be the start of a word. A match in the title counts four times one in the body. The query is split into words and each word is quoted, so nothing typed is read as an operator. At most 16 words and 1000 characters; 10 results by default, 50 at most. Each result has the id, title, revision, time, a score (only the order means anything), a one-line snippet and the byte ranges in it that matched.

**Next, not built:** semantic search over the vector database, with embeddings from `models.embed`. A document's embedding is a resource derived from it (`derived_from`, R7), so its grant follows the document's.

## Agents

Two engine tools, offered to sessions whose preset allows them (`agents::Parts::tools`, filled by the engine binary):

- `knowledge_search {query, limit?}`: lines of `- <title> (id <id>): <snippet>`.
- `knowledge_read {id}`: the document's Markdown shadow, cut at 16,000 characters.

Both only read and run in parallel. Their effects are *reads private data* and *ingests untrusted content*: anyone in the Capsule can write a document, so the policy treats what comes back as untrusted. Agents write through the shadow files (or, once the wire is in, through `knowledge.put_markdown`). A write tool for sessions would need the harness's approval flow and is left for a later change.

## Wire (proposed; needs the SDK)

> **WIRE CHANGE.** This adds a new interface to the SDK's wire types (`isonomic-proto`): new `Call` and `Reply` variants, two new error codes, an `Interface::Knowledge` and a manifest capability. It is additive: no existing call, reply or code changes, and older clients never see any of it. Under the standing rules, a change to the SDK wire interface gets the `needs-master` label and is not merged by its author. The SDK is read-only from this repository, so nothing here changes it. The engine side is built and tested in `knowledge::wire`, whose JSON tests (`crates/knowledge/tests/interface.rs`) are the contract. The broker routes it once the SDK has the variants.

| Method | Params | Reply |
|---|---|---|
| `knowledge.list` | none | `knowledge_documents`: `[Summary]`, most recently changed first |
| `knowledge.get` | `id`, `form?` (`editor`, `markdown`, `both`; default `both`) | `knowledge_document`: `Summary` fields plus `editor?`, `markdown?` |
| `knowledge.put` | `id?`, `base_revision?`, `document` | `knowledge_saved`: `Summary` |
| `knowledge.put_markdown` | `id?`, `base_revision?`, `markdown` | `knowledge_saved`: `Summary` |
| `knowledge.delete` | `id`, `base_revision?` | `knowledge_deleted`: `{id}` |
| `knowledge.search` | `query`, `limit?` | `knowledge_hits`: `[Hit]` |

`Summary` is `{id, title, revision, updated_at}` (Unix seconds). `Hit` is `Summary` plus `score`, `snippet` and `highlights` (`[[start, end], …]`, byte ranges). With no `id`, a put makes a new document. With an `id`, the document must exist. With `base_revision`, the save is refused unless the document is at that revision. Saving what is already there changes nothing.

**Errors.** These codes exist already: `not_found` (no such document, or an id the engine could not have made), `bad_request`, `capability_denied` and `internal`. Two are new: `revision_conflict`, with `current_revision` beside `message`, like `memory` beside `insufficient_memory`; and `invalid_document` (not the editor's format or against its rules, with a plain sentence saying which).

**Access.** The shell reads and writes. An app needs `"knowledge": {"write": false}` in its manifest to read, and `"write": true` to change anything; without the capability every call is `capability_denied`. Chat asks for read. Under R7 each document becomes a resource owned by the person, collection `com.isonomic.knowledge`, and every call goes through `check` like the other data calls.

**Events.** Each saved change is a `knowledge` event `{id, revision, kind: "saved" | "deleted"}` on the shell's status subscription, and on `events.subscribe` for apps with the capability. It is sent after the index commit (`KnowledgeBase::subscribe` today).

**Request to the SDK** (to be filed there by the orchestrator; this job may not write to other repositories): add the six calls with the shapes above, `Reply::Knowledge*`, `ErrorCode::RevisionConflict` and `InvalidDocument` with `WireError::current_revision`, `Interface::Knowledge` with its manifest capability and `auth` rule, the `knowledge` event, the testkit's in-memory engine and conformance checks against these JSON shapes. Then the engine adds a `broker::Knowledge` seam like `broker::Connections`, and the conformance run uses the real knowledge base.
