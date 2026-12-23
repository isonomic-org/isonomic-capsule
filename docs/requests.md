# Requests to the engine

What the window's apps need from the engine, filed by the SDK session. Newest first. Each request names the SDK commit that brings its types. The in-memory engine in `isonomic-testkit` already behaves as described unless an item says otherwise, so the SDK's tests are the reference. When a request is done, add the engine commit that closes it.

## R8 · The components text on `sessions.create`

**Status:** open. The version move is done (23 Dec); item 3 is what is left. **Spec:** isonomic-sdk `docs/interfaces/agents-components.md`.

An app sends the text that tells the model which components it draws (`components`, at most 4,096 bytes). The engine adds it to the session's system text, where display tools are offered; it is recorded in the session's log, so it holds after a restart and for a fork.

1. **`SDK_REF` at `7615cf3` or later.** The field came with isonomic-sdk #162. At today's `adfdc03` the engine reads the call without it, and nobody is told.
2. **The harness at `f0f7681` or later, in the SDK and here together.** `CreateOptions.components` (its `catalog`) came with isonomic-harness #167; the SDK's main and the engine are both on `25a19d8`, whose host takes no such text. The two pins have to be the same commit, since the engine and the SDK share the harness's types.
3. **Then, here:** hand `components` to the host in `EngineAgents` (`sessions.create`), refuse a text over the limit and a preset that uses the reserved section id as the SDK's spec says, and extend `bin/isonomic-capsule/tests/chats_after_restart.rs` to find the text in the model's request before and after a restart.

## R7 · Identity: the Isonomic ID, grants and the check function

