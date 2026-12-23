# Vault and later modules: status

Newest first.

## 2026-12-13 · Vault: secrets kept across restarts on Linux

- **On Linux the engine's secrets** (connection tokens and sign-ins, provider keys) are now kept in the desktop's secret service on the session bus, so they last across restarts (`vault::SecretService`). Items are found by the attributes `service = com.isonomic.connections` and `account = <name>`, labelled `Isonomic: <name>`, and created, replacing what was there, in the collection the `default` alias names.
- **The vault speaks the bus itself** (`vault::dbus`): a small synchronous client for `unix:path=` and `unix:abstract=` addresses, `EXTERNAL` sign-in, little-endian marshalling, `Hello`, and calls matched to their replies with signals skipped. Reads and writes time out after 25 s and a message is capped at 1 MiB. No new dependencies.
- **A locked key store is refused** with "the key store is locked: unlock it, then try again"; no prompt is run. An error reply is passed on with its name. A lost connection is reopened once, with a new session. A secret's value never appears in an error or a `Debug` print, and the buffers that carried one are zeroed.
- **`vault::engine(scratch)`** now returns the vault and a note. A scratch Capsule keeps its secrets in memory and a Mac keeps the login keychain, as before. On Linux, with no `DBUS_SESSION_BUS_ADDRESS` in the engine's environment, or no secret service answering `OpenSession` within two seconds in all (`vault::Waits`), the secrets are in memory for the run and the engine logs once why, so a hung service holds the start up for two seconds at most. The connection lives on a thread of its own: calls are made one at a time, and each waits at most five seconds for its turn and five more for its answer, however the service hangs (even a bus that never takes the connection). A call given up on before its turn is not made later and does not count against the service; one given up on after it started may still be carried out. A secret that arrives after its caller gave up is cleared from memory. A service that did not answer in time is left alone for a minute, and calls meanwhile fail at once in plain words (`vault::NOT_ANSWERING`). The model providers and the connections now share the one vault the engine opens. Local tool servers cannot reach the bus: their sandbox refuses every new Unix socket ([Connections](connections.md)).
- **Tests**, against an in-process stand-in secret service on a socket in a temporary folder, reusing the crate's marshalling: `tests/dbus_wire.rs` covers addresses, each type's wire form and alignment, message round trips and the cap. `tests/secret_service.rs` covers keeping, replacing and deleting, `put_once`, names kept apart, any bytes, a locked store with and without a prompt, error replies, one reconnect and not two, oversized answers and secrets, the engine falling back to memory with its note, a service that hangs at the start or on a call, the calls after it failing at once, and the service tried again after the quiet. Not tried against a real secret service.

## 2026-12-09 · Vault v0 built; the rest reserved

The crate names reserved for later modules, and where each stands:

| Crate | State |
|---|---|
| `vault` | **v0 built** (`crates/vault`): one store for the engine's small secrets; on Linux in the desktop's secret service since 13 Dec. See below. |
| `egress` | Not started. |
| `archive` | Not started. |
| `cells` | Not started. |
| `functions` | Not started. |
| `sync` | Not started. |
| `node` | Not started. |

The model gateway and the person's connections, listed with these at first, were built under their own names: `crates/gateway` ([gateway](gateway.md), [remote providers](providers.md)) and `crates/connections` ([connections](connections.md)).

**Order planned:** vault v0 now; `cells` with #131; `egress` with #92; then `archive`.

### Vault v0

- **One trait, `vault::Vault`:** `get`, `set`, `delete`, and `put_once`, which refuses a name already taken and leaves what is kept there. Values are bytes. It replaces the three stores the engine had: the connections' vault, the model gateway's provider keys and the identity's recovery-seed store. `connections`, `gateway` and `identity` depend on it; the binary no longer bridges the gateway's keys to the connections' vault.
- **Back ends:**
  - `vault::Keychain`, the Mac login keychain (macOS only), moved unchanged. Two services, the ones each store already used, so an existing install reads its secrets unchanged: `com.isonomic.connections` (accounts `<connection>:token`, `<connection>:sign-in`, `provider:<id>`) and `isonomic-id` (accounts `isonomic-id:capsule/<capsule_id>/person/…`, the recovery seed). `tests/names.rs` pins every service and name.
  - `vault::MemoryVault`, in process memory: for tests, a scratch Capsule, and every computer that is not a Mac. **On Linux secrets do not survive a restart**: a pasted token, a sign-in and a provider key last one run, as before. Kept values are zeroed when replaced, deleted or dropped.
- **Remote host keys:** `vault::HostKeys` keeps one key per remote host under `capsule/<capsule_id>/host:<host>`. A host with no key is refused as `HostKeyError::Missing` ("no key is kept for the host …"), never read as an empty key; an empty host id or one holding `/` is refused. Nothing in the engine calls it yet besides its tests.
- **Not done yet:** moving `secrets/token.key` into the vault, a master key or wrap format, and encryption at rest.
- **Tests:** `crates/vault/tests` (the names, set and delete, put-once, host keys). The connections', gateway's, agents' and identity's tests run over `vault::MemoryVault` unchanged in meaning.

## 2026-11-14 · Not started, by design

Out of scope for Milestone 0. Crate names are reserved as the spec lists them; none is built.
