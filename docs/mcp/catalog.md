# Tool server catalog

The connectors the two big assistant directories offer, checked on 2026-12-05, and how each becomes a connection in the engine. The same rows, machine-readable, are in [`catalog.json`](catalog.json) (`columns` names each field of a row). The build order is in [`build-plan.md`](build-plan.md).

## Columns

- **Key**: the catalogue key the shell sends with `connections.add` and the engine's catalogue entry is found by.
- **On**: which directory lists it. `a` is the first assistant's connector directory, `b` the second's app and connector directory, `ab` both, `-` neither (a sibling of a listed one, built with it).
- **Server**: the vendor's own remote tool server. Every address is `https://` (left off in this table only). `{name}` marks a part the person gives (their account or workspace). `host-only`: the listed one runs only inside that directory's own product; `none`: there is no remote server; `unverified`: announced, address not yet seen on a vendor page; `vendor-hosted`: exists, address kept out of these files because it carries another product's name.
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

## Connectors

| Key | Name | Vendor | Category | On | Server | Tr. | Auth | Reg. | Key tools | Build | Batch | Conf. |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| notion | Notion | Notion | docs | ab | `mcp.notion.com/mcp` | http | dcr | n | search; fetch; create pages; update page; query database | proxy | C1 | high |
| linear | Linear | Linear | issues | ab | `mcp.linear.app/mcp` | http | dcr | n | list issues; create issue; update issue; comment | proxy | C1 | high |
| atlassian | Jira and Confluence | Atlassian | issues, wiki | ab | `mcp.atlassian.com/v2/mcp` | http | dcr | n | search; get issue; create issue; get page | proxy | C1 | high |
| canva | Canva | Canva | design | ab | `mcp.canva.com/mcp` | http | dcr | n | search designs; generate design; export design | proxy | C1 | med |
| intercom | Intercom | Intercom | support | ab | `mcp.intercom.com/mcp` | http | dcr | n | search; fetch; search conversations; get contact | proxy | C1 | high |
| airtable | Airtable | Airtable | database | ab | `mcp.airtable.com/mcp` | http | dcr | n | list bases; list records; create record; schema | proxy | C1 | high |
| gitlab | GitLab | GitLab | code | b | `gitlab.com/api/v4/mcp` | http | dcr | n | get issue; merge requests; search; pipelines | proxy | C1 | high |
| monday | monday.com | monday.com | projects | ab | `mcp.monday.com/mcp` | http | dcr? | n | board items; create item; update columns | proxy | C1 | med |
| todoist | Todoist | Doist | tasks | a | `ai.todoist.net/mcp` | http | dcr | n | find tasks; add tasks; complete tasks | proxy | C1 | med |
| miro | Miro | Miro | whiteboard | a | `mcp.miro.com/` | http | dcr | n | read board; create diagram | proxy | C1 | med |
| attio | Attio | Attio | CRM | a | `mcp.attio.com/mcp` | http | dcr | n | search records; create note | proxy | C1 | med |
| sentry | Sentry | Sentry | monitoring | a | `mcp.sentry.dev/mcp` | http | dcr | n | search issues; issue details; find projects | proxy | C2 | med |
| stripe | Stripe | Stripe | payments | ab | `mcp.stripe.com` | http | dcr+key | n | search; read; write; search docs | proxy | C2 | high |
| cloudflare | Cloudflare | Cloudflare | infrastructure | a | `bindings.mcp.cloudflare.com/mcp` | http | dcr | n | workers; KV, R2, D1; logs (observability and docs servers too) | proxy | C2 | med |
| netlify | Netlify | Netlify | infrastructure | a | `netlify-mcp.netlify.app/mcp` | http | dcr | n | deploy site; environment variables | proxy | C2 | med |
| supabase | Supabase | Supabase | database | a | `mcp.supabase.com/mcp` | http | dcr+key | n | list projects; execute SQL; apply migration; logs | proxy | C2 | med |
| neon | Neon | Neon | database | a | `mcp.neon.tech/mcp` | http | dcr+key | n | run SQL; create branch; list projects | proxy | C2 | med |
| prisma | Prisma Postgres | Prisma | database | a | `mcp.prisma.io/mcp` | http | dcr | n | create database; run query | proxy | C2 | med |
| huggingface | Hugging Face | Hugging Face | models, data | a | `huggingface.co/mcp` | http | none+key | n | model search; dataset search; paper search | proxy | C2 | med |
| context7 | Context7 | Upstash | developer docs | a | `mcp.context7.com/mcp` | http | none+key | n | resolve library; query docs | proxy | C2 | high |
| exa | Exa | Exa | web search | a | `mcp.exa.ai/mcp` | http | none+key | n | web search; crawl | proxy | C2 | med |
| jam | Jam | Jam | bug reports | a | `mcp.jam.dev/mcp` | http | oauth? | n | get jam; console logs | proxy | C2 | med |
| webflow | Webflow | Webflow | websites | a | `mcp.webflow.com/mcp` | http | dcr | n | list sites; CMS items; publish | proxy | C2 | med |
| wix | Wix | Wix | websites | a | `mcp.wix.com/mcp` | http | dcr | n | site actions; docs search | proxy | C2 | med |
| amplitude | Amplitude | Amplitude | analytics | a | `mcp.amplitude.com/mcp` | http | oauth? | n | query data; taxonomy; context | proxy | C3 | high |
| posthog | PostHog | PostHog | analytics | a | `mcp.posthog.com/mcp` | http | oauth?+key | n | insights; feature flags; errors; experiments | proxy | C3 | high |
| mixpanel | Mixpanel | Mixpanel | analytics | a | `mcp.mixpanel.com/mcp` | http | oauth? | n | run query; list events | proxy | C3 | low |
| granola | Granola | Granola | meeting notes | ab | `mcp.granola.ai/mcp` | http | dcr | n | list meetings; get notes; query | proxy | C3 | med |
| fireflies | Fireflies | Fireflies.ai | meeting notes | a | `api.fireflies.ai/mcp` | http | oauth?+key | n | search transcripts; get transcript | proxy | C3 | med |
| fathom | Fathom | Fathom | meeting notes | ab | `api.fathom.ai/mcp` | http | oauth?+key | n | list meetings; transcripts | proxy | C3 | low |
| otter | Otter | Otter.ai | meeting notes | a | `mcp.otter.ai/mcp` | http | oauth? | n | search meetings; transcripts | proxy | C3 | low |
| gamma | Gamma | Gamma | presentations | a | `mcp.gamma.app/mcp` | http | oauth? | n | generate presentation | proxy | C3 | med |
| paypal | PayPal | PayPal | payments | a | `mcp.paypal.com/mcp` | http | oauth? | n | create invoice; list transactions; create order | proxy | C3 | med |
| square | Square | Block | payments | a | `mcp.squareup.com/sse` | sse | dcr | n | API request; service info | proxy | C3 | med |
| ramp | Ramp | Ramp | spend | a | `ramp-mcp-remote.ramp.com/mcp` | http | oauth? | n | transactions; reimbursements | proxy | C3 | med |
| calendly | Calendly | Calendly | scheduling | a | `mcp.calendly.com` | http | oauth? | n | list events; availability; scheduling links | proxy | C3 | med |
| zapier | Zapier | Zapier | automation | a | `mcp.zapier.com/api/mcp/mcp` | http | oauth?+key | n | the person's configured actions | proxy | C3 | med |
| datadog | Datadog | Datadog | monitoring | a | `mcp.datadoghq.com/api/unstable/mcp-server/mcp` | http | oauth? | n | search logs; metrics; monitors | proxy | C3 | low |
| pagerduty | PagerDuty | PagerDuty | on-call | a | `mcp.pagerduty.com/mcp` | http | key | n | list incidents; who is on call | proxy | C3 | low |
| cloudinary | Cloudinary | Cloudinary | media | a | `asset-management.mcp.cloudinary.com/sse` | sse | oauth? | n | upload; search assets; transform | proxy | C3 | med |
| egnyte | Egnyte | Egnyte | files | a | `mcp-server.egnyte.com/sse` | sse | oauth? | n | search; fetch | proxy | C3 | low |
| stackoverflow | Stack Overflow | Stack Overflow | developer Q&A | a | `mcp.stackoverflow.com` | http | oauth? | n | search; get answers | proxy | C3 | low |
| gmail | Gmail | Google | email | ab | `gmailmcp.googleapis.com/mcp/v1` | http | app | y | search threads; get thread; create draft; send; label | proxy | C4 | high |
| gcalendar | Google Calendar | Google | calendar | ab | `calendarmcp.googleapis.com/mcp/v1` | http | app | y | list events; create, update event; free/busy | proxy | C4 | high |
| gdrive | Google Drive | Google | files | ab | `drivemcp.googleapis.com/mcp/v1` | http | app | y | search; read; create file | proxy | C4 | high |
| gdocs | Google Docs | Google | documents | ab | `docsmcp.googleapis.com/mcp/v1` | http | app | y | read document; edit document | proxy | C4 | high |
| gsheets | Google Sheets | Google | spreadsheets | ab | `sheetsmcp.googleapis.com/mcp/v1` | http | app | y | read range; update cells | proxy | C4 | high |
| gslides | Google Slides | Google | presentations | ab | `slidesmcp.googleapis.com/mcp/v1` | http | app | y | read deck; create slides | proxy | C4 | high |
| gcontacts | Google Contacts | Google | contacts | b | `people.googleapis.com/mcp/v1` | http | app | y | search contacts; get person | proxy | C4 | high |
| gtasks | Google Tasks | Google | tasks | - | `tasksmcp.googleapis.com/mcp/v1` | http | app | y | list tasks; add task; complete task | proxy | C4 | med |
| gchat | Google Chat | Google | chat | - | `chatmcp.googleapis.com/mcp/v1` | http | app | y | list spaces; read messages; send | proxy | C4 | med |
| bigquery | BigQuery | Google | data warehouse | a | `bigquery.googleapis.com/mcp` | http | app | y | execute SQL; list datasets; get table | proxy | C4 | med |
| slack | Slack | Slack | chat | ab | `mcp.slack.com/mcp` | http | app | y | search messages; read channel; send message; canvases | proxy | C5 | high |
| github | GitHub | GitHub | code | ab | vendor-hosted (see its server docs) | - | app+key | y | issues; pull requests; repositories; actions | own | C10 | high |
| hubspot | HubSpot | HubSpot | CRM | ab | `mcp.hubspot.com` | http | app | y | search CRM objects; manage objects; user details | proxy | C5 | high |
| box | Box | Box | files | ab | `mcp.box.com` | http | app | y | search; read file; ask about files; list folder | proxy | C5 | high |
| dropbox | Dropbox | Dropbox | files | ab | `mcp.dropbox.com/mcp` | http | app | y | search; file content; list folder; shared link | proxy | C5 | high |
| asana | Asana | Asana | projects | ab | `mcp.asana.com/v2/mcp` | http | app | y | search tasks; create, update task; project status | proxy | C5 | high |
| clickup | ClickUp | ClickUp | projects | ab | `mcp.clickup.com/mcp` | http | cimd | y | search; tasks; docs; time tracking | proxy | C5 | high |
| zoom | Zoom | Zoom | meetings | a | `mcp.zoom.us/mcp/zoom/streamable` | http | app? | y | meetings; recordings; summaries | proxy | C5 | low |
| salesforce | Salesforce | Salesforce | CRM | a | `api.salesforce.com/platform/mcp/v1/platform/headless-360` | http | app | y | query records; update records | proxy | C6 | high |
| snowflake | Snowflake | Snowflake | data warehouse | a | `{account}.snowflakecomputing.com/api/v2/databases/{db}/schemas/{schema}/mcp-servers/{name}` | http | tenant+key | n | analyst; search; SQL | proxy | C6 | med |
| databricks | Databricks | Databricks | data platform | a | `{workspace}.cloud.databricks.com/api/2.0/mcp/sql` | http | tenant | n | Genie; SQL; vector search; functions | proxy | C6 | high |
| m365 | Microsoft 365 | Microsoft | email, files, chat | a | host-only | - | app | y | mail; calendar; file search; Teams (the C7 and C8 servers together) | own | C7 | high |
| outlook-mail | Outlook Email | Microsoft | email | b | none | - | app | y | search mail; read; draft; send | own | C7 | med |
| outlook-calendar | Outlook Calendar | Microsoft | calendar | b | none | - | app | y | list, create events; availability | own | C7 | med |
| onedrive | OneDrive | Microsoft | files | b | none | - | app | y | search; fetch file | own | C8 | med |
| sharepoint | SharePoint | Microsoft | files | b | none | - | app | y | search sites; fetch document | own | C8 | med |
| teams | Microsoft Teams | Microsoft | chat | b | none | - | app | y | search messages; read channel or chat | own | C8 | med |
| onenote | OneNote | Microsoft | notes | b | none | - | app | y | search notebooks; read page | own | C8 | med |
| icloud-mail | iCloud Mail | Apple | email | b | none | - | key | n | search; read mail (mail protocol, app password) | own | C9 | med |
| icloud-calendar | iCloud Calendar | Apple | calendar | b | none | - | key | n | list events; create event (calendar protocol, app password) | own | C9 | med |
| trello | Trello | Atlassian | projects | b | none | - | key | n | boards; cards; create card | own | C9 | low |
| pubmed | PubMed | NCBI | life sciences | a | host-only | - | none+key | n | search articles; abstract; full text | own | C9 | med |
| tripadvisor | Tripadvisor | Tripadvisor | travel | b | none | - | key | n | location search; reviews; photos | own | C9 | med |
| instacart | Instacart | Instacart | groceries | b | none | - | service | y | recipe to shopping list; product links | own | C9 | med |
| apollo | Apollo.io | Apollo | sales data | b | none | - | key | n | people search; company search; enrich | own | C9 | low |
| spotify | Spotify | Spotify | music | b | none | - | app | y | search; create playlist; recommendations | own | C10 | med |
| docusign | Docusign | Docusign | e-signature | a | none | - | app | y | envelopes; send; status | own | C10 | low |
| plaid | Plaid | Plaid | personal finance | a | host-only | - | service | y | accounts; transactions; balances | own | C10 | low |
| apple-music | Apple Music | Apple | music | b | none | - | service | y | search; create playlist | own | C10 | med |
| figma | Figma | Figma | design | ab | `mcp.figma.com/mcp` | http | allowlist | y | design context; screenshot; variables; diagrams | own+proxy | C11 | high |
| vercel | Vercel | Vercel | infrastructure | ab | `mcp.vercel.com` | http | allowlist | y | projects; deployments; logs; docs | own+proxy | C11 | med |
| morningstar | Morningstar | Morningstar | finance data | a | `mcp.morningstar.com/mcp` | http | oauth? | n | fundamentals; ratings; research | proxy | C12 | med |
| spglobal | S&P Global | S&P Global | finance data | a | unverified | http | oauth? | n | fundamentals; filings; estimates | proxy | C12 | low |
| factset | FactSet | FactSet | finance data | a | unverified | http | oauth? | n | fundamentals; estimates; prices | proxy | C12 | low |
| pitchbook | PitchBook | PitchBook | finance data | a | unverified | http | oauth? | n | companies; deals; investors | proxy | C12 | low |
| daloopa | Daloopa | Daloopa | finance data | a | unverified | http | oauth? | n | financial models; KPIs | proxy | C12 | low |
| lseg | LSEG | LSEG | finance data | a | unverified | http | oauth? | n | prices; news; reference data | proxy | C12 | low |
| moodys | Moody's | Moody's | finance data | a | unverified | http | oauth? | n | ratings; research | proxy | C12 | low |
| benchling | Benchling | Benchling | life sciences | a | tenant, unverified | http | tenant | n | registry query; notebook entries | proxy | C12 | low |
| biorender | BioRender | BioRender | life sciences | a | unverified | http | oauth? | n | figure and icon search | proxy | C12 | low |
| tenx | 10x Genomics | 10x Genomics | life sciences | a | unverified | http | oauth? | n | single-cell analysis | proxy | C12 | low |
| synapse | Synapse | Sage Bionetworks | life sciences | a | unverified | http | oauth? | n | dataset search | proxy | C12 | low |
| scholar-gateway | Scholar Gateway | Wiley | literature | a | unverified | http | oauth? | n | literature search | proxy | C12 | low |
| booking | Booking.com | Booking.com | travel | b | host-only | - | partner | y | search stays; prices; deep links | partner | X | high |
| expedia | Expedia | Expedia Group | travel | b | host-only | - | partner | y | search hotels, flights | partner | X | high |
| zillow | Zillow | Zillow | real estate | b | host-only | - | partner | y | search homes; map; details | partner | X | high |
| uber | Uber | Uber | rides, food | b | host-only | - | partner | y | ride estimate, request; food order | partner | X | med |
| doordash | DoorDash | DoorDash | food delivery | b | host-only | - | partner | y | restaurant, grocery search; cart | partner | X | med |
| opentable | OpenTable | OpenTable | dining | b | host-only | - | partner | y | availability; book | partner | X | med |
| thefork | TheFork | Tripadvisor | dining | b | host-only | - | partner | y | search; book | partner | X | low |
| target | Target | Target | retail | b | host-only | - | partner | y | product search; cart | partner | X | med |
| alltrails | AllTrails | AllTrails | outdoors | b | host-only | - | partner | y | trail search; maps | partner | X | med |
| peloton | Peloton | Peloton | fitness | b | host-only | - | partner | y | class picks; plans | partner | X | med |
| coursera | Coursera | Coursera | education | b | host-only | - | partner | y | search courses; previews | partner | X | high |
| khan | Khan Academy | Khan Academy | education | b | host-only | - | partner | y | lessons; practice | partner | X | low |
| adobe | Adobe Photoshop, Express, Acrobat | Adobe | creative, documents | b | host-only | - | partner | y | edit image; make design; edit PDF | partner | X | med |
| lovable | Lovable | Lovable | app builder | b | host-only | - | partner | y | build app; iterate | partner | X | low |
| replit | Replit | Replit | app builder | b | host-only | - | partner | y | create app from a prompt | partner | X | low |
| base44 | Base44 | Wix | app builder | b | host-only | - | partner | y | build app | partner | X | low |
| zoominfo | ZoomInfo | ZoomInfo | sales data | b | host-only | - | partner | y | company, contact lookup | partner | X | low |

## Notes

- **Older addresses are retiring.** Asana's first server closed on 2026-05-11, Notion's event-stream address closes on 2027-02-23, and Atlassian's v1 address moves to v2 on 2027-03-01. The catalogue keeps only the streamable HTTP address wherever one exists.
- **Regional servers:** Intercom and Amplitude have an EU address (`mcp.eu.intercom.com/mcp`, `mcp.eu.amplitude.com/mcp`). Each entry starts with the main one, and F3 adds the EU one.
- **Google Workspace** servers are generally available. Each needs one Google Cloud project with the product's API and its tool server API turned on, a consent screen, and an OAuth client marked for agent use. None takes dynamic registration.
- **Microsoft** has no public remote server. Our built-in servers (C7, C8) cover what both directories list, over its public API with one registered app.
- **Batch X apps** run only inside the second directory's product, with no public API for a person's own account.
- **Popularity** is not published by either directory. Rows follow the order of the directories' own announcements and help pages.
