# Connections: status

Newest first. The person's tool servers (`crates/connections`): kept, signed in to and called by the engine.

## 2026-12-13 · Catalogue: three more servers the window offers

- **Three more servers** in the catalogue (listed in [the catalogue](../mcp/catalogue.md)), in the developer and the work files: the ones the window offers that the engine did not know and that can be signed in to today. Two are signed in to in the browser, by registration. The third takes neither a registration nor a client id metadata document, so it is a `token` entry, the first of that kind: the person pastes a token, sent in `authorization`. `cargo xtask connectors-check` passes for each.
- **Not added, and why:** the window also lists servers whose sign-in servers take no registration and no client id metadata document (mail, calendar, documents and file storage, team chat, a task manager and a customer database). Each needs an app registered with its vendor ahead of time (`oauth-clients.json`, still empty), so there is no working profile to give them yet; until then they connect as custom servers do.
- **Tests:** the catalogue's own (`catalogue::tests`) cover the new entries: parsed, unique keys, `https://` addresses, lookup by key and address.

## 2026-12-09 · Local tool servers: closing tells writes to give up first

- **Closing a local tool server** now tells every write to give up before it stops reading the server's output (`stdio::StdioServer::close`), so the reader's own answer to the server gives up at once too.

## 2026-12-09 · Local tool servers: closing does not wait on a stuck write

- **Closing a local tool server returns promptly even while a write to it is stuck** (`stdio::StdioServer::close`): it first stops reading the server's output, fails every waiting request and tells every write to give up, then stops the group. Its input is closed at once if no write holds it, or by the write that holds it as it gives up or is dropped; a write started after the close never reaches the pipe. Before, a helper that left the server's group while holding its input, never reading, left a write on the full pipe waiting forever, and `close` with it.
- **Tests:** a stand-in that never reads its input, with a helper that moves to a process group of its own (checked) still holding that input, and a request too large for the pipe stuck writing, either not polled during the close or running in a task of its own alongside it: `close` returns, the request fails with "The tool server stopped." and the group is gone (`tests/stdio_group.rs`).

## 2026-12-09 · Local tool servers: stopped whole, lines capped

- **A local tool server runs as the leader of a process group of its own** (`stdio::StdioServer`), and closing it (`remove`, a restart) stops the whole group, so a launcher that forks the real server leaves nothing running. Its input is closed and its output no longer read. A server dropped without a close is stopped the same way.
- **A line from a local tool server may be at most 8 MiB** (`stdio::MAX_LINE`, the most an answer over HTTP may be). A server that sends a longer one is stopped and logged; every request waiting on it, and every later one, fails at once with "The tool server stopped."
- **Tests:** a stand-in that starts a helper in the background leaves it running neither after a close nor after a drop, and one that sends a line one byte over the cap is stopped (`tests/stdio_group.rs`). The event-stream fake records each message before it accepts it, so `answers_come_back_on_the_stream` sees the order the engine sent them in (`initialize`, `notifications/initialized`, `tools/list`, `tools/call`); the engine sends each message only after the one before it was accepted.

## 2026-12-09 · A connection that could not be saved leaves no token

- `Connections::add` keeps the token, then saves the list; a list that could not be saved now takes the token away again, so the vault holds nothing no connection names. Test: `connections/tests/add_kept.rs`.

## 2026-12-09 · Finance and science data servers

- **Seven more servers** in the catalogue, in a new data file (`crates/connections/catalogue/finance-and-science.json`, listed in [the catalogue](../mcp/catalogue.md)): market and company data, scholarly literature and life-science datasets. Each is over HTTP at one address and signed in to by registration; the person's own subscription decides what each returns. `cargo xtask connectors-check` confirmed each address, its transport and that its sign-in server takes registrations, and each address is the one its resource metadata names.
- **Tests:** `catalogue::tests` cover the new file (it is compiled in, parses and its keys are unique, and its addresses are `https://` without credentials).

## 2026-12-09 · Analytics, meetings and money servers

