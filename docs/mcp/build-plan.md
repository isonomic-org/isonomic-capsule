# Plan: every catalogued connector as a working connection

Status: plan, 2026-12-05. Nothing here is built yet. The connectors and their facts are in [`catalog.md`](catalog.md), the row files and JSON it links: 112 rows, 95 buildable (`catalog.json`), 17 waiting on partnerships (`catalog-partners.json`).

## What the engine has today

`crates/connections` (see [its status](../status/connections.md)) already does most of the work for a connector:

- **Registry:** `connections.json` in the Capsule directory, written whole and renamed before any `connection` event (persist, then publish). Each record has an id, a name, the shell's catalogue `key` and a `Server` (`remote { url }` or `local { command, args }`).
- **Secrets:** the `Vault` (the login keychain under `com.isonomic.connections`), which holds a pasted token or a sign-in's `oauth::Grant`. Nothing secret goes in the file, a log or a `Debug` print.
- **Sign-in:** the authorization code flow with PKCE, discovery from protected-resource metadata, dynamic client registration each time, and a return to a loopback listener on a port the system picks. A refused token is refreshed once.
- **Transports:** streamable HTTP (`http.rs`: no redirects, 8 MB cap, session id kept; `add` takes `https://` only, or plain HTTP to loopback) and stdio children whose environment is cleared and given only `Options::child_env`, the allow-list the engine passes (`stdio.rs`). Both sit behind `rpc::Transport`, under one JSON-RPC `Session`.
- **Use:** `service::Service` gives chat sessions `connections`, `connection_read` and `connection_act`. A tool is read-only only when its server says so, and the harness holds every act for the person's approval. Results are cut to 16 KB.

So every `proxy` row with transport `http` whose auth is `dcr`, `key` or `none` can already be added by hand from its address. What is missing:

| Gap | Catalog rows it blocks | Batch |
| --- | --- | --- |
| The engine knows nothing about a key: no catalogue, no auth profile, no way to check a row's facts | all | F1 |
| No OAuth client registered ahead of time, no client id metadata document, no fixed redirect | `app`, `cimd`, `allowlist` | F2 |
| No older event-stream transport, no per-account addresses, no regional variants | `sse`, `tenant` | F3 |
| No server the engine runs itself over a vendor's API | `own` | F4 |

## The shared framework

### F1. The catalogue and its check

- **`connections::catalogue`**: entries compiled in from data files under `crates/connections/catalogue/`, one per batch, each under 20 KB (`include_str!`). An entry has:
  - the key, name and vendor;
  - the server: an address, an address template, or a built-in server's name;
  - the transport;
  - an auth profile: `Register`, `Registered(client)`, `MetadataDocument`, `Token { header, how_to_get }`, `Service` (through the Isonomic API service, F2) or `Open`;
  - the scopes to ask for.
- **Lookup on `connections.add`:** a known key whose server matches the entry (same origin and path, or a filled template) gets that entry's auth profile. Any other server is a plain custom connection, as today. This means a registered client id or a vendor-specific header is never sent to a host that is not the vendor's. The wire does not change: the shell already sends `key` and `server`.
- **Read-only stays the server's word.** An entry may mark a tool as acting even when its server says it only reads, but never the other way round.
- **`cargo xtask connectors-check`:** run by hand, never by `cargo test` or CI, since it uses the network. For each `proxy` entry it fetches the resource and authorization server metadata, and reports:
  - which of registration, a metadata document or neither the server takes;
  - the transport that answers;
  - the protocol revision.
  
  Its output goes in each batch's pull request. A row's `?`, `med` or `low` is settled there before its entry merges.
- **Tests (hermetic):** every data file parses; keys are unique; every address is `https://` and carries no credentials. Templates accept, for each part the person supplies, only what the part's pattern allows: one host label, or one path segment (see F3). Lookup is tested against fake servers on loopback: `Options` re-bases the entries to `127.0.0.1`, and the lookup must refuse to apply an entry to any other host.
- **The meaning of `key` grows.** The SDK's interface says the engine keeps `key` as given; it now also picks the auth profile for a matching server. The interface doc needs that sentence (see the requests at the end).
- **Wire, later (needs-master, SDK):** `connections.catalogue`, so the shell can list entries with what each asks of the person: a sign-in, a pasted token with where to get it, or an account name. Filed in `isonomic-sdk/docs/requests.md` through the orchestrator. Until then the window keeps its own list of keys.

