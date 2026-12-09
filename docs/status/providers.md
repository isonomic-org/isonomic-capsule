# Remote model providers: status

Newest first. The providers a person connects with their own key (`gateway::providers`, `gateway::remote`), and sessions on their models. Moved here from `docs/status.md` and from [Gateway](gateway.md).

## 2026-12-09 · Providers' keys by handle; a test of a provider; refusals that name the field

- **The providers file keeps a handle, never the key** (`gateway::provider_keys`): each record has `secret`, the handle `provider:<id>`, which is the name the key has always been kept under in the vault, so a key kept before is found unchanged. A record from before handles gets its id's. The key is read by the handle for every request: a chat, a listing, a test. A record whose handle is not its own id's is left out at start, so an edited file cannot point a provider at another secret.
- **Removing a provider deletes its key.** When the vault refuses the delete, the handle is kept as orphaned in `providers.json` (`orphaned`) and deleted again before the next add, removal or test, and at engine start; an orphaned handle of any other shape is dropped, never deleted. While a handle is orphaned its id is not given to a new provider (it gets `<id>-2`), so the retry never deletes a new key. Before, a refused delete was only logged and the key stayed.
- **A test of a provider** (`Providers::test(id)`): lists its models with the key its handle names, read then, and shows the outcome as the provider's `state`, `error` and model count; `provider_not_found` for an unknown id. The models are saved when listed. Engine start lists every provider this way (`refresh`). There is no wire call for it yet (asked of the SDK, its issue 159).
- **A refused change names the field and the rule only,** never what was typed: `name must not be empty` (`bad_request`), `format must be chat or messages`, `url must start with https://, or http:// for this computer's own address, with no sign-in or query in it`, and `secret must not be empty` (`provider_refused`). Before, these were sentences of their own. The address rule and the id rule moved to `provider_rules.rs` unchanged.
- **Not done yet:** an encrypted key store on Linux (there the keys stay in memory and last one run), moving `token.key`, and renaming the key store's items (their names stay exactly as they are). There is no wire call to test or edit a provider yet.
- **Tests:** `gateway/tests/provider_keys.rs` (the file keeps the handle and not the key, a new key under the handle is the one the next chat sends; a test reads the key by its handle; removal deletes the key, a refused delete is orphaned, its id held back, and deleted after a restart once the vault lets it; refusals name the field and the rule and never the typed address or key; an edited file's handle to another secret, and an orphaned handle of another shape); unit tests in `provider_keys.rs` and `provider_rules.rs`.

## 2026-12-09 · One HTTP client per provider

- **Calls to a provider share its connections** (`Remote::client`, kept with each provider in `Providers`): the client made to check the key on connect is kept, and every chat and model listing after it goes through it, instead of a new client, connection and handshake per call.
- **Tests:** connecting a provider and listing its models twice more opens one connection to a provider that keeps connections open (`tests/provider_connection.rs`).

## 2026-12-09 · One switch for remote models; memory stays on this computer

- **One switch turns every remote model off** (`gateway::remote_switch`): `Gateway::set_remote_models(false)`, or `ISONOMIC_REMOTE_MODELS=off` at engine start (read once by the engine binary; `0`, `false`, `no` and any unknown value count as off too, unset or `on` is on). While it is off, `models.stream` on a provider's model is refused with `model_unavailable` and a plain reason, before anything is sent; remote models are left out of `models.list`; `models.info` and `sessions.create` on one are refused the same way. A session turn on a remote model fails with that reason. Local models are not touched.
- **Turning it off ends every remote reply still being written,** at once: each remote stream watches the switch, drops its request to the provider and ends with "Remote models were turned off, so this reply was stopped." A chat still being opened when it goes off is refused. Turned on again, remote models work as before. There is no wire call for the switch yet.
- **A request that carries the person's memories never goes to a remote provider.** The harness tags such a model request `contains_memory`; on a connected provider's model (or a name of that shape) the agents host's model client refuses it before anything is sent, and the turn fails with `memory.stays_local` and a reason a person can read (`agents::privacy`). The same request runs on a local model.
- **Tests:** `gateway/tests/remote_switch.rs` (off refuses a chat and the provider gets nothing, remote models leave the list, details and sessions are refused, on again works; off ends a reply part way on a provider that has gone quiet; a local model streams with the switch off); the variable's reading is a unit test in `remote_switch.rs`; `agents/tests/remote_memory.rs` (memory on a remote model is refused and the provider gets nothing, the same request without memory goes through; memory on a local model runs).

## 2026-12-07 · Gateway: what a misbehaving provider cannot do

- **A key quoted in the model list** is not saved in `providers.json` and not shown: a model whose id holds the key is left out, and the key is cut out of a name.
- **The quiet limit can be set** (`Providers::with_quiet`), so a test ends a quiet reply in a fraction of a second; the engine keeps its 120 seconds.
- **Tests,** against the scripted provider in `test-support` (`provider`), which can redirect, cut a reply, go quiet, and record every request:
  - `tests/providers_wire.rs`: a redirect (301, 302, 303, 307, 308) on the model list or on a chat is not followed and the second address gets no request; a reply cut before its finish reason ends in an error, in both formats, and one that gave its finish reason is whole without the closing frame; a provider quiet before or during a reply ends it with "took too long"; the key in the model list.
  - `tests/providers_proxy.rs`: with a proxy named in the environment, an `http` provider is called directly and the proxy gets nothing. Alone in its file, because the proxy is read from the environment once per process.
- **The agents host** checks a session's remote model against its app's manifest before every turn; see [Agents](agents.md) and `agents/tests/remote_model.rs`.

## 2026-12-06 · Remote model providers: on the SDK's merge commit, with main's storage layer

- **`SDK_REF` is cf626b7,** the commit that merged the SDK's provider calls. The wire is the same as at the pin before it (06f8b88); the SDK's client also gained a Windows transport, which the engine does not use. The harness stays at d9511fb, as that SDK pins it, and `UI_REF` at cf92803.
- **The whole conformance run passes,** the three `permissions.` checks and `models.provider_unknown` among them: the permissions calls below serve them.
- **Providers sit on the same storage and lifecycle as everything else.** The agents host's sessions use the registry's one store, and a local model's stream is refused while the engine stops, with providers connected or not.
- **Linked folders, kit switches and their grants are in the registry's store.** Their three tables (`id_folders`, `id_kit_switches`, `id_kit_grants`) are schema step 2 of `registry.db`, and the permissions service reads and writes them on the store's threads; it used to open a connection of its own. A Capsule that already has the tables is adopted as it is. See [Registry](engine-registry.md).
- **Checked:** `cargo fmt`, `cargo clippy` with warnings denied, and `cargo test --workspace` against the SDK at cf626b7: everything passes.

## 2026-11-29 · Remote model providers with the person's own key

- **Pins:** `SDK_REF` 06f8b88 (the head of the SDK's provider pull request at the time; now its merge commit, see the top entry), the harness at d9511fb, as that SDK pins it, `UI_REF` cf92803. `INFERENCE_REF` stays 6f71866.
- **`models.providers`, `provider_add` and `provider_remove`** (shell only): the person connects a remote model provider with their own key. The key is checked by listing the provider's models, kept in the computer's key store and nowhere else, and the models are listed as remote under `<provider id>/<model id>`. `models.stream` and agent sessions run on them for callers whose manifest allows remote models. See the entry below.
- **The harness move is compile-only.** The agents adapter passes no folder grants, no files kit and no skill store, and hands `remember` on `approvals.decide` to the host.
- **Hardening:** a plain `http` (loopback) provider is never called through a proxy; a provider that goes quiet for 120 seconds ends the reply; a chat reply that gave its finish reason is whole without the closing frame; records in `providers.json` are checked against the address rule at start and left out if they fail; an app without remote models is answered `unknown_model` for a remote id; `local:` never names a remote model. A second provider under one long name gets an id cut so that its number fits, so it is still there after a restart.
- **Was blocked** on three `permissions.` conformance checks that came with this SDK; the permissions calls above serve them now.

## 2026-11-29 · Gateway: remote model providers with the person's own key

- **What it is:** the person connects a remote provider in Settings: a name, a wire format (`chat` or `messages`), a base address and a key. The window supplies the address, so the engine names no provider.
- **The list** is `providers.json` in the engine's own folder (`gateway::providers`): id, name, format, address and the models listed last. Written whole and renamed into place.
- **The key** goes to a `Keys` store under `provider:<id>`: the engine passes the connections' vault, so it is the login keychain on a Mac and memory elsewhere and for a scratch Capsule. It is never in the file, a log, a reply or an event. Removing a provider deletes it.
- **Adding** checks the address (`https`, or `http` to this computer's loopback address; no sign-in or query in it), then lists the provider's models with the key. A refusal answers `provider_refused` in plain words and keeps nothing.
- **Calling** (`gateway::remote`): the key goes to the address the person gave and nowhere else; redirects are never followed. Requests and reply streams are translated by the inference repository's model protocol crate. A provider's error becomes plain words, and the key is cut out of any text a provider sends back.
- **Models** are listed with `remote: true` under `<provider id>/<the provider's own id>`, to the shell and to apps whose manifest has `remote: true`. `models.info` gives one the state `ready`. `models.stream` and `sessions.create { model }` run on them; `models.download`, `models.remove` and `models.embed` answer `unsupported`. The default model is never a remote one.
- **Sessions:** the agents host reads a remote model's context length from its listing (`REMOTE_CONTEXT`, 128 000 tokens, when the provider gives none) and is told the model cannot continue a final assistant message.
- **At start** each provider's models are listed again in the background. One that cannot be listed keeps the models it had and shows `failed` with the reason.
- **Not yet:**
  - per-request reasoning settings for remote models (a provider's own default applies);
  - token usage and cost from the provider's replies;
  - a `provider` event, and listing a provider's models again on demand;
  - a key store on computers other than a Mac: there the key lasts one run, and the provider then shows `failed` until it is connected again.
- **Tests:** `tests/providers.rs`, against a scripted provider on loopback: both formats, the key's path (header only; not the file, not the answer), a refused key, a provider error that quotes the key, an engine restart with the provider down, and removal. Unit tests for the address rule, the id slug and the request and stream conversion.

