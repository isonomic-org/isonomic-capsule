<!-- Copyright 2026 Anud Inc. -->
<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# The connector catalogue

The engine knows some tool servers by a short key, such as `notion` or `linear`. What it knows about each is an entry in its catalogue (`connections::catalogue`), compiled in from the data files under `crates/connections/catalogue/`. Each file holds one group of connectors and stays under 20 KB.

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

Whatever the profile, the scopes a sign-in asks for are the entry's `scopes`, else its registered client's, else the ones the server lists.

## The built-in entries

Each file under `crates/connections/catalogue/` and what is in it.

### Work and docs (`work-and-docs.json`)

| Key | Name | Vendor | Address | Transport | Auth |
| --- | --- | --- | --- | --- | --- |
| `notion` | Notion | Notion | `https://mcp.notion.com/mcp` | `http` | `register` |
| `linear` | Linear | Linear | `https://mcp.linear.app/mcp` | `http` | `register` |
| `atlassian` | Jira and Confluence | Atlassian | `https://mcp.atlassian.com/v2/mcp` | `http` | `register` |
| `canva` | Canva | Canva | `https://mcp.canva.com/mcp` | `http` | `register` |
| `intercom` | Intercom | Intercom | US `https://mcp.intercom.com/mcp`, EU `https://mcp.eu.intercom.com/mcp` | `http` | `register` |
| `airtable` | Airtable | Airtable | `https://mcp.airtable.com/mcp` | `http` | `register` |
| `gitlab` | GitLab | GitLab | `https://gitlab.com/api/v4/mcp` | `http` | `register` |
| `todoist` | Todoist | Doist | `https://ai.todoist.net/mcp` | `http` | `register` |
| `miro` | Miro | Miro | `https://mcp.miro.com/` | `http` | `register` |
| `attio` | Attio | Attio | `https://mcp.attio.com/mcp` | `http` | `register` |
| `dropbox` | Dropbox | Dropbox | `https://mcp.dropbox.com/mcp` | `http` | `register` |

### Developer and data (`developer-and-data.json`)

| Key | Name | Vendor | Address | Transport | Auth |
| --- | --- | --- | --- | --- | --- |
| `monday` | monday.com | monday.com | `https://mcp.monday.com/mcp` | `http` | `register` |
| `sentry` | Sentry | Sentry | `https://mcp.sentry.dev/mcp` | `http` | `register` |
| `stripe` | Stripe | Stripe | `https://mcp.stripe.com` | `http` | `register` |
| `cloudflare` | Cloudflare | Cloudflare | `https://bindings.mcp.cloudflare.com/mcp` | `http` | `register` |
| `netlify` | Netlify | Netlify | `https://netlify-mcp.netlify.app/mcp` | `http` | `register` |
| `supabase` | Supabase | Supabase | `https://mcp.supabase.com/mcp` | `http` | `register` |
| `neon` | Neon | Neon | `https://mcp.neon.tech/mcp` | `http` | `register` |
| `prisma` | Prisma Postgres | Prisma | `https://mcp.prisma.io/mcp` | `http` | `register` |
| `huggingface` | Hugging Face | Hugging Face | `https://huggingface.co/mcp` | `http` | `register` |
| `context7` | Context7 | Upstash | `https://mcp.context7.com/mcp` | `http` | `register` |
| `exa` | Exa | Exa | `https://mcp.exa.ai/mcp` | `http` | `register` |
| `jam` | Jam | Jam | `https://mcp.jam.dev/mcp` | `http` | `register` |
| `webflow` | Webflow | Webflow | `https://mcp.webflow.com/mcp` | `http` | `register` |
| `wix` | Wix | Wix | `https://mcp.wix.com/mcp` | `http` | `register` |
| `github` | GitHub | GitHub | `https://api.githubcopilot.com/mcp/` | `http` | `token` in `authorization` |
| `vercel` | Vercel | Vercel | `https://mcp.vercel.com` | `http` | `register` |

### Analytics, meetings and money (`analytics-meetings-and-money.json`)

Analytics, monitoring, scheduling, payments and spend, automation, media and files.