### F2. Registered clients

- **Client ids** live in `oauth-clients.json` at the repo root, kept and reviewed like `sidecars.json`. Each has the vendor, client id, redirect style, scopes and the consent-screen notes. Client ids are public by design.
- **Client secrets** never go in git. Some vendors issue a secret to installed apps and say it is not confidential, as Google does for desktop clients. Those are compiled in at build time from `ISONOMIC_OAUTH_<CLIENT>_SECRET`, a CI secret, where `<CLIENT>` is the client's name in `oauth-clients.json` upper-cased (one Google client serves all ten Google entries, so one secret).
- **Vendors that need a truly confidential secret** at the token step (Slack, Box, HubSpot, Zoom) need a token exchange relay that Isonomic runs. It holds the secret, sees each code exchange and refresh, and keeps nothing. That is web work outside this repo; the request goes to the orchestrator. Until it exists those entries take a pasted token where the vendor offers one, and otherwise stay at `needs_sign_in`, saying in plain words why.
- **Vendors whose every call needs Isonomic's own secret** (Plaid's client secret, Instacart's business key) or a token Isonomic signs (Apple Music's developer token) need more than the relay: an API service Isonomic runs that holds the secret, or signs short-lived tokens. That too is web work outside this repo. Until it exists those connectors are not in the catalogue.
- **The device flow** (for GitHub, whose OAuth apps need a secret at the code exchange but not in the device flow, and whose server takes no registration): the engine shows the code, and the person enters it on the vendor's page. Only the client id is needed. The token it gets is the bearer for the vendor's server. The window must show that code, so the `sign_in` reply needs an optional `code` beside its `url`: an SDK change (needs-master), filed with the others. Until it lands, GitHub takes a pasted personal token.
- **Redirect styles:**
  - `loopback-any-port`: what the engine does now. Google desktop clients and Microsoft public clients take it.
  - `loopback-fixed`: a port from the engine's own config, never hardcoded (rule 4).
  - `https-relay`: an Isonomic page that hands the code to the loopback listener.
- **Client id metadata documents:** when the authorization server advertises `client_id_metadata_document_supported`, the client id is the address of a JSON document Isonomic hosts, and registration is not needed. This needs the protocol revision that added it. The engine asks for that revision and still accepts the older ones it does today.
- **A clock in `Options`.** Today `oauth.rs` reads the system time. F2 adds the engine's injected clock (`capsule_core::clock`) to `connections::Options`, so refresh and expiry run on a manual clock in tests (rule 1).
- **Tokens:** refresh shortly before `expires_at`, not only on a refusal. A rotated refresh token is written to the vault before the new access token is used.
- **Tests:** a fake authorization server for each redirect style; a registered client used only for its own host; no secret in any `Debug`, error or event; refresh on the manual clock.

### F3. Transports and addresses

