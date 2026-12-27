# The Cloud Vault client

`crates/cloud-vault` is a device's client for the account's Cloud Vault. Vault keeps the engine's encrypted packs and heads, the same ones a backup folder keeps, and never opens them. The engine's backup reaches it through `backup::Cloud` ([backup.md](backup.md)).

**Vault's format is a draft, and so is this client.** A later Vault may refuse what this one sends. `tests/vectors.rs` holds the format byte for byte; a change there is a change of format. The parts the identity library is to carry (the signed request, the key log, the stream of heads and its checkpoint, and the derivations of the opening key) are each in one module, so taking the library's types in their place touches only those.

## The parts

| Module | What |
| --- | --- |
| `codec` | The one encoding: numbers big-endian, a 32-bit length before bytes and lists, flags 0 or 1, nothing left over |
| `keys` | Digests framed as `SHA-256("isonomic-id/v1/" ‖ domain ‖ 0 ‖ message)`, Ed25519 signatures over them, the finder and its leaf name |
| `seal` | A secret sealed to several X25519 keys: the pointer (the finder) and a Capsule's label (its name). Vault never opens these, so the form is the engine's own |
| `log` | The key log the account is opened with, and reading one back to learn which devices signed a head |
| `identity` | The opening key (`Opening`), from the 32-byte secret the recovery kit gives backups, and this computer's keys (`Computer`), from a seed |
| `wire` | The request header, the arguments and replies of the calls below, the head and its stream, the failure codes |
| `transport` | How a request reaches Vault. `Http`: `POST <url>/vault/call` with the header's length, the header and the body; `GET <url>/vault/machine` for the machine a request names |
| `account` | The calls, checked |

## The account

- **Opened at the first use**, with a key log that holds this computer alone and names the opening key's first recovery key. This computer's keys come from a seed kept in the key store (`vault::names::cloud_vault_seed`) beside the fingerprint of the kit the account was opened with, which keeps opening it after the person makes a new kit. The finder comes from the same seed, so the computer finds its account again.
- **Found from the recovery kit**: the opening key's lookup name names the account's pointer, and the pointer holds the finder sealed to the opening key and to this computer.
- **Read on another computer** with the kit alone: it finds the pointer, opens the finder, and signs its reads with the opening key's authority. It lists and restores; it doesn't save there.
- A request is signed over the call, the person, the leaf, the machine, a counter that only goes up (it starts from the clock in microseconds) and the time. A request refused for naming a machine that was replaced is signed again for the new one, and one Vault or its gateway was too busy for is signed again and sent after a wait: every call the client makes can be sent twice.

## What the engine keeps there

| Engine | Vault |
| --- | --- |
| A pack | `pack.put` under its SHA-256; `pack.has`, `pack.get` |
| A Capsule | The digest of its name; its label is the name, sealed |
| A head | One row of the Capsule's stream: the engine's head as JSON, the pack it names as its list, the key log's newest entry and the digest of the wraps blob, with a checkpoint signed by this computer |
| The key's note | In the account's wraps blob: version 1, then each Capsule's name and note |

A head is written only after the one the engine took to be the newest: the client reads the stream first, and answers a conflict without writing when the head at the position to restore is another. Each read checks that the rows follow one another, that the checkpoint is over the newest, and that a device of the account signed it.

## Not there yet

- Vault's statements are not checked, so a head's freshness is `NotProved`; an undo is taken as the account reports it.
- A second computer saving to the same account (it would join the key log), and opening the account by wallet or email sign-in.
- Vault's test version takes about 4 MB a request through its gateway, short of the engine's largest packs.
- The real service, in a build people download.
