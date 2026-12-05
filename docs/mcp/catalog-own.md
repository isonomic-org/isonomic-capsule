# Tool server catalog: built-in servers

Rows whose build is `own` or `own+proxy`: batches C7 to C11. The engine runs its own server over the vendor's public API. The columns are explained in [`catalog.md`](catalog.md); the same rows, machine-readable, are in [`catalog.json`](catalog.json).

| Key | Name | Vendor | Category | On | Server | Tr. | Auth | Reg. | Key tools | Build | Batch | Conf. |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| github | GitHub | GitHub | code | ab | vendor-hosted | - | app+key | y | issues; pull requests; repositories; actions | own | C10 | high |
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
