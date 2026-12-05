# Tool server catalog: vendor servers

Rows whose build is `proxy`: batches C1 to C6 and C12. The engine connects to the vendor's own server. One row, `github`, has no address in these files yet (see `vendor-hosted` in the legend). The columns are explained in [`catalog.md`](catalog.md); the same rows, machine-readable, are in [`catalog.json`](catalog.json).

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
| github | GitHub | GitHub | code | ab | vendor-hosted | http | app+key | y | issues; pull requests; repositories; actions | proxy | C5 | high |
| slack | Slack | Slack | chat | ab | `mcp.slack.com/mcp` | http | app | y | search messages; read channel; send message; canvases | proxy | C5 | high |
| hubspot | HubSpot | HubSpot | CRM | ab | `mcp.hubspot.com` | http | app | y | search CRM objects; manage objects; user details | proxy | C5 | high |
| box | Box | Box | files | ab | `mcp.box.com` | http | app | y | search; read file; ask about files; list folder | proxy | C5 | high |
| dropbox | Dropbox | Dropbox | files | ab | `mcp.dropbox.com/mcp` | http | app | y | search; file content; list folder; shared link | proxy | C5 | high |
| asana | Asana | Asana | projects | ab | `mcp.asana.com/v2/mcp` | http | app | y | search tasks; create, update task; project status | proxy | C5 | high |
| clickup | ClickUp | ClickUp | projects | ab | `mcp.clickup.com/mcp` | http | cimd | y | search; tasks; docs; time tracking | proxy | C5 | high |
| zoom | Zoom | Zoom | meetings | a | `mcp.zoom.us/mcp/zoom/streamable` | http | app? | y | meetings; recordings; summaries | proxy | C5 | low |
| salesforce | Salesforce | Salesforce | CRM | a | `api.salesforce.com/platform/mcp/v1/platform/headless-360` | http | app | y | query records; update records | proxy | C6 | high |
| snowflake | Snowflake | Snowflake | data warehouse | a | `{account}.snowflakecomputing.com/api/v2/databases/{db}/schemas/{schema}/mcp-servers/{name}` | http | tenant+key | n | analyst; search; SQL | proxy | C6 | med |
| databricks | Databricks | Databricks | data platform | a | `{workspace}.cloud.databricks.com/api/2.0/mcp/sql` | http | tenant | n | Genie; SQL; vector search; functions | proxy | C6 | high |
| morningstar | Morningstar | Morningstar | finance data | a | `mcp.morningstar.com/mcp` | http | oauth? | n | fundamentals; ratings; research | proxy | C12 | med |
| spglobal | S&P Global | S&P Global | finance data | a | unverified | http | oauth? | n | fundamentals; filings; estimates | proxy | C12 | low |
| factset | FactSet | FactSet | finance data | a | unverified | http | oauth? | n | fundamentals; estimates; prices | proxy | C12 | low |
| pitchbook | PitchBook | PitchBook | finance data | a | unverified | http | oauth? | n | companies; deals; investors | proxy | C12 | low |
| daloopa | Daloopa | Daloopa | finance data | a | unverified | http | oauth? | n | financial models; KPIs | proxy | C12 | low |
| lseg | LSEG | LSEG | finance data | a | unverified | http | oauth? | n | prices; news; reference data | proxy | C12 | low |
| moodys | Moody's | Moody's | finance data | a | unverified | http | oauth? | n | ratings; research | proxy | C12 | low |
| benchling | Benchling | Benchling | life sciences | a | unverified | http | tenant | n | registry query; notebook entries | proxy | C12 | low |
| biorender | BioRender | BioRender | life sciences | a | unverified | http | oauth? | n | figure and icon search | proxy | C12 | low |
| tenx | 10x Genomics | 10x Genomics | life sciences | a | unverified | http | oauth? | n | single-cell analysis | proxy | C12 | low |
| synapse | Synapse | Sage Bionetworks | life sciences | a | unverified | http | oauth? | n | dataset search | proxy | C12 | low |
| scholar-gateway | Scholar Gateway | Wiley | literature | a | unverified | http | oauth? | n | literature search | proxy | C12 | low |
