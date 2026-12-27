<!-- Copyright 2026 Anud Inc. -->
<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Connector facts and makers

What a person reads about a connector before connecting it lives beside the catalogue ([catalogue.md](catalogue.md)): one file per catalogue key under `crates/connections/facts/`, named `<key>.json`, and the makers they name in `crates/connections/makers.json`. Both are compiled in (`connections::facts`); the build script picks up every facts file, so a new one needs no other change. **Only an entry with facts is listed** (`Catalogue::listing`, and so `connections.catalogue`): the window never shows a connector it cannot describe. An entry without facts is kept, and a connection to it works as before.

## A facts file

| Field | | What it says |
| --- | --- | --- |
| `version` | R | `1` |
| `key` | R | The catalogue entry it describes; the file is `<key>.json` |
| `maker` | R | An `id` in the makers file |
| `kind` | R | `official` (the product's own company), `community` or `reference` (the protocol project's examples) |
| `category` | R | One of 15 groups: Developer tools, Data and databases, Search and web, Productivity, Design, Communication, Knowledge and research, Cloud and infrastructure, Files and documents, Money and payments, On this computer, Sales and marketing, Automation, Media, Web3 |
| `about` | R | One line, at most 80 characters |
| `description` | R | Two or three plain sentences, with any catch (admin approval, a paid plan) |
| `reads`, `changes` | O | Short phrases. `changes` is what will ask for the person's approval |
| `sign_in_note` | O | A sentence on signing in. How the person signs in is never a fact: `connections.catalogue` gives it from the entry's own `auth` (`browser`, `browser-registered-app`, `token` or `none`), so the card cannot promise one the engine does not do. A note that speaks of another way is left out |
| `plan_needed` | O | `free`, or the plan in words |
| `links` | O | `website`, `docs`, `source`, `licence`, `privacy`: `https://` pages, one button each |
| `licence` | O | The server code's SPDX id, or `hosted, closed` |
| `status` | O | `generally available`, `beta`, `preview` or `archived` |
| `product_logo` | O | `{permission, terms?}` when the product has its own mark apart from its maker's (Gmail, Jira) |

A field that could not be confirmed is left out, never guessed. A field given is never blank.

## The makers file

Each maker: `id`, `name`, `parent?` (another maker's `id`: Slack's is Salesforce), `links.website?`, and `logo {permission, terms?}`. `permission` is `granted`, `open_terms`, `not_asked` or `refused`; `terms` is the maker's page for its marks. The window keeps the logo images itself, keyed by maker id (or by connector key for a product's own mark), and shows one only for `granted` or `open_terms`. Every maker here is `granted`: Isonomic has the makers' permission to show their logos.

`makers.get` answers an id from this file and from the model catalogue's makers (which `models.maker` answers): held by both, this file's record leads and the model catalogue's fills in its parent, logo and any link type it lacks.

## Built in

88 connectors have facts, from 71 makers: the remote servers of the connector research (its records carry what is here and also the sources read, which stay with the research). Each fact passed the research's own check before it was copied. Outlook, Teams, OneDrive and SharePoint (Work IQ) are `app_needed`: Microsoft's sign-in takes only apps registered ahead of time. Left out for now: the servers that run on the person's computer (they need the engine's local install path), the custom server, the four whose address is the person's own (Databricks, Elastic, Snowflake, n8n: a template cannot be listed yet, and `Catalogue::with_facts` refuses facts for one), and two whose key goes in the address (Bright Data, Browserbase).

## Tests

`facts::tests`: the built-in facts parse, each is for a catalogue entry and names a maker; every listed entry has facts and an entry without is not listed; the thirteen addresses match the makers' documents and are coming soon until checked; Jira, Confluence, Bitbucket and Loom sit at the Atlassian server; a malformed file (an unknown field or word, an unknown maker, a blank fact, an `http://` link, a long line, a file named for another key) and a maker with an unknown parent are refused. `tests/wire_catalogue.rs`: `connections.catalogue` lists each entry with facts and its maker, and `makers.get` answers each maker named, every one's logo shown. `broker` `conn::calls::tests`: a maker is the connectors', filled in from the models'.
