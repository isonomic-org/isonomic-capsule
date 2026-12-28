# The Cloud Vault client

`crates/cloud-vault` is a device's client for the account's Cloud Vault. Vault keeps the engine's encrypted packs and heads, the same ones a backup folder keeps, and never opens them. The engine's backup reaches it through `backup::Cloud` ([backup.md](backup.md)).

**Vault's format is a draft, and so is this client.** A later Vault may refuse what this one sends. `tests/vectors.rs` holds the format byte for byte, checked against Vault's own encoder; a change there is a change of format. The signed request, the key log, the wraps list and the backup root are the identity library's (`id_core::backup`, `id_core::log`, `id_backup`); the stream of heads and its checkpoint are still this client's own, in `wire::head`.

## The parts

| Module | What |
| --- | --- |
| `codec` | The one encoding: numbers big-endian, a 32-bit length before bytes and lists, flags 0 or 1, nothing left over |
| `keys` | The identity library's digests and names, the finder and its leaf name |
| `log` | The account's key log as Vault holds it, its newest entry, and how a key log entry travels |
| `opening` | What the owner wallet's root (`id_backup::Root`) gives Vault: the lookup name, the wrap key and the backup-auth key; the pointer and a Capsule's label, sealed to the root's wrap key (HPKE). Vault never opens these, so their form is the engine's own |
| `wire` | The request header, the arguments and replies of the calls below, the head and its stream, the failure codes |
| `transport` | How a request reaches Vault. `Http`: `POST <url>/vault/call` with the header's length, the header and the body; `GET <url>/vault/machine` for the machine a request names; a link Vault hands out, sent as it is |
| `account` | The calls, checked |

## The account

- **Found by the owner wallet's root.** The root's lookup name names the account's pointer, which holds the finder sealed to the root. A computer that has the root (the wallet just signed, or `backup.wallet_link` kept what Vault needs of it) finds the account; one that has neither is `NeedsRoot`, and the engine asks the phone wallet once. The finder is then kept in the key store (`vault::names::cloud_vault_finder`), so later calls find the account without the wallet.
- **Opened at the first use**, by a computer in the account's key log, with that log, the pointer and the root's backup-auth key.
- **Each computer brings the key log as it is.** One that Vault doesn't know yet sends the entries after Vault's newest (`log.put`), including the entry by which the owner wallet let it in after every other computer was lost. A computer in the log saves; one outside it reads only.
- **Undo and purge** are signed by the root's backup-auth key alone, so only the owner wallet can undo a save or delete packs.
- A request is the identity library's `id_core::backup::Request`, signed by this computer's key over the call, the person, the leaf, the machine, a counter that only goes up (it starts from the clock in microseconds), a digest of the body and the time. A request refused for naming a machine that was replaced is signed again for the new one; one Vault was too busy for (`Busy`, `RateLimited`) is signed again and sent after a wait, as is one that lost a race for the record (`Contended`), except a write of the wraps list, which is read again first. Every call the client makes can be sent twice.
- A key log may hold the entry an owner wallet signs to let a computer in, which is a draft in the identity library. The engine reads such logs only in a test build (`test-sign-in`, through `backup`'s feature `wallet-join-draft`), as Vault's test version holds them only there.

## What the engine keeps there

| Engine | Vault |
| --- | --- |
| A pack | Under its SHA-256: `pack.put` up to 3 MiB, by link above that; `pack.has`; `pack.fetch` |
| A backup | The digest of its name is the Vault Capsule's id; its label is the name, sealed to the root |
| A head | One row of the Capsule's stream: the engine's head as JSON, the pack it names as its list, the key log's newest entry and the digest of the wraps list, with a checkpoint signed by this computer |
| The wraps list | The account's wraps blob: the one backup's signed `id_backup` list. Vault keeps one per account, so a second backup of the same account is refused there |
| A computer's card | Not kept: a list there seals to the computers it already holds while the backup's key stays the same |

## Packs over 3 MiB

A request through a cloud's front door carries a few megabytes (an API gateway about 4 MB), short of the engine's packs of up to 32 MiB. So a pack over 3 MiB (`limits::DIRECT_PACK_BYTES`) goes straight to storage:

1. `pack.link` with the pack's name and length answers with a link: a method, an address, headers to send as they are, and when it ends (15 minutes on).
2. The pack goes by the link as it is. The link carries a signature, so it goes nowhere else and the client prints it nowhere. It is refused unless it is a `PUT` (a `GET` to read), and over https whenever Vault is; it is never redirected.
3. `pack.sent` with the name, the length and the link's end. Vault reads the pack back and adds it only when it is the one named. Storage refusing the send because the pack is there already is no error: `pack.sent` finds it. When `pack.sent` answers `PackMissing` (the link ended on a slow line, say), the client asks for one more link.

`pack.fetch` answers a pack up to 3 MiB in its reply, and a bigger one with a link to read it from storage for 5 minutes. The client checks every pack it reads against its name. A Vault that hands out no links answers `UnknownOp`, and the client sends the pack inside `pack.put`, or reads it with `pack.get`, after all. A transfer by link has no time limit as a whole; one that stalls for a minute ends.

A head is written only after the one the engine took to be the newest: the client reads the stream first, and answers a conflict without writing when the head at the position to restore is another. Each read checks that the rows follow one another, that the checkpoint is over the newest, and that a device of the account signed it.

## Against a hosted test Vault

`bin/isonomic-capsule/tests/hosted_vault.rs` runs the backup calls through this client against a hosted test Vault when `ISONOMIC_TEST_VAULT_URL` (the web address, without `/vault`) and `ISONOMIC_TEST_VAULT_KEY` name one, and is skipped otherwise. The account's first computer chooses Vault (the owner wallet finds it), saves a 5 MiB file (its pack goes by link) and links the wallet. A fresh computer the wallet lets into the account then lists and restores the snapshot with the wallet, the file is checked whole, and once started again it goes on saving that backup. Each run makes up its own wallet, so it opens a new test account. Run it with `cargo test -p isonomic-capsule --features test-sign-in --test hosted_vault`.

## Not there yet

- Vault's statements are not checked, so a head's freshness is `NotProved`; an undo is taken as the account reports it.
- The engine makes no undo or purge calls yet; the client has them.
- Opening the account by email sign-in.
- The real service, in a build people download.
