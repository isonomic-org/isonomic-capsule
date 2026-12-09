<!-- Copyright 2026 Anud Inc. -->
<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# The connector catalogue

The engine knows some tool servers by a short key, such as `notion` or `linear`. What it knows about each is an entry in its catalogue (`connections::catalogue`), compiled in from the data files under `crates/connections/catalogue/`. Each file holds one group of connectors and stays under 20 KB.

## An entry

| Field | What it says |
| --- | --- |
| `key` | The connector's key: lower-case letters, digits and dashes, unique across every file. |
| `name`, `vendor` | What the person sees, and who runs the server. |
| `server` | `{"url": "https://..."}`: the server's one address. `{"template": "https://{account}.example.com/mcp"}` declares an address with parts the person fills in; templates are checked but not yet matched, so a connection to such a server is a custom one for now. |
| `transport` | `http`: each message a POST, answered with JSON or an event stream. |
| `auth` | How a connection to it is signed in to (below). |
| `scopes` | The scopes a sign-in asks for. Left out: the ones the server lists. |
| `acts` | Tools taken to act (and so to need the person's approval) even when the server says they only read. |

Every address is `https://`, with a host and no user name, password, query or fragment.

### Auth profiles

- `{"kind": "register"}`: a sign-in in the person's browser. The engine registers itself with the server's sign-in server each time and holds no client id made ahead of time.
- `{"kind": "token", "header": "...", "how_to_get": "..."}`: the person pastes a token, sent in `header` (as `Bearer <token>` when that is `authorization`, as given otherwise). A browser sign-in is refused with the `how_to_get` words.
- `{"kind": "open"}`: nothing to sign in to; a browser sign-in is refused.

## Lookup

When a connection is added (`connections.add`, with a `key` and a `server`), and whenever it reconnects, the engine looks its key up. The entry applies only when the connection's server is a remote one at the entry's address: the same scheme, host, port and path (a trailing `/` aside), with nothing added. Anything else, a known key at another host, port or path included, is a plain custom connection: signed in to by registration with the server's own scopes, a pasted token sent as a bearer, and each tool's read-only mark as its server gives it. An entry's auth details are never sent to a host that is not the entry's own. The wire is unchanged: the shell already sends `key` and `server`.

A tool is read-only only when its server says so. An entry can mark a tool as acting when its server says it only reads; it can never mark a tool as only reading.

## Checking entries against their servers

`cargo xtask connectors-check` asks each entry's server, over the network, what it takes: it sends `initialize` without a token and reads the protected-resource and sign-in server metadata. For each entry it prints the transport that answered, the protocol revision (when the server answers without a sign-in), and whether its sign-in server takes registrations, a client id metadata document, both or neither. A `register` entry whose server takes no registrations is flagged and the command fails. It uses the network, so it is run by hand and never by `cargo test` or CI.

## Tests

Hermetic, with no network: every data file parses, keys are unique, and every address is `https://` without credentials (`catalogue::tests`). Lookup runs against fake servers on loopback (`tests/catalogue.rs`): `Catalogue::rebased` moves the entries to `http://127.0.0.1:<port>`, and an entry is applied there and refused for any other host.
