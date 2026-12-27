# Connections, earlier

Newest first. Older entries of [Connections](connections.md), moved here to keep that file small.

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

Earlier entries: [Connections, earlier](connections-earlier.md).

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

## 2026-11-27 · Connected apps in chat sessions

- **Pins:** `SDK_REF` da00077, `INFERENCE_REF` 6f71866, the harness at ef14f17, as the SDK pins it (d7d8ab6 since; see the later entries). `UI_REF` stays 6e0c4a5.
- **Chat sessions get the connected-app tools** (`connections`, `connection_read`, `connection_act`, from `harness_toolkit::connected`) over the engine's connections. `connection_act` waits for the person's approval. See the entries below.
- **`Connections::operations`** lists a connection's tools with their input schema and `reads_only` from the server's `readOnlyHint` (false when it says nothing).

## 2026-11-27 · Tool server connections

- **A new crate, `connections`,** keeps the person's tool servers and answers `connections.list`, `add`, `sign_in`, `remove` and `tools` for the shell (`connections::wire::Wire` behind `broker::Connections`). Each change of state is a `connection` event on the shell's status subscription. See the entries below.
- **The conformance run** now uses the real connections in place of the in-memory stand-in.
- **Not yet:** the connected-app tools in chat sessions. They need the harness at ef14f17 (`harness_toolkit::connected`, `Connections::operations`), which comes with the SDK's repin. The code is ready for that change.

## 2026-12-06 · The connections file survives a power cut

- **`connections.json`** is written to a part file of its own name, synced, renamed into place, and the folder is synced (`capsule_core::durable::write`). Before, it was renamed without a sync, so a power cut could leave an empty file and the engine without connections.
- **Tests:** `store::tests` (replaced whole, nothing left beside it, a failed save keeps the old list) and `capsule_core::durable::tests`.

## 2026-11-27 · Connection tools only when something is connected

- **`Service::offered`** is true only while a connection is ready, so a new chat session with nothing connected is not offered `connections`, `connection_read` or `connection_act`, and the preset's tools section is left out of its prompt. Before this, the small local model answered plain requests with "I don't have access to a ... connected to your device". A session keeps the tools it started with.
- **Harness** at d7d8ab6 (harness #56, `Tool::offered` and `Connections::offered`); SDK_REF moves to the SDK at that harness.
- **Test:** `service::tests::nothing_ready_means_the_tools_are_not_offered`; `agents/tests/connected_apps.rs` still sees the tools with a ready connection.

## 2026-11-27 · Connected apps in chat sessions

- **Chat sessions** get `connections`, `connection_read` and `connection_act` (`harness_toolkit::connected`) over `connections::service::Service` when the engine has its connections. A read-only tool goes through `connection_read`; any other through `connection_act`, which waits for the person's approval.
- **`operations`** gives each tool's name, description, input schema and `reads_only` (the server's `readOnlyHint`, false by default).
- **Test:** `agents/tests/connected_apps.rs`. A scripted model reads through the stand-in local server and the result reaches its next request; an act waits for approval and nothing is sent before it.

## 2026-11-27 · Connections: local and remote tool servers, browser sign-in

- **What is kept.** The list is `connections.json` in the Capsule directory: each connection's id, name, catalogue key and server, and no secrets. It is written whole to a temporary file and renamed into place before any event goes out (persist, then publish). Secrets (a pasted token, a sign-in's tokens) are kept in the login keychain under `com.isonomic.connections`, the way the identity crate keeps its seed. They are kept in memory on other systems and for a scratch Capsule, so they last one run there. A removed connection's secrets are deleted, and its server is stopped.
- **The protocol.** JSON-RPC 2.0 (`connections::rpc`): `initialize` with protocol revision 2025-06-18 (an older one the server answers with is accepted), then `notifications/initialized`, `tools/list` following `nextCursor` (at most 20 pages), and `tools/call`. A server's own `ping` is answered and its other requests get "method not found". A tool is read-only only when its server says so (`annotations.readOnlyHint`); otherwise it acts.
- **Local servers** (`connections::stdio`): a command and its arguments, one message a line on its standard input and output. The child's environment is cleared and given only what the engine allows: the minimal set (`ChildEnv::minimal`), a search path with the usual command-line tool folders, and the home folder. Its standard error is dropped, since a server may print secrets there. A request waits at most 60 s.
- **Remote servers** (`connections::http`): `https://` only (plain HTTP to 127.0.0.1 or localhost only). Each message is a POST that accepts JSON or an event stream. The session id the server gives on `initialize` and the agreed protocol revision go on every later request. No redirect is followed, so a token never goes to another host. Answers are capped at 8 MB.
- **Sign-in** (`connections::oauth`, `connections::loopback`): the authorization code flow with PKCE (S256).
  - **Discovery:** the protected-resource metadata comes from the address in the server's `WWW-Authenticate` refusal, or from `/.well-known/oauth-protected-resource` beside the server's path, then at its root. It names the authorization server, whose metadata comes from `oauth-authorization-server` or `openid-configuration`. A server with no resource metadata is its own authorization server.
  - **Registration:** the engine registers itself each time (dynamic client registration, `token_endpoint_auth_method: none`). It holds no client id made ahead of time. A server that takes no registrations is refused in plain words, which suggest a pasted token.
  - **The return:** a listener on 127.0.0.1, at a port the system picks, takes one return to `/callback` with the right `state`, for up to ten minutes. A return with another state is ignored.
  - **Tokens:** the code is traded with the verifier and the `resource`. A refused token is refreshed once with the refresh token and kept again. Tokens never reach a log, an error or a `Debug` print.
- **A pasted secret** is sent as a bearer token and never refreshed.
- **States:** `connecting` while it starts, `ready` with its tools, `needs_sign_in` when the server refuses without a token, and `failed` with plain words. Every change is published. On engine start each kept connection reconnects.
- **For the harness** (`connections::service::Service`): `harness_toolkit::services::Connections`. A handle is a connection's id and its operations are its tools. Every app sees every ready connection until app manifests name the connections they need. Results are cut to 16 KB, saying so.
- **Dependencies:** none new. HTTP and TLS come from the workspace's `reqwest` 0.12 with rustls; randomness from `ring`; hashing from `sha2`.
- **Tests:** a stand-in local server script (`tests/stdio.rs`: the environment allow-list, tools with their hints, a call, reconnect after a restart, removal, a command that does not start). A fake remote server and sign-in server on loopback (`tests/http.rs`: a pasted token, the session id, the whole sign-in with registration and PKCE checked, a stray return ignored, a refresh, reconnect with a kept sign-in, a server with no registration). And the SDK's conformance checks.
