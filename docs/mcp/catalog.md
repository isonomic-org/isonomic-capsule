# Tool server catalog

The connectors the two big assistant directories offer, checked on 2026-12-05, and how each becomes a connection in the engine. The rows are in the three files listed under [Rows](#rows); the same rows, machine-readable, are in [`catalog.json`](catalog.json) and [`catalog-partners.json`](catalog-partners.json) (`columns` names each field of a row). The build order is in [`build-plan.md`](build-plan.md).

## Columns

- **Key**: the catalogue key the shell sends with `connections.add` and the engine's catalogue entry is found by.
- **On**: which directory lists it. `a` is the first assistant's connector directory, `b` the second's app and connector directory, `ab` both, `-` neither (a sibling of a listed one, built with it).
- **Server**: the vendor's own remote tool server. Every address is `https://` (left off in this table only). `{name}` marks a part the person gives (their account or workspace). `host-only`: the listed one runs only inside that directory's own product; `none`: there is no remote server; `unverified`: announced, address not yet seen on a vendor page; `vendor-hosted`: exists, address kept out of these files because its host name names another AI system, which stays unnamed (see the build plan's open question). In the JSON, `url` is the full `https://` address or `null`, and `url_status` says which: `public` (a fixed address), `tenant` (an address with `{name}` parts, filled from the person's account), or one of `host-only`, `none`, `unverified`, `vendor-hosted` with `url` `null`.
- **Tr.** (transport): `http` the streamable HTTP transport, `sse` the older event-stream transport, `-` none.
- **Auth**:
  - `dcr`: browser sign-in with dynamic client registration. The engine signs in to these today, over `http`.
  - `cimd`: sign-in with a client id metadata document (an address Isonomic hosts), registration as fallback.
  - `app`: sign-in that needs an OAuth client registered with the vendor ahead of time.
  - `allowlist`: sign-in only for clients the vendor has admitted.
  - `tenant`: an address per account; sign-in through that account's own OAuth setup.
  - `oauth`: browser sign-in, with how the client is admitted not yet known.
  - `key`: a token or key the person pastes.
  - `none`: no sign-in.
  - `service`: Isonomic's own secret or signing key, held by an API service Isonomic runs (with `Reg.` `y` when an app registration comes first).
  - `partner`: no public route; a partnership with the vendor is the only way in.
  - `+key` means a pasted token also works. `?` after any value means it is not yet confirmed: `cargo xtask connectors-check` (batch F1) settles it.
- **Reg.**: `y` when Isonomic must register a developer app or apply for access first. The list is in the build plan.
- **Build**:
  - `proxy`: connect to the vendor's server.
  - `own`: the engine's own built-in server, over the vendor's public API.
  - `own+proxy`: our own until the vendor admits us, then theirs.
  - `partner`: nothing to build until a partnership exists.
- **Batch**: the pull request that adds it (see the build plan).
- **Conf.**: `high` when the address and auth were read on the vendor's own pages; `med` from a vendor announcement or a well-kept list; `low` from memory or a single source.

## Rows

The rows are split by build approach. `cargo xtask catalog-check` (also a test in `cargo test`) checks that these files and the JSON agree.

| File | Rows | JSON |
|---|---|---|
| [`catalog-proxy.md`](catalog-proxy.md) | `proxy`: C1 to C6, C12 | [`catalog.json`](catalog.json) |
| [`catalog-own.md`](catalog-own.md) | `own`, `own+proxy`: C7 to C11 | [`catalog.json`](catalog.json) |
| [`catalog-partners.md`](catalog-partners.md) | `partner`: X | [`catalog-partners.json`](catalog-partners.json) |

## Notes

- **Older addresses are retiring.** Asana's first server closed on 2026-05-11, Notion's event-stream address closes on 2027-02-23, and Atlassian's v1 address moves to v2 on 2027-03-01. The catalogue keeps only the streamable HTTP address wherever one exists.
- **Regional servers:** Intercom and Amplitude have an EU address (`mcp.eu.intercom.com/mcp`, `mcp.eu.amplitude.com/mcp`). Each entry starts with the main one, and F3 adds the EU one.
- **Google Workspace** servers are generally available. Each needs one Google Cloud project with the product's API and its tool server API turned on, a consent screen, and an OAuth client marked for agent use. None takes dynamic registration.
- **Microsoft** has no public remote server. Our built-in servers (C7, C8) cover what both directories list, over its public API with one registered app.
- **Batch X apps** run only inside the second directory's product, with no public API for a person's own account.
- **Popularity** is not published by either directory. Rows follow the order of the directories' own announcements and help pages.