**Status:** open. **From:** isonomic-account (formerly isonomic-id). **`ID_REF`:** `b16468e63743a1a854acf754332624d164b5c6b5` (updated 9 Dec 2026 from `d39a507`, and the engine's `ID_REF` now names it too; version 1 bytes verify unchanged, one key-log rule was clarified after the freeze: a key committed under both roles signs as a recovery key, pinned by the `dual` lines in `vectors/v1/vectors.txt`; everything else since is additive). **Spec:** isonomic-account `docs/spec.md` (version 1, frozen); reference bytes in `vectors/v1/vectors.txt`.

The window's protocol does not change: app tokens stay as R1 describes. What changes is what stands behind them.

1. **The person's ID.** On first run, create the person's key log (`id_core::log::Log::create`, kind `Person`) with the device's signing key from `id_keys::MacKeyStore`, and commit to one device and one recovery rotation key. Store the log in the Capsule directory. Its ID (`did:iso:…`) is the workspace root, in place of an account address. The engine signs with the device key itself, so it can sign while the window is closed. Any change to the log needs the person present. `MacKeyStore` makes P-256 keys in the secure chip only when the signed engine carries a keychain access group entitlement; without one it falls back to the login keychain, and `p256_protection()` says which.
2. **A directory of logs.** Keep a `Directory` of every log the engine has accepted: the person's own, and each agent's and app's, persisted across restarts. If `accept` refuses a log as a fork, show it to the person with the position and whether a recovery key signed it. Never pick a branch automatically.
3. **Apps get an ID and a grant.** On `apps.grant`, create a log of kind `App` naming the person as controller, and issue a grant from the person's ID to the app's, covering what the approved manifest allows. The token the window holds maps to that grant chain. Revoking the approval revokes the grant.
4. **Every data call goes through `check`.** Blobs, rows and events become resources (`id_resource::ResourceMeta`: owner, parent, collection, and `derived_from` for summaries, embeddings and indexes). Call `id_check::ChainCache::check` before any work, and answer a deny or an ask with its reason. Keep one cache per broker, so a session verifies its chain once.
5. **Implement `VersionedWorld`.** Bump the version whenever an accepted log or the revocation list changes; the cache drops every chain when it moves. `World::spent` reports usage from the model gateway against grant budgets.
   **Engine, 13 Dec 2026:** the versioned world is done; budgets are not used yet. **Still open, needs the SDK:** nothing in a manifest or on the wire states a budget, so no grant the engine issues carries one, and no call is checked with a cost. Once a budget can be stated, the engine needs to know which calls cost what (the unit, and the action and resource a model call is checked as) to keep what was spent under each grant and report it through `World::spent`.
6. **"Ask first".** A decision of `Ask` becomes an approval prompt. The person's answer is a signed, one-use approval (`id_grants::Approval`) for exactly that caller, action, resource and chain. Check it with `id_check::verify_approval`, record its ID as used in one insert-if-absent step, and only then set the request's `approved` flag and check again.
   **Engine, 9 Dec 2026:** done for the tool kits' "ask first" grants. An "allow once" answer through `approvals.decide` is signed by the engine with the person's key, and a kit's service acting on that call verifies it, records it as used, and only then checks again with `approved` (`identity::permissions::Permissions::act`). "Allow for this chat" stays a session approval, without a signed approval (`docs/kits-deviations.md`). **Still open, needs the SDK:** an "ask" on a plain app data call (`identity` check of a blob, row or event call) is refused as before, since the window has no way to retry such a call with an approval; that needs a new error code meaning "ask the person", and a way to send the call again carrying the person's approval.
7. **Moving an agent or app to a new owner.** The log records the move; `id_core::transfer::verify_ownership` shows whether both owners agreed, from their signed consents. Check a move when it is first seen and keep the answer.
8. **Optional: signed checkpoints for stored data.** `id-stream` chains rows by digest and signs a checkpoint over a stream's head, so session logs and document changes can be synced and verified later without rewriting them.

**Check:** isonomic-account `crates/id-check/tests/identities.rs` (a person, an agent and a subagent over real logs; a lost device recovered) and `crates/id-check/tests/vectors.rs`, which an engine build can run against its own decoder.

## R6 · Run the conformance checks

**Status:** done: all 22 checks run in CI and pass (engine PRs #27 to #32). **`SDK_REF`:** `f2545b20ee0faea12f0bece91c243c086ba806c1` (isonomic-sdk #11). **Spec:** isonomic-sdk `docs/conformance.md`.

1. **Add `isonomic-conformance`** as a dev-dependency at the same `SDK_REF`, start a test engine in a temporary Capsule directory, and run `isonomic_conformance::run(unix_connector(socket))` against it in CI. Each failure names the rule it broke.
2. **Grow into it.** Until every interface is in, run a subset with `run_only`: the `wire.` and `tokens.` checks once R1 lands, then each interface's group as it does (`blobs.`, `events.`, `sql.`).
3. **Never against a user's Capsule.** The checks grant test apps (ids under `com.isonomic.conformance`), store and delete small blobs, and end by sending `system.shutdown` with an app's token, which must be refused.

**Check:** the SDK's `crates/conformance/tests/testkit.rs`: the testkit passes all 22 checks, and an engine that ignores tokens fails every token, privacy and scope check.

## R5 · App databases (`sql` interface)

**Status:** done (engine PR #32; see `docs/status.md`). **`SDK_REF`:** `02b838a8526423afeb337631f716d105978a1bb5` (isonomic-sdk #10). **Spec:** isonomic-sdk `docs/interfaces/sql.md`; every shape is a fixture in `crates/proto/fixtures/v0/sql.jsonl`.

1. **Five methods:** `sql.query`, `sql.execute`, `sql.batch`, `sql.subscribe`, `sql.unsubscribe`, on the Capsule's database. `proto::auth::authorize` already refuses an app without the `sql` capability.
2. **Schemas and roles.** On `apps.grant`, create each schema the manifest declares, owned by a role for that app, and give that role read-only access to the schemas listed in `capabilities.sql.schemas`. Run each call as the app's role, in the schema `proto::auth::authorize_schema(manifest, schema, write)` returns (`write` is true for `execute` and `batch`). The roles are the real guard: a write sent through `sql.query` to a listed schema is refused by the database (`sql_error`). The shell runs in the schema it names.
3. **Values.** Parameters are positional (`$1`, `$2`, …). `SqlValue` maps to null, boolean, 64-bit integer, double, text and bytes; each column reports the database's own type name.
4. **A batch is one transaction:** every statement or none, with one count per statement.
5. **Live queries.** Reply `live_query { subscription, rows }` with the result now, then send `rows_changed` with the whole new result after each committed write that changes it. Re-running the query when a write touches a table it reads is enough; send nothing when the result is unchanged. Only the token that opened it can end it (`unknown_subscription` otherwise, as R2 item 5); a closed connection ends it.
6. **Errors.** A statement the database refuses answers `sql_error` with the database's message. Keep a reply within `MAX_FRAME_BYTES`: a larger result answers `sql_error`, so apps page with `limit`.

**Check:** the SDK's `crates/testkit/tests/sql.rs` (the testkit's database is scripted; it runs no SQL) and the conformance check `sql.schemas`.

## R4 · App events (`events` interface)

**Status:** done (engine PR #31; see `docs/status.md`). **`SDK_REF`:** `f8b3f0dc066af8a9c27ecb61f89ce9d3bbe178b0` (isonomic-sdk #9). **Spec:** isonomic-sdk `docs/interfaces/events.md`; every shape is a fixture in `crates/proto/fixtures/v0/events.jsonl`.

1. **Three methods:** `events.publish`, `events.subscribe`, `events.unsubscribe`. No capability: `proto::auth::authorize` already keeps an app in its own scope and lets only the shell name another app's (`app`).
2. **One scope per app**, shared by every connection, so an app's tabs and windows hear each other. A subscriber gets `app_event { topic, data, sender }` for each publish in its scope whose topic it listens to (`proto::events::matches`; no topics means all). Refuse a topic that fails `proto::events::valid_topic` with `bad_request`.
3. **Live, at most once.** Nothing is stored or replayed. Answer `published {}` once the event is handed to current subscribers; drop events for a subscriber that falls behind rather than slow the publisher.
4. **Unsubscribe belongs to the token that subscribed** (`unknown_subscription` otherwise); a closed connection ends its subscriptions.
5. **`data` is the app's own JSON.** Pass it through untouched and keep it out of logs.

**Check:** the SDK's `crates/testkit/tests/events.rs` and the conformance checks `events.round_trip`, `events.scoped`, `events.shell_reaches_app` and `subscriptions.owner_only`.

## R3 · Blob storage (`blobs` interface)

**Status:** done (engine PR #30; see `docs/status.md`). **`SDK_REF`:** `faddbf121ca2ab403140cc5e529c093fa996fbf3` (isonomic-sdk #8). **Spec:** isonomic-sdk `docs/interfaces/blobs.md`; every shape is a fixture in `crates/proto/fixtures/v0/blobs.jsonl`.

1. **Six methods:** `blobs.put`, `blobs.create`, `blobs.write`, `blobs.get`, `blobs.info`, `blobs.delete`, over the engine's content store. Bytes are base64 on the wire, at most `CHUNK_BYTES` (512 KiB) per call.
2. **Limits.** `proto::auth::authorize` already refuses apps without the `blobs` capability and anything over the manifest's `max_bytes`. Apply the engine's own limit on top with `auth::too_large(size, limit)`, and refuse a chunk over `CHUNK_BYTES`.
3. **Ownership.** A blob belongs to the app that stored it. Another app's handle answers `unknown_blob`, exactly as if it did not exist; the shell reads every blob. Handles are opaque and never derived from content.
4. **Order.** `blobs.create` reserves the size; each `blobs.write` must start at the bytes written so far (`bad_request` otherwise) and may not pass the size (`too_large`). `blobs.get` before the last byte answers `incomplete`; afterwards it returns at most `CHUNK_BYTES` from `offset`.
5. **Persist, then answer.** A write is acknowledged only once its bytes are durable, so a client that saw `written: n` can resume at `n` after a restart.

**Check:** the SDK's `crates/testkit/tests/blobs.rs`: small and chunked round trips, ranges, ownership, both limits, half-written reads, out-of-order writes, and the capability check on every method.

## R2 · The model gateway (`models` interface)

**Status:** done for local models (engine PR #28; see `docs/status.md`). Remote providers are not served in V1. **`SDK_REF`:** `2d7b9760323a9d5587712add4d8fe07a094fca15` (isonomic-sdk #4). **Spec:** isonomic-sdk `docs/interfaces/models.md`; every shape is a fixture in `crates/proto/fixtures/v0/models.jsonl`.

**Moving `SDK_REF` to it:** `WireError` gains a `memory` field, so build errors with `WireError::new(code, message)` or `WireError::memory(refusal)`. `Call`, `Reply` and `ServerMessage` lose `Eq` (temperatures and vectors are floats).

1. **Five methods:** `models.list`, `models.info`, `models.stream`, `models.cancel`, `models.embed`, on top of the model gateway.
2. **Check, then check again.** Call `proto::auth::authorize(caller, &call)` first; it refuses a model the manifest does not name. A call that leaves `model` out runs on the user's default chat (or embeddings) model: choose it, then call `proto::auth::authorize_model(caller, &model, remote)` before loading anything. The reply names the model chosen.
3. **`models.list` is filtered** to the models the caller may use (`ModelAccess::permits` for an app; the shell sees all), so an app's picker never offers a model it would be refused.
4. **Order on a stream:** send the `stream { subscription, model }` reply before the first `model_chunk` event. Every stream ends with exactly one chunk that has `stop`, and nothing follows it. `usage`, when known, rides on that last chunk.
5. **Cancel belongs to the token that opened the stream.** Apps share the window's connection, so `models.cancel` from any other caller is answered `unknown_subscription`, as for a stream that has ended. A cancelled stream ends with a `stop: cancelled` chunk; a closed connection cancels all of its streams.
6. **The memory gate refuses before a stream opens:** `insufficient_memory`, with `memory { required_bytes, available_bytes, reason }` filled in from the gate's own numbers, so the app can say why and offer a smaller or remote model.
7. **Errors:** `unknown_model` (no such model, or no default of that kind); `unsupported` (embeddings from a chat model, say); `model_unavailable` (the worker is degraded or crashed, also as the `error` on a `stop: error` chunk mid-stream); `remote_disabled` (a remote model while the user's switch is off).
8. **The remote switch is the user's, and off by default.** Turning it off cuts running remote streams with `stop: cancelled`. (The testkit does not model this cut yet: its switch only refuses new calls.)

**Check:** the SDK's `crates/testkit/tests/models.rs` lists the behaviour case by case: every chunk kind in order, cancel and drop-to-cancel, cross-app cancel refused, the memory refusal's numbers, failure before and during a stream, recovery, embeddings in input order, and the token check on every method.

## R1 · Capability tokens, `apps.grant` and tolerant decoding

**Status:** done (engine PRs #26 and #27; see `docs/status.md`). **`SDK_REF`:** `32c09ffa29dd11ea0a25c072978b31f6c2b3b794` (isonomic-sdk #3). **Spec:** isonomic-sdk `docs/interfaces/apps.md`, `docs/interfaces/system.md` and the changelog.

**Moving `SDK_REF` to it** breaks the broker in four places, all in `crates/broker/src/conn.rs`:

- `ClientMessage::Request { id, call }` has a `token` field: `{ id, token, call }`.
- `Call` is `#[non_exhaustive]`: the `match call` needs a `_` arm, answered `unknown_method`.
- Error literals: use `WireError::new(code, message)` (R2 adds a field).
- Reading: replace `read_message::<_, ClientMessage>` with `io::read_frame` then `lenient::decode_client`. Answer `Rejected { id, error }` with that id (an unknown method from a newer window is answered `unknown_method` with its own id, not id 0); answer `Garbage(error)` with id 0.

Then:

1. **Who is calling.** No token: `Caller::Shell`, the window on its own socket. A token: look up the app's approved manifest and build `Caller::App { id, capabilities }`. A token no app holds: `unknown_token`. Then `proto::auth::authorize(caller, &call)` on every request, before any work; its error is the answer. It already refuses `system` and `apps` to every app token.
2. **`apps.grant { manifest }`** (shell only): `Manifest::validate()`, refusing with `invalid_manifest`; record the approval in the registry, then reply `granted { app, token }`. Granting the same app again keeps its earlier tokens valid, so open tabs keep working.
3. **Tokens survive a restart.** Derive each token from the approved manifest with a secret kept in the Capsule directory (a keyed hash of the app id and its approved capabilities, say), so the same approval yields the same token after a restart and the window's open tabs keep working. The secret never leaves the engine.
4. **Tokens are never logged.** `Token`'s `Debug` already prints `Token(..)`; keep them out of log lines and error messages too.

**Check:** the SDK's `crates/testkit/tests/tokens.rs` and `tolerance.rs`: tokenless calls are the shell's, app tokens are refused `system` and `apps` and anything their manifest lacks, unknown and revoked tokens are refused, and a newer client's unknown method is answered with its own id.

# Asked of other projects

What the engine needs from another project, until that project takes it into its own requests.

## S1 · SDK: recovery words that clear themselves

**Status:** asked. `identity::RecoveryWords` holds plain strings, which stay in memory after a request or a reply is dropped, and offers no way to take them out. The engine would like `RecoveryWords` to overwrite its words with zeros when dropped (or to give them up by value, `into_inner`, so the engine clears them). The engine already clears every copy of its own (`docs/status/identity.md`, 9 Dec).