- **Eleven more servers** in the catalogue, in a new data file (`crates/connections/catalogue/analytics-meetings-and-money.json`, listed in [the catalogue](../mcp/catalogue.md)): analytics, monitoring, scheduling, payments and spend, automation, media and files. Each is over HTTP and signed in to by registration; four have one address per region (two, three or six). `cargo xtask connectors-check` confirmed each address, region by region, its transport and that its sign-in server takes registrations. Where a server offers both transports, the entry uses the HTTP one its resource metadata names.
- **A region for an existing entry:** one work-and-docs server now lists its EU address beside its main one, both confirmed by the check.
- **Tests:** `catalogue::tests` cover the new file (it is compiled in, parses and its keys are unique), and the check that every built-in address is `https://` without credentials and is found for its entry's key now runs on each regional address too.

## 2026-12-09 · Sign-in addresses and refreshes after a remove

- **Addresses a server names** for a sign-in (the resource metadata named in a refusal, the sign-in server, its sign-in page, token and registration endpoints) are checked before anything is sent there or opened (`connections::discovered`): `https://` only, no name or password in the address, and no loopback, private, shared (100.64/10), link-local, unique-local, unspecified, broadcast or multicast IP literal (an IPv4 address inside an IPv6 one included) and no `localhost` name. A tool server on this computer may name this computer, over plain `http` too; a tool server on the local network may name its own host. Names other than `localhost` are not looked up, so the check is on the address as written. A kept sign-in whose token endpoint fails the check is not refreshed. Redirects were never followed, and still are not.
- **A refresh that finishes after its connection is removed** writes nothing to the vault and its token is not used (`connections::kept`): each connection's sign-in has a generation, from one count that never repeats; a refresh writes only while its generation is current, under the lock that removing a connection and keeping a new sign-in take. A refresh that finishes after the person signed in again does not overwrite the new sign-in either. A sign-in that finishes after a remove still keeps nothing, now checked before the write instead of deleted after it.
- **Tests:** `tests/addresses.rs` (a sign-in server or endpoint named at plain http, private, link-local, unique-local and unspecified addresses, or with a password, refused before anything is sent; a server on loopback still signs in on loopback), `discovered::tests`, `kept::tests`, and in `tests/refresh.rs` a remove while the fake token endpoint holds a refresh. All on loopback; no network, no real timers.

## 2026-12-09 · Developer and data servers

- **Fourteen more servers** in the catalogue, in a new data file (`crates/connections/catalogue/developer-and-data.json`, listed in [the catalogue](../mcp/catalogue.md)): each over HTTP at one address, signed in to by registration. `cargo xtask connectors-check` confirmed each address, its transport and that its sign-in server takes registrations; three of them also answer without a sign-in, and their tools all say they only read.
- **Tests:** `catalogue::tests` checks that every data file under `crates/connections/catalogue/` is compiled in, so the per-entry checks (parsing, unique keys, `https://` addresses without credentials, lookup by key and address) cover each file.

## 2026-12-09 · The event-stream transport, regional and account addresses

- **The older event-stream transport** (`connections::sse`, see [the catalogue](../mcp/catalogue.md)), for catalogue entries marked `sse` only. A GET stream whose first `endpoint` event names where to POST; answers come back on the stream by id, and a server's ping is answered. The endpoint must be on the stream's own origin and is refused otherwise, before anything is sent. The HTTP transport's rules hold: no redirects, answers capped at 8 MB, the token on the stream and every POST, a refusal refreshed once or asking for a sign-in. A stream that ends fails the waiting requests and the later ones. It sits behind `rpc::Transport`, so sessions, approvals and events are unchanged.
- **Regional addresses:** `{"regions": [...]}` lists one address per region; lookup takes any of them, each compared whole as before.
- **Account addresses:** `{"template": {"variants", "parts"}}` declares the parts the person fills in, each a whole host label or path segment with a `[class]{min,max}` pattern. Lookup checks the filled address against the template: no `/`, `@`, `%`, `..`, port or empty part, and a host always ending in a fixed suffix, one variant per suffix. The wire does not change. The built-in data is unchanged: entries move to these forms as their addresses are checked.
- **Sign-ins:** a refresh ahead that fails is tried again only after 15 s on the engine's clock, not before every request. A sign-in server's description whose `issuer` is not the address it was found under is refused. A fixed-port sign-in page can listen on a listener handed to the engine already bound (`Options::sign_in_listener`), one sign-in at a time.
- **Connection ids** are read on `Options::clock`, and never repeat one in the list.
- **`connectors-check`** probes each regional address and skips templates.
- **Tests:** `tests/sse.rs` (a fake event-stream server: the endpoint event, a message and a ping, a dropped stream, an oversized answer, an endpoint on another origin, a refused token, plain HTTP for a custom connection), `template::tests`, regional and template lookup in `catalogue::tests`, the issuer check in `oauth::tests` and `tests/registered.rs`, the handed listener and a busy port in `tests/registered.rs`, the refresh back-off and ids in `tests/refresh.rs`. All on loopback and a manual clock; no network, no real timers.

