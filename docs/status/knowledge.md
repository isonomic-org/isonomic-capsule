# Knowledge base: status

Newest first. The shared knowledge base (`crates/knowledge`). Design: [knowledge-base.md](../knowledge-base.md).

## 2026-12-05 · Storage, the Markdown shadow, search and agent tools

- **Storage.** Each document is `knowledge/docs/<id>.editor.json` in the editor's format (version 1, `com.isonomic.editor`, defined provisionally in the design note because the editor toolkit has none yet) and its shadow `<id>.md`. `index.db` holds revisions, file hashes and stamps, and an FTS5 table. Files are replaced whole; the index row and the searchable text are committed together, and changes are announced after (`KnowledgeBase::subscribe`).
- **Sync.** A full pass at start, then a stamp-gated pass before each call. An edited shadow becomes the next revision, an edited editor file gets a new shadow, a missing shadow is restored, and a deleted editor file deletes the document. A dropped-in Markdown file becomes a new document. When both files changed, the editor file wins and the shadow is kept as `<id>.conflict.md`. A damaged editor file is reported and left alone.
- **Search.** Every word must match, the last as a prefix, with stems and accent folding. Titles count four times. Typed operators are only words. Results come with a snippet and highlight ranges.
- **Agents.** `knowledge_search` and `knowledge_read` (Markdown), through the new `agents::Parts::tools`. The engine opens the knowledge base at start and offers both tools when it opens.
- **Wire: not routed yet.** `knowledge.list`, `get`, `put`, `put_markdown`, `delete` and `search` are built and tested in `knowledge::wire`, with the access rule (shell; apps by a `knowledge` capability, `write` to change). They need new variants in the SDK's wire types. That is an SDK wire change for the orchestrator to request and approve (needs-master).
- **Tests:** `crates/knowledge/tests/` (`markdown.rs`: round trip, canonical output, escaping; `sync.rs`: revisions, conflicts, outside edits, crash repair; `interface.rs`: search, the wire JSON contract and access, the agent tools). All hermetic: temp folders and a manual clock.