| Key | Name | Vendor | Address | Transport | Auth |
| --- | --- | --- | --- | --- | --- |
| `amplitude` | Amplitude | Amplitude | US `https://mcp.amplitude.com/mcp`, EU `https://mcp.eu.amplitude.com/mcp` | `http` | `register` |
| `posthog` | PostHog | PostHog | US `https://mcp.posthog.com/mcp`, EU `https://mcp-eu.posthog.com/mcp` | `http` | `register` |
| `mixpanel` | Mixpanel | Mixpanel | US `https://mcp.mixpanel.com/mcp`, EU `https://mcp-eu.mixpanel.com/mcp`, India `https://mcp-in.mixpanel.com/mcp` | `http` | `register` |
| `datadog` | Datadog | Datadog | US1 `https://mcp.datadoghq.com/api/unstable/mcp-server/mcp`, US3 `https://mcp.us3.datadoghq.com/api/unstable/mcp-server/mcp`, US5 `https://mcp.us5.datadoghq.com/api/unstable/mcp-server/mcp`, EU `https://mcp.datadoghq.eu/api/unstable/mcp-server/mcp`, AP1 `https://mcp.ap1.datadoghq.com/api/unstable/mcp-server/mcp`, AP2 `https://mcp.ap2.datadoghq.com/api/unstable/mcp-server/mcp` | `http` | `register` |
| `calendly` | Calendly | Calendly | `https://mcp.calendly.com` | `http` | `register` |
| `paypal` | PayPal | PayPal | `https://mcp.paypal.com/mcp` | `http` | `register` |
| `square` | Square | Block | `https://mcp.squareup.com/mcp` | `http` | `register` |
| `ramp` | Ramp | Ramp | `https://ramp-mcp-remote.ramp.com/mcp` | `http` | `register` |
| `zapier` | Zapier | Zapier | `https://mcp.zapier.com/api/mcp/mcp` | `http` | `register` |
| `cloudinary` | Cloudinary | Cloudinary | `https://asset-management.mcp.cloudinary.com/mcp` | `http` | `register` |
| `egnyte` | Egnyte | Egnyte | `https://mcp-server.egnyte.com/mcp` | `http` | `register` |

### Finance and science (`finance-and-science.json`)

Market and company data, scholarly literature and life-science datasets. What each returns depends on the person's own subscription.

| Key | Name | Vendor | Address | Transport | Auth |
| --- | --- | --- | --- | --- | --- |
| `morningstar` | Morningstar | Morningstar | `https://mcp.morningstar.com/mcp` | `http` | `register` |
| `factset` | FactSet | FactSet | `https://mcp.factset.com/mcp` | `http` | `register` |
| `pitchbook` | PitchBook | PitchBook | `https://mcp.pitchbook.com/mcp` | `http` | `register` |
| `daloopa` | Daloopa | Daloopa | `https://mcp.daloopa.com/server/mcp` | `http` | `register` |
| `spglobal` | S&P Global | S&P Global | `https://kfinance.kensho.com/integrations/mcp` | `http` | `register` |
| `synapse` | Synapse | Sage Bionetworks | `https://mcp.synapse.org/mcp` | `http` | `register` |
| `scholar-gateway` | Scholar Gateway | Wiley | `https://connector.scholargateway.ai/mcp` | `http` | `register` |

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

`Catalogue::listing()` (and `Connections::catalogue()`) lists every entry in order, each `Available` or `ComingSoon { reason }`. An entry is coming soon when its sign-in cannot be done by this copy of the engine: its registered client takes a `confidential` secret, an `installed-app` secret the build was made without, or the `https-relay` redirect. The reason is in the words the sign-in is refused with. The window is meant to render its list from this, keeping only the logos; the wire call that carries it is not in the SDK yet.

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

`cargo xtask connectors-check` asks each entry's server, over the network, what it takes: it sends `initialize` without a token and reads the protected-resource and sign-in server metadata. For each entry it prints the transport that answered, the protocol revision (when the server answers without a sign-in), and whether its sign-in server takes registrations, a client id metadata document, both or neither. A `register` entry whose server takes no registrations is flagged and the command fails. It uses the network, so it is run by hand and never by `cargo test` or CI.

## Tests

Hermetic, with no network: every data file under `crates/connections/catalogue/` is compiled in and parses, keys are unique, and every address is `https://` without credentials; regional addresses are each the entry's (`catalogue::tests`); templates take good parts and refuse `/`, `@`, `..`, escapes, ports, empty parts and free hosts, and are checked whole (`template::tests`); the client file parses and its checks hold (`clients::tests`). `tests/sse.rs` runs the event-stream transport against a fake event-stream server: the endpoint event, answers and a ping on the stream, a dropped stream, an answer past the cap, an endpoint on another origin refused, a refused token, and plain HTTP for a connection that is not to an `sse` entry. Lookup runs against fake servers on loopback (`tests/catalogue.rs`): `Catalogue::rebased` moves the entries (each regional address too; a template stays, its hosts being the person's), and their registered clients' issuers, to `http://127.0.0.1:<port>`, and an entry is applied there and refused for any other host. `tests/registered.rs` signs in with a registered client at any port and at a fixed one, with a metadata document and without, uses a registered client only at its own host and sign-in server, refuses the clients that cannot be used, and finds no secret in any `Debug` print, error or event. `tests/refresh.rs` runs a sign-in on a manual clock: a refresh shortly before the end, a rotated refresh token kept before its access token is sent, a refreshed grant that cannot be kept left unused, a failing refresh ahead not tried before every request, and connection ids read on the clock. `tests/registered.rs` also signs in on a handed listener and refuses a sign-in server whose description names another issuer.