## 2026-12-09 · Apps registered ahead of time, metadata documents, the clock

- **Two new auth profiles** (see [the catalogue](../mcp/catalogue.md)). `registered` signs in as an app registered ahead of time, named in `oauth-clients.json` at the repository root (vendor, public client id, issuer, redirect style, secret kind, scopes, consent-screen notes; empty for now). It is used only at its entry's own address and with its own sign-in server; another sign-in server is refused before the browser opens. `metadata_document` uses the address of a client id metadata document as the client id when the sign-in server says it takes those, and registers as before when it does not.
- **Redirect styles:** `loopback-any-port` (as before), `loopback-fixed` (the port from `ISONOMIC_SIGN_IN_PORT` in the engine's configuration, `Options::sign_in_port`), and `https-relay`, declared and refused for now in plain words.
- **Client secrets** are never in the repository. An `installed-app` secret is compiled in from `ISONOMIC_OAUTH_<CLIENT>_SECRET` when it is set at build time; a build without it, and a `confidential` client, refuse the sign-in in plain words. No secret reaches a log, an error, an event or a `Debug` print.
- **The clock.** `connections::Options` takes the engine's clock (`capsule_core::clock`). A token's end is read on it, and a token is refreshed a minute before it ends, not only after a refusal. A refreshed grant, a rotated refresh token included, is in the vault before its access token is sent, and is not used if it cannot be kept.
- **Protocol revision:** the engine asks for 2025-11-25 and still accepts the older revisions a server answers with.
- **Tests:** `clients::tests`, new `catalogue::tests`, `tests/registered.rs` and `tests/refresh.rs` (fake sign-in servers on loopback, a manual clock; no network, no real timers), and the revision a server answers with in `tests/http.rs`.

## 2026-12-09 · The connector catalogue

- **`connections::catalogue`** knows tool servers by key, from data files compiled in from `crates/connections/catalogue/` (see [the catalogue](../mcp/catalogue.md)). An entry gives the key, name, vendor, address (or an address template, kept but not yet matched), transport, auth profile (`register`, `token` with its header and where to get one, or `open`), the scopes to ask for, and tools to take as acting.
- **Lookup.** A connection whose key is an entry's and whose server is the entry's address (same scheme, host, port and path) is signed in to as the entry says: its scopes, a pasted token in its header, a browser sign-in refused in plain words for a token or open entry. Any other server, a known key at another host included, is a plain custom connection as before. The wire and `connections.json` do not change.
- **Read-only stays the server's word.** An entry can mark a tool as acting when its server says it only reads, never the reverse.
- **The first entries:** ten servers, each signed in to by registration over HTTP (listed in [the catalogue](../mcp/catalogue.md)). `cargo xtask connectors-check` (by hand, over the network; never in tests or CI) found each server asking for a sign-in and each sign-in server taking registrations.
- **Tests:** `catalogue::tests` (the data files parse, keys are unique, addresses are `https://` without credentials, the checks on an entry, lookup, re-basing to loopback only, acting marks) and `tests/catalogue.rs` (fake servers on loopback: a token entry's header and acting marks, the same key at another host left custom, an entry's scopes).

## 2026-12-09 · A refused pasted token says so

- **A connection whose pasted access token the server refuses fails in words** (`connections`). A 401, or a 400 or 403 whose challenge says `invalid_token`, to a pasted token is `failed` with "The server did not accept this access token. Paste a new one.", not `needs_sign_in` with no error, and the token is not kept. Any other 403 (the token may not do that one thing) fails that call and keeps the token. A connection added without a token keeps asking for a sign-in, and a signed-in one still refreshes first. Closes #115.

Earlier entries: [Connections, earlier](connections-earlier.md).
