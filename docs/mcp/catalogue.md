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

- `{"kind": "register"}`: a sign-in in the person's browser. The engine registers itself with the server's sign-in server each time.
- `{"kind": "registered", "client": "..."}`: a sign-in in the person's browser as an app registered ahead of time with the vendor, named by `client` in `oauth-clients.json` (below). No registration is made. The client is used only at the entry's own address (lookup, below) and only with the sign-in server it is registered with: if the server's metadata names another one, the sign-in is refused before the browser is sent anywhere.
- `{"kind": "metadata_document", "url": "https://..."}`: a sign-in in the person's browser whose client id is `url`, the address of a client id metadata document, when the sign-in server says it takes those (`client_id_metadata_document_supported`). No registration is made. When the sign-in server does not say so, the engine registers itself as for `register`.
- `{"kind": "token", "header": "...", "how_to_get": "..."}`: the person pastes a token, sent in `header` (as `Bearer <token>` when that is `authorization`, as given otherwise). A browser sign-in is refused with the `how_to_get` words.
- `{"kind": "open"}`: nothing to sign in to; a browser sign-in is refused.

Whatever the profile, the scopes a sign-in asks for are the entry's `scopes`, else its registered client's, else the ones the server lists.

## Registered clients

`oauth-clients.json` at the root of the repository lists the apps registered ahead of time with a vendor's sign-in server. It is compiled in and checked like a catalogue file, and it may be empty. Client ids are public; no client secret is ever in it.

| Field | What it says |
| --- | --- |
| `name` | The client's name, lower-case letters, digits and dashes; entries name it in `registered`. |
| `vendor` | Who the app is registered with. |
| `client_id` | The public client id. |
| `issuer` | The sign-in server the app is registered with (`https://`, no credentials, query or fragment). A sign-in with the client goes to this server only. |
| `redirect` | How the browser comes back (below). |
| `secret` | `none` (the default), `installed-app` or `confidential` (below). |
| `scopes` | The scopes to ask for when the entry names none. |
| `notes` | What the vendor's consent screen shows for the app. |

Redirect styles:

- `loopback-any-port`: the engine's page on `127.0.0.1` at a port the system picks, as for every other sign-in.
- `loopback-fixed`: the engine's page on `127.0.0.1` at the port in the engine's configuration (`ISONOMIC_SIGN_IN_PORT`, 1 to 65535). No port is written in code or data. Without one, the sign-in is refused, saying a fixed port is needed and none is set.
- `https-relay`: an `https://` page that hands the code on to the engine's page. It can be declared, but a sign-in with it is refused for now in plain words.

Secrets:

- `none`: a public client.
- `installed-app`: the vendor issues a secret to installed apps and does not treat it as confidential. It is compiled in when the engine is built, from `ISONOMIC_OAUTH_<CLIENT>_SECRET` (the client's name upper-cased, dashes as underscores), and sent at the token step. A build without it refuses the sign-in, saying it was built without the app secret the sign-in needs. Tests and CI builds have none unless one is set.
- `confidential`: the secret must stay confidential, so the engine cannot use the client yet. A sign-in is refused, saying this version cannot do it and suggesting a pasted token where the service offers one.

A client secret never reaches a log, an error, an event or a `Debug` print.

## Tokens

A sign-in's tokens are kept in the vault. The time a token ends is read on the engine's clock (`connections::Options::clock`, a manual one in tests). An access token is refreshed a minute before it ends, before the request that would send it, and again if the server refuses it. A refreshed grant, a refresh token the server rotated included, is written to the vault before the new access token is sent; if it cannot be written, the new token is not used.

## Protocol revisions

The engine asks for protocol revision 2025-11-25, the one that added client id metadata documents, and still accepts an older revision a server answers with, sending that one on every later request.

## Lookup

When a connection is added (`connections.add`, with a `key` and a `server`), and whenever it reconnects, the engine looks its key up. The entry applies only when the connection's server is a remote one at the entry's address: the same scheme, host, port and path (a trailing `/` aside), with nothing added. Anything else, a known key at another host, port or path included, is a plain custom connection: signed in to by registration with the server's own scopes, a pasted token sent as a bearer, and each tool's read-only mark as its server gives it. An entry's auth details are never sent to a host that is not the entry's own. The wire is unchanged: the shell already sends `key` and `server`.

A tool is read-only only when its server says so. An entry can mark a tool as acting when its server says it only reads; it can never mark a tool as only reading.

## Checking entries against their servers

`cargo xtask connectors-check` asks each entry's server, over the network, what it takes: it sends `initialize` without a token and reads the protected-resource and sign-in server metadata. For each entry it prints the transport that answered, the protocol revision (when the server answers without a sign-in), and whether its sign-in server takes registrations, a client id metadata document, both or neither. A `register` entry whose server takes no registrations is flagged and the command fails. It uses the network, so it is run by hand and never by `cargo test` or CI.

## Tests

Hermetic, with no network: every data file parses, keys are unique, and every address is `https://` without credentials (`catalogue::tests`); the client file parses and its checks hold (`clients::tests`). Lookup runs against fake servers on loopback (`tests/catalogue.rs`): `Catalogue::rebased` moves the entries, and their registered clients' issuers, to `http://127.0.0.1:<port>`, and an entry is applied there and refused for any other host. `tests/registered.rs` signs in with a registered client at any port and at a fixed one, with a metadata document and without, uses a registered client only at its own host and sign-in server, refuses the clients that cannot be used, and finds no secret in any `Debug` print, error or event. `tests/refresh.rs` runs a sign-in on a manual clock: a refresh shortly before the end, a rotated refresh token kept before its access token is sent, and a refreshed grant that cannot be kept left unused.
