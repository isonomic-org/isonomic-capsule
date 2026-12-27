<!-- Copyright 2026 Anud Inc. -->
<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# The connector catalogue

The engine knows some tool servers by a short key, such as `notion` or `linear`. What it knows about each is an entry in its catalogue (`connections::catalogue`), compiled in from the data files under `crates/connections/catalogue/`. Each file holds one group of connectors and stays under 20 KB. The build script compiles in every `.json` file in that folder, so a new file needs no other change. A file may give an `order` (a number): those files are listed first, by it, and the rest after them by name. The four curated files give 1 to 4. A file may also say `"checked": false`: its servers have not been through `cargo xtask connectors-check` yet, so each of its entries is listed as coming soon and a sign-in is refused, in the words "<name> is not checked with its server yet, so this version of Isonomic does not offer it." Once the check passes for the file, the line is removed.

## An entry

| Field | What it says |
| --- | --- |
| `key` | The connector's key: lower-case letters, digits and dashes, unique across every file. |
| `name`, `vendor` | What the person sees, and who runs the server. |
| `server` | Where the server is: one address, one per region, or a template the person fills in (below). |
| `transport` | `http`: each message a POST, answered with JSON or an event stream. `sse`: the older event-stream transport (below). |
| `auth` | How a connection to it is signed in to (below). |
| `scopes` | The scopes a sign-in asks for. Left out: the ones the server lists. |
| `acts` | Tools taken to act (and so to need the person's approval) even when the server says they only read. |

Every address is `https://`, with a host and no user name, password, query or fragment.

### Addresses

- `{"url": "https://..."}`: one address for everyone.
- `{"regions": [{"name": "US", "url": "https://..."}, {"name": "EU", "url": "https://..."}]}`: one address per region, two or more, each name and address listed once. The person picks one when adding the connection; any of them is the entry's.
- `{"template": {"variants": [...], "parts": [...]}}`: an address with parts the person fills in, such as their account or workspace. The shell fills the template and sends the address as it does any other, so the wire is unchanged; the engine checks the address against the template.

A template's `variants` are addresses with each part written once as `{name}`. Each part in `parts` has a `name` (lower-case letters and `_`), a `kind` and a `pattern`:

- `host_label`: one whole label of the host, from `a-z`, `0-9` and `-`, at most 63, not starting or ending with `-`.
- `path_segment`: one whole segment of the path, from letters, digits, `-`, `.`, `_` and `~`, at most 255, never containing `..`.
- `pattern` is `[class]{min,max}`: the characters the part may have (single ones and ranges such as `a-z`, within its kind's) and how many, at least one.

So a filled part never holds `/`, `@`, `%`, `:` or `..`, and is never empty: an address with another path, credentials, an escape or a port is not the entry's. A host always ends in a fixed suffix of at least two labels that no part touches; where a service has several suffixes, the template lists one variant per suffix, each with the same parts, so the person never gives a free host name. For example:

```json
{"template": {
  "variants": ["https://{workspace}.notebooks.example/api/mcp",
               "https://{workspace}.notebooks-eu.example/api/mcp"],
  "parts": [{"name": "workspace", "kind": "host_label", "pattern": "[a-z0-9-]{1,63}"}]
}}
```

### Transports

- `http`: each message a POST to the server's address, answered with JSON or an event stream; the session id and the agreed protocol revision go on every later request.
- `sse`: the older event-stream transport. The engine opens a GET stream at the server's address; its first `endpoint` event names where to POST each message, and every answer comes back as a `message` event on the stream, matched to its request by id. The endpoint must be on the stream's own origin (scheme, host and port) and carry no credentials; one anywhere else is refused before anything is sent to it. As for `http`, no redirect is followed, an answer past 8 MB is refused, the token goes on the stream and on every POST, and a refused one is refreshed once or asks for a sign-in. A stream that ends or breaks off fails every request still waiting, and every later one, until the connection is opened again. Only an entry marked `sse` uses it: a custom connection to the same address speaks `http`.

### Auth profiles

- `{"kind": "register"}`: a sign-in in the person's browser. The engine registers itself with the server's sign-in server each time.
- `{"kind": "registered", "client": "..."}`: a sign-in in the person's browser as an app registered ahead of time with the vendor, named by `client` in `oauth-clients.json` (below). No registration is made. The client is used only at the entry's own address (lookup, below) and only with the sign-in server it is registered with: if the server's metadata names another one, the sign-in is refused before the browser is sent anywhere.
- `{"kind": "metadata_document", "url": "https://..."}`: a sign-in in the person's browser whose client id is `url`, the address of a client id metadata document, when the sign-in server says it takes those (`client_id_metadata_document_supported`). No registration is made. When the sign-in server does not say so, the engine registers itself as for `register`.
- `{"kind": "token", "header": "...", "how_to_get": "..."}`: the person pastes a token, sent in `header` (as `Bearer <token>` when that is `authorization`, as given otherwise). A browser sign-in is refused with the `how_to_get` words.
- `{"kind": "open"}`: nothing to sign in to; a browser sign-in is refused.
- `{"kind": "app_needed", "register_at": "https://..."}`: a browser sign-in that needs an app registered ahead of time with the vendor, and none is registered yet. `register_at` is the vendor's page for registering one (`https://`, no credentials, query or fragment). The entry is listed as coming soon and a sign-in is refused, in the same words: "<name> needs an app registered with <vendor> first, and this version of Isonomic does not have one yet." Once the app is registered and its client added to `oauth-clients.json`, the entry becomes `registered`.

Whatever the profile, the scopes a sign-in asks for are the entry's `scopes`, else its registered client's, else the ones the server lists.

## The built-in entries

1061 entries in 31 files. Each file is the list for its group; open it for the keys, names, vendors and addresses.

| File | Entries | `register` | `open` | `app_needed` | `token` |
| --- | --- | --- | --- | --- | --- |
| `analytics-meetings-and-money.json` | 7 | 7 | 0 | 0 | 0 |
| `communication.json` | 24 | 21 | 2 | 1 | 0 |
| `creative.json` | 14 | 12 | 1 | 1 | 0 |
| `data-1.json` | 60 | 53 | 5 | 2 | 0 |
| `data-2.json` | 55 | 53 | 1 | 1 | 0 |
| `developer-and-data.json` | 14 | 13 | 0 | 0 | 1 |
| `developer-tools-1.json` | 60 | 46 | 10 | 3 | 1 |
| `developer-tools-2.json` | 20 | 19 | 1 | 0 | 0 |
| `education.json` | 14 | 13 | 1 | 0 | 0 |
| `finance-and-science.json` | 7 | 7 | 0 | 0 | 0 |
| `financial-services-1.json` | 63 | 57 | 5 | 1 | 0 |
| `financial-services-2.json` | 62 | 54 | 5 | 3 | 0 |
| `financial-services-3.json` | 37 | 35 | 2 | 0 | 0 |
| `from-maker-docs.json` | 32 | 16 | 1 | 10 | 5 |
| `health-and-life-sciences.json` | 40 | 34 | 6 | 0 | 0 |
| `legal.json` | 35 | 34 | 1 | 0 | 0 |
| `media-entertainment.json` | 11 | 10 | 1 | 0 | 0 |
| `nonprofit.json` | 9 | 5 | 4 | 0 | 0 |
| `other.json` | 13 | 10 | 3 | 0 | 0 |
| `productivity-1.json` | 67 | 48 | 15 | 4 | 0 |
| `productivity-2.json` | 65 | 56 | 9 | 0 | 0 |
| `productivity-3.json` | 58 | 56 | 2 | 0 | 0 |
| `productivity-4.json` | 49 | 45 | 4 | 0 | 0 |
| `productivity-5.json` | 49 | 46 | 3 | 0 | 0 |
| `productivity-6.json` | 49 | 48 | 1 | 0 | 0 |
| `productivity-7.json` | 11 | 9 | 1 | 1 | 0 |
| `sales-and-marketing-1.json` | 59 | 57 | 0 | 2 | 0 |
| `sales-and-marketing-2.json` | 22 | 22 | 0 | 0 | 0 |
| `shopping.json` | 28 | 20 | 8 | 0 | 0 |
| `travel.json` | 16 | 6 | 10 | 0 | 0 |
| `work-and-docs.json` | 11 | 11 | 0 | 0 | 0 |

The groups named by subject (`communication.json`, `data-1.json` and the like) hold the remote servers of the public connector directories that the engine did not know yet, grouped by the directory's category and split where a file would pass 18 KB. They were added from the directory's own records: its address (or one per region), its transport, and whether it needs a sign-in. A server that needs none is `open`. One whose vendor only lets apps registered ahead of time sign in (Google's servers, Slack, Figma, Asana, Box, Microsoft and the ones whose directory record asks for a client of one's own) is `app_needed`, so it is listed as coming soon. Every other one is `register`. Unlike the first four files, these addresses have not been through `cargo xtask connectors-check` yet: it needs the network, which the build machine did not have. So each of these files says `"checked": false`, and every entry in them is listed as coming soon until the check has run and the line is removed. The check fails on any entry its server does not answer as the entry says (below).

`from-maker-docs.json` (`"checked": false` too) holds the servers whose address the makers' own documents give differently from before (Cloudflare, Netlify, Datadog, Zapier, PayPal, Ramp, moved out of the curated files until the check runs) and the popular servers neither the directories nor the curated files had (AWS Knowledge, Microsoft's Work IQ for Outlook, Teams, OneDrive and SharePoint, Google Docs and Sheets, HubSpot, Salesforce, Perplexity and others). So are Jira, Confluence, Bitbucket and Loom: entries of their own at the Atlassian server, each card for one product, though a connection to any of them reaches every Atlassian tool the person's sign-in allows.

Not added from the directories: servers that run on the person's computer as desktop extensions, servers whose address is the person's own (a template not written yet), addresses that carry a query, and servers whose address or name is tied to one assistant product.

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
- `loopback-fixed`: the engine's page on `127.0.0.1` at the port in the engine's configuration (`ISONOMIC_SIGN_IN_PORT`, 1 to 65535), or on a listener handed to the engine already bound (`Options::sign_in_listener`), used by one sign-in at a time. No port is written in code or data. Without either, the sign-in is refused, saying a fixed port is needed and none is set.
- `https-relay`: an `https://` page that hands the code on to the engine's page. It can be declared, but a sign-in with it is refused for now in plain words.

Secrets:

- `none`: a public client.
- `installed-app`: the vendor issues a secret to installed apps and does not treat it as confidential. It is compiled in when the engine is built, from `ISONOMIC_OAUTH_<CLIENT>_SECRET` (the client's name upper-cased, dashes as underscores), and sent at the token step. A build without it refuses the sign-in, saying it was built without the app secret the sign-in needs. Tests and CI builds have none unless one is set.
- `confidential`: the secret must stay confidential, so the engine cannot use the client yet. A sign-in is refused, saying this version cannot do it and suggesting a pasted token where the service offers one.

A client secret never reaches a log, an error, an event or a `Debug` print.

## Available or coming soon

`Catalogue::listing()` (and `Connections::catalogue()`) lists every entry that has facts ([facts.md](facts.md)) in order, each `Available` or `ComingSoon { reason }`. An entry is coming soon when its sign-in cannot be done by this copy of the engine: its file is not checked yet, it is `app_needed`, or its registered client takes a `confidential` secret, an `installed-app` secret the build was made without, or the `https-relay` redirect. The reason is in the words the sign-in is refused with. Adding a coming-soon entry (`connections.add` with its key at one of its addresses) is refused in the same words; the same key at any other address is a custom connection, as before. An entry without facts is kept, so a connection to it works as before, but it is not listed. The window reads the list with `connections.catalogue`, keeping only the logos.

## Tokens

A sign-in's tokens are kept in the vault. The time a token ends is read on the engine's clock (`connections::Options::clock`, a manual one in tests). An access token is refreshed a minute before it ends, before the request that would send it, and again if the server refuses it. A refresh ahead that fails is tried again only after 15 seconds on the clock; until then, requests go with the current token and the server decides. A refreshed grant, a refresh token the server rotated included, is written to the vault before the new access token is sent; if it cannot be written, the new token is not used.

## Sign-in servers

A sign-in server's description (its authorization server metadata) is used only when the `issuer` it names is the address it was looked up for, a trailing `/` aside. One that names another server, or none, is refused before anything is registered or the browser is sent anywhere.

## Protocol revisions

The engine asks for protocol revision 2025-11-25, the one that added client id metadata documents, and still accepts an older revision a server answers with, sending that one on every later request.

## Lookup

When a connection is added (`connections.add`, with a `key` and a `server`), and whenever it reconnects, the engine looks its key up. The entry applies only when the connection's server is a remote one at one of the entry's addresses: the same scheme, host, port and path (a trailing `/` aside), with nothing added, for a single or regional address; a variant of the template with every part filled as its kind and pattern allow, for a template. Anything else, a known key at another host, port or path included, is a plain custom connection: signed in to by registration with the server's own scopes, a pasted token sent as a bearer, and each tool's read-only mark as its server gives it. An entry's auth details are never sent to a host that is not the entry's own. The wire is unchanged: the shell already sends `key` and `server`.

A tool is read-only only when its server says so. An entry can mark a tool as acting when its server says it only reads; it can never mark a tool as only reading.

## Checking entries against their servers

`cargo xtask connectors-check` asks each entry's server, over the network, what it takes: it sends `initialize` without a token and reads the protected-resource and sign-in server metadata. For each entry it prints the transport that answered, the protocol revision (when the server answers without a sign-in), and whether its sign-in server takes registrations, a client id metadata document, both or neither. An entry is flagged, and the command fails, when its server could not be reached or answered with something else, when the transport that answered is not the entry's (an `sse` entry is asked with a GET for its event stream), when an `open` entry's server asks for a sign-in, when a `register` entry's sign-in server takes no registrations, and when an `app_needed` entry's server gives no sign-in metadata or does take registrations (it needs no app). It uses the network, so it is run by hand and never by `cargo test` or CI.

## Tests

Hermetic, with no network: every data file under `crates/connections/catalogue/` is compiled in and parses (an `app_needed` entry gives an `https://` page and is refused a sign-in, in the words it is listed with), keys are unique, and every address is `https://` without credentials; regional addresses are each the entry's (`catalogue::tests`); templates take good parts and refuse `/`, `@`, `..`, escapes, ports, empty parts and free hosts, and are checked whole (`template::tests`); the client file parses and its checks hold (`clients::tests`). `tests/sse.rs` runs the event-stream transport against a fake event-stream server: the endpoint event, answers and a ping on the stream, a dropped stream, an answer past the cap, an endpoint on another origin refused, a refused token, and plain HTTP for a connection that is not to an `sse` entry. Lookup runs against fake servers on loopback (`tests/catalogue.rs`): `Catalogue::rebased` moves the entries (each regional address too; a template stays, its hosts being the person's), and their registered clients' issuers, to `http://127.0.0.1:<port>`, and an entry is applied there and refused for any other host. `tests/registered.rs` signs in with a registered client at any port and at a fixed one, with a metadata document and without, uses a registered client only at its own host and sign-in server, refuses the clients that cannot be used, and finds no secret in any `Debug` print, error or event. `tests/refresh.rs` runs a sign-in on a manual clock: a refresh shortly before the end, a rotated refresh token kept before its access token is sent, a refreshed grant that cannot be kept left unused, a failing refresh ahead not tried before every request, and connection ids read on the clock. `tests/registered.rs` also signs in on a handed listener and refuses a sign-in server whose description names another issuer.
