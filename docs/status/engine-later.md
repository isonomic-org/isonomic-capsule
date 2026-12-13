# Vault and later modules: status

Newest first.

## 2026-12-09 · Vault v0 built; the rest reserved

The crate names reserved for later modules, and where each stands:

| Crate | State |
|---|---|
| `vault` | **v0 built** (`crates/vault`): one store for the engine's small secrets. See below. |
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
