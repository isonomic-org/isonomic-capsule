# Plan: per-agent identities

Status: design only. Implementation is blocked: see "Blocked" at the end.

## The goal

Each agent the engine runs gets an Isonomic ID of its own. The ID is owned by the person's ID and holds its own grants in the engine's permission service (`crates/identity`). It is made lazily, the first time the agent needs it. Today every session acts as its app (`Caller::app(id, FirstParty)` with `PrincipalKind::User` and no ID), so a grant can't tell what an app does itself from what a model does for it.

## What an agent is

**One agent per (owning app, preset).** For example, Chat's sessions on the `chat` preset are one agent. All of them share an ID and grants.

- A session is too fine. Sessions are many and forked freely, and each new ID costs a key in the computer's key store and a log in the directory, which never forgets.
- An app is too coarse: then the agent is just the app again.
- A preset is what fixes an agent's prompt, tools and policy. That is what a person grants to.

The shell's own sessions (owner `shell`) get an agent too, under the app name `shell`. `apps.grant` already refuses that id for apps, so the name can't clash.

*Open question for the orchestrator:* is (app, preset) the right unit, or does the product want one agent per session?

## The ID

"Derived from the person's ID" means owned by it, in the identity library's own format (spec, key logs). It is not computed from the person's key. Version 1 IDs are the digest of a log's first entry, and that entry carries 16 random bytes.

- **The log:** `Kind::Agent`, `ctl` = the person's ID, and one Ed25519 signing key. Agents hold their keys in software, as the spec's key table says. The key's label is `capsule/<capsule>/agent/<app>/<preset>/signing`, with each part made file-safe as `apps::file_part` does. The log goes into the directory (`Logs::accept`), like an app's.
- **The ID file:** `identity/agents/<app>/<preset>.id` holds the ID.
- **The person's ID changes** (a restore from a recovery kit): an agent whose log names another controller is made again on next use. The old log stays in the directory. Its grants come from a person who is no longer this Capsule's, so they stop verifying by themselves.
- **No person's ID yet, or no key store** (Linux, before first run's ID step): there is no agent ID. Checks fall back as app checks do today: the manifest's checks hold.

## Its grants

The agent's grants come from the person. Each is a one-link chain that can't be passed on, as an app's are. **An agent never holds more than its app:**

| The app holds | Its agent gets |
|---|---|
| read and write on its space | read and write on the app's space |
| read on a listed schema | read on that schema |

- **Kept** in `identity/agents/<app>/<preset>.grants`, in the line format of `identity/grants/`.
- **Each agent grant records which app grant it follows.** When the app's grants change (a re-grant with other capabilities), the agent's grants are revoked with them, in the same `identity/revoked` write. Fresh ones are issued at the agent's next use.
- **Revoking the app's approval** revokes its agents' grants.
- **Narrower agent grants later** (say, read-only for a research preset) need only a different `Wanted` list per preset. The check and the storage don't change.

## Lazy creation

Nothing is made at start, on `apps.grant`, or on `sessions.create`. The first time a check names an agent:

1. `IdentityService` looks the agent up in memory (`held_agents`, keyed by app and preset).
2. If it's missing, it reads the ID and grants files.
3. If those are missing too, off the runtime (`spawn_blocking`, since the key store may block), it makes the log and issues the grants:
   - it writes the key log file, the ID file and the grants file, in that order, each with `write_whole` (persist, then publish);
   - then it fills the in-memory entry;
   - one lock per agent, so two first calls make one ID.
4. Then it runs the check, through the same `world::decide` and `ChainCache` that apps use.

A crash part way leaves either no ID file (made again on next use, with a new key; the half-made log is kept and harmless) or an ID with no grants (issued on next use).

## Where it is checked

**Phase 1, identity crate only.** Add an API. No caller changes and no wire change:

```rust
pub struct AgentRef<'a> { pub app: &'a str, pub preset: &'a str }
impl IdentityService {
    pub async fn agent(&self, agent: AgentRef<'_>) -> Result<Option<PrincipalId>, IdentityError>;
    pub async fn check_agent(&self, agent: AgentRef<'_>, manifest: &Manifest,
                             action: Action, target: check::Target) -> Result<(), WireError>;
}
```

`identity::agents` (new file, beside `apps.rs`) holds the files and the issuing. `lib.rs` gains only the in-memory map and the two methods. `lib.rs` is at 14.5 KB, so the code stays split to keep every file under 20 KB.

**Phase 2, the agents crate.** What an agent does for a session is checked as the agent, not as the app:

- the connected-app tools: `connection_read` is a read and `connection_act` a write, on the person's connections (a new resource kind, `connection`, owned by the person);
- later, blobs and SQL reached from tools.

The window's own calls through the broker stay checked as the app, as today.

## Wire and contract changes (flagged)

- **Phase 1:** none. No change to `isonomic-proto`, the session event schema or `identity.get`.
- **Phase 2, contract-visible:** a session acting as an agent would record `Principal { kind: Agent, id: Some(did:iso:…) }` in `session.start` and on its actions, where today it records `kind: User, id: None`. The fields already exist in harness-core, so the schema doesn't change, but the values the window and SDK see do. **That needs the orchestrator's go-ahead, and the needs-master label if harness-core has to change at all.** Phase 2 can instead keep the recorded principal as it is and check as the agent only inside the engine. That is the default until approved.
- New Capsule files (`identity/agents/`) are additive. An older engine ignores them.

## Tests (hermetic: memory key store, injected clock, temp Capsule)

1. An agent's ID is made on its first check, not before, whether at start, on `apps.grant` or on `sessions.create`.
2. Its log is `Kind::Agent` with `ctl` = the person, and is accepted into the directory.
3. It is the same across calls and restarts.
4. Two agents of one app get different IDs, and so do the same preset under two apps.
5. Two concurrent first uses make one ID.
6. Its grants allow read and write on its app's space and read on a listed schema, and nothing of another app's. It can't write a listed schema.
7. A re-grant with changed capabilities revokes the agent's grants: the old ones are refused, and fresh ones work after the next use.
8. No person's ID means no agent ID, and the check falls back to the manifest.
9. After a restore from a recovery kit, the agent is made again under the new person, and its old grants are refused.
10. A grant held by an app does not let its agent act, and the reverse: chains don't cross principals.

## Blocked

This job's checkout has no `../isonomic-id` sibling. The workspace path-depends on it (`id-check`, `id-core`, `id-eth`, `id-grants`, `id-keys`, `id-resource`, at `ID_REF` d39a507), so `cargo build`, clippy and the tests can't run. The job's rules forbid creating directories outside this checkout. Implementation starts once the job is set up with isonomic-id beside it.