- **The older event-stream transport** (`sse.rs`): a GET stream that names a POST endpoint, with the same caps and the same no-redirect rule. It is used only for entries marked `sse`. When a vendor moves to `/mcp`, the entry follows.
- **Regional addresses:** an entry may list several (for example an EU one), and the person picks one on add. Until F3 an entry carries only its main address (Intercom ships in C1 with its US address, and F3 adds the EU one).
- **Account addresses:** for a `tenant` entry the person gives their account or workspace. The shell fills the template and the engine checks the result against it, so the wire does not change. Each part is typed in the entry: a host label (Snowflake's account) or a path segment (its database, schema and server name), checked against that part's pattern. Where a part could be a whole host name, the entry has a variant per fixed suffix (Databricks: `cloud.databricks.com`, `azuredatabricks.net`, `gcp.databricks.com`), so the person never gives a free host name. Snowflake's entry takes organisation-account names (one label); older locators with a region (`xy12345.us-east-2.aws`) get one variant per region suffix if they are needed.
- **Tests:** a fake event-stream server (endpoint event, a message, a dropped stream, an oversized answer); templates refusing `/`, `@`, `..` and ports.

### F4. Built-in servers

- **`Server::Builtin { connector }`** in the record. Its transport runs in process, as an `rpc::Transport` with no child and no socket, so the `Session`, approvals, caps and events are unchanged.
- **A new crate, `crates/connectors`:** one module folder per vendor family, every file under 20 KB. Each connector gives its tools with honest `readOnlyHint`s and their calls.
- **Shared parts:** a REST client with the same caps and redirect rule as `http.rs`; pagination; backoff on rate limits on the clock F2 adds to `Options`; errors in plain words. Credentials come from the same vault and `Bearer`, and come back through the same refresh.
- **Protocols other than HTTP** (iCloud mail and calendar): mail over TLS and the calendar protocol, spoken directly (rule 5). A new dependency is checked against the licence allow-list first.
- **Wire (needs-master, SDK):** a `builtin` server kind. `wire.rs` maps every engine `Server` to the SDK's, so F4 cannot merge until the SDK has the kind and `SDK_REF` moves to it. Older clients already decode an unknown kind as `Unrecognized`. Filed with the F1 request.
- **Tests:** fake vendor APIs on loopback for every tool, with each API's base address overridable through `Options`, and recorded answer shapes for each vendor.

## Batches, in priority order

Each batch is one branch and one pull request. Each connector batch adds catalogue entries with hermetic tests and pastes its `connectors-check` output. It also asks the orchestrator for one live sign-in on the Mac, given as a single command.

| # | Batch | Needs | Connectors | Size |
| --- | --- | --- | --- | --- |
| 1 | **F1** catalogue, lookup, `connectors-check` | - | - | M |
| 2 | **C1** work and docs, open registration | F1 | Notion, Linear, Jira and Confluence, Canva, Intercom, Airtable, GitLab, monday.com, Todoist, Miro, Attio (11) | S |
| 3 | **F2** registered clients, metadata documents, refresh ahead | F1 | - | L |
| 4 | **C4** Google Workspace | F2, Google registration | Gmail, Calendar, Drive, Docs, Sheets, Slides, Contacts, Tasks, Chat, BigQuery (10) | M |
| 5 | **C2** developer and data, open registration | F1 | Sentry, Stripe, Cloudflare, Netlify, Supabase, Neon, Prisma, Hugging Face, Context7, Exa, Jam, Webflow, Wix (13) | S |
| 6 | **F4** built-in servers and the connectors crate | F1, F2, the SDK's `builtin` kind | - | L |
| 7 | **C7** Microsoft mail and calendar | F4, Microsoft registration | Microsoft 365 (the first directory's; mail and calendar here, files and Teams with C8), Outlook Email, Outlook Calendar (3) | L |
| 8 | **C8** Microsoft files, chat and notes | C7 | OneDrive, SharePoint, Teams, OneNote (4) | L |
| 9 | **C5** registered-app servers | F2, registrations, the relay for four, the SDK's device-flow `code` for GitHub | GitHub, Slack, HubSpot, Box, Dropbox, Asana, ClickUp, Zoom (8) | M |
| 10 | **F3** event-stream transport, account and regional addresses | F1 | - | M |
| 11 | **C3** analytics, meetings, money and the rest | F1, F3 for three | Amplitude, PostHog, Mixpanel, Granola, Fireflies, Fathom, Otter, Gamma, PayPal, Square, Ramp, Calendly, Zapier, Datadog, PagerDuty, Cloudinary, Egnyte, Stack Overflow (18) | M |
| 12 | **C6** account-addressed servers | F2, F3 | Salesforce, Snowflake, Databricks (3) | M |
| 13 | **C9** built-ins over pasted keys or open APIs | F4; the API service for Instacart | iCloud Mail, iCloud Calendar, Trello, PubMed, Tripadvisor, Instacart, Apollo.io (7) | L |
| 14 | **C10** built-ins over registered apps | F4, registrations, the API service for Plaid and Apple Music | Spotify, Docusign, Plaid, Apple Music (4) | M |
| 15 | **C11** allow-listed servers | F4; admission | Figma, Vercel (2): built-in over the vendor API with the person's token first, the vendor's server once Isonomic is admitted | M |
| 16 | **C12** entitled finance and science data | F1, F3; addresses confirmed | Morningstar, S&P Global, FactSet, PitchBook, Daloopa, LSEG, Moody's, Benchling, BioRender, 10x Genomics, Synapse, Scholar Gateway (12) | S |
| - | **X** partnerships | agreements | Booking.com, Expedia, Zillow, Uber, DoorDash, OpenTable, TheFork, Target, AllTrails, Peloton, Coursera, Khan Academy, Adobe, Lovable, Replit, Base44, ZoomInfo (17): nothing to build until a vendor opens a route; each then joins the batch its auth fits | - |

Sizes: S is entries and tests only, M adds one framework piece or many vendors, L is new code per connector. GitHub is a proxy like the other vendors with an official remote server (C5): a pasted personal token works from F1's `Token` profile, and the sign-in uses the registered OAuth app's device flow. Open question for the owner: that server's host name names another AI system, which CLAUDE.md rule 7 keeps unnamed even in connector data, so the row's address stays out (`vendor-hosted`) until the owner allows that one address in `crates/connections/catalogue/` or names another way to supply it. C5 cannot ship the GitHub entry before then. C4 comes before C2 because the Google servers are the most used and are the first that need a registered app. C3 is late because most of its rows still have to be confirmed, and it waits for F3 for its three event-stream servers. A batch whose `connectors-check` shows a row's auth differs from the catalog moves that row to the batch its real auth fits, and corrects its row in the catalog markdown and JSON.

## Registrations the owner must create

All are under Isonomic's accounts. A paid step, or a secret to give the CI, goes to the owner through the orchestrator.

| For | What to create | Batch | Notes |
| --- | --- | --- | --- |
| Google | One Cloud project; consent screen (external, production); a desktop OAuth client marked for agent use. Turn on the Gmail, Calendar, Drive, Docs, Sheets, Slides, People, Tasks, Chat and BigQuery APIs and each one's tool server API. | C4 | Mail and Drive read scopes are restricted: app verification and a yearly security assessment (paid) before most people can sign in. Up to 100 test users until then. |
| Microsoft | A multi-tenant Entra app registration as a public client. Its redirect is `http://127.0.0.1/callback`, the engine's loopback return, added through the app manifest (Entra matches any port on a loopback address). Delegated Graph permissions for mail, mail send, calendars, files, sites, chat, channel messages and notes. | C7, C8 | Publisher verification needs a partner network id. Some tenants need their admin's consent for channel messages. |
| Slack | A distributable Slack app with the user scopes for search, history and posting; marketplace listing, since the vendor's server takes only listed or internal apps. | C5 | Confidential secret: needs the relay. |
| GitHub | An OAuth app under the organisation, with the device flow turned on. | C5 | Device flow: no secret needed, once the SDK carries the code. A pasted personal token works meanwhile. |
| HubSpot | A developer account and a tool server auth app. | C5 | Confidential secret: relay. |
| Box | A developer app with user OAuth. | C5 | Confidential secret: relay. Each enterprise's admin may have to enable it. |
| Dropbox | A scoped app with PKCE, and a request to join the vendor server's client list. | C5 | |
| Asana | A developer app. | C5 | |
| ClickUp | Nothing if the metadata document works (see Isonomic web); otherwise a ClickUp app. | C5 | |
| Zoom | A general app on its marketplace. | C5 | Marketplace review. Confidential secret: relay. |
| Salesforce | An external client app, packaged for other orgs. | C6 | |
| Spotify | A developer app, then a request for extended quota. | C10 | Development mode allows 25 users. |
| Docusign | An integration key, then the go-live review. | C10 | |
| Plaid | A developer account, then production access. | C10 | Production review; billing per connected account (paid). Every call needs Isonomic's secret: the API service. |
| Apple | Membership of the developer program, and a MusicKit key. | C10 | Paid yearly. The developer token is signed with Isonomic's key: the API service. |
| Instacart | A developer platform key. | C9 | Business key: through the API service, never compiled in. |
| Figma | An application to the vendor server's client catalogue; meanwhile a REST OAuth app. | C11 | Public OAuth apps need the vendor's review. |
| Vercel | A request to be an approved client. | C11 | The person's token works meanwhile. |
| Isonomic web | Three things, from the web side and not this repo: a client id metadata document at a stable `https://` address on Isonomic's domain; the token exchange relay (also the `https-relay` redirect); and the API service for Plaid, Instacart and Apple Music. | F2, C5, C9, C10 | Asked through the orchestrator. |
| Partners | Partner or affiliate applications to the 17 vendors in batch X. | X | Business agreements, not engineering. |

## Requests to other repositories

Filed through the orchestrator; nothing here edits them:

- **isonomic-sdk (needs-master):** `connections.catalogue`, the `builtin` server kind, and an optional device-flow `code` in the `sign_in` reply. Also a line in `docs/interfaces/connections.md`: the engine picks a known key's auth profile when the server matches its entry.
- **The desktop window:** the add flow for each auth profile: the sign-in, a pasted token with where to get it, the account name for `tenant` entries and the region choice. Also logos for the new keys.
