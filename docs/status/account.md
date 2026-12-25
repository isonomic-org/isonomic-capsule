# Account: status

Newest first. Signing in to an Isonomic Account, and the account this computer keeps.

## 2026-12-25 · Adding a computer by a code: not served yet, and what it waits on

`account.add_device_begin` and `account.add_device_finish` are still answered as not served. The identity library has the pure steps (`iam_account::Offer`, `JoinRequest`, `approval_entry`): the computer in the account shows a code, the new computer sends a request signed by its own key, and the person compares the fingerprint and approves. What is missing is how the request and the approval travel between the two computers:

- The sign-in service (`iam_email_login`, and its stand-in `email-login-test`) has no call that holds a join request under a code, or gives the approval back. Its calls are `Begin`, `Verify`, `NewAccount`, `Register`, `Join`, `Fetch`, `Update` and `SetStrict`.
- The device network's transport, handshake and pairing are not built (`docs/status/devices.md`).
- The code alone does not say which account it is for, but a `JoinRequest` must name it.
- The SDK's two calls have no step on the first computer that shows the new computer's fingerprint and asks the person to approve or refuse. `approval_entry` needs that step.

Nothing was invented in its place.

## 2026-12-25 · A computer is told when another joins its email account

**What changed.** A computer signed in with an email now reads the account from the sign-in service 5 seconds after the engine starts and every 2 minutes after that (`Wire::watch_joins`, `Wire::catch_up`). This stops while "Only this device" is on. If the service has a longer key log, it is kept here, so `account.devices` lists the new computer. Each computer that joined since the last look is told to the window once, as an `account_change` with `what: device_joined` and `device` naming it. The identity library decides what counts as news (`iam_email_login::notices`). Before this, the first computer stayed at "1 computer" and was never told. Closes #260.

**Kept.** `identity/joins-shown.json` holds the joins already told, so a restart doesn't repeat them. A join that no window heard (none was listening) is told at the next look. On the first look, every computer already in the log here counts as told, so a computer that just joined is not told about the computers before it.

**Not yet.** Wallet accounts. Their computers come from the chain, and nothing tells the window about a new one yet. Names and kinds of computers are still not kept.

**Tests.** `crates/account/tests/joined.rs` covers: told once while running, not again after a restart, a join nobody heard told later, nothing while "Only this device" is on, and nothing for a local ID. Linux only, against the identity library's stand-in service.

## 2026-12-24 · A wallet's account on a chain, in test builds

`ID_REF` moves to 03e3884. A test build (`test-sign-in`) can sign in with a wallet whose account is on a chain that runs on this computer. It is version 2 of the account format, a draft: the account is at the wallet's own address, and the contract `AccountAdmissions` there holds its computers.

**To run it.** Start the engine with `ISONOMIC_TEST_CHAIN` naming the file `devnet.json` of the chain (its form is in `wallet-login-test`'s README in the identity library). Only a node at `http://127.0.0.1` is taken. Without the variable, wallets sign in through the stand-in service as before. Email needs the stand-in either way.

**For the window** nothing changes in the calls: `sign_in_begin`, `sign_in_finish`, `sign_in_cancel`, `sign_out`, `devices`. The page is the identity library's; open its address exactly as given, in the browser that has the wallet, and keep it out of logs. It shows the code. `sign_in_finish` can also say that the chain has not answered: signing in with the same wallet again finds out.

- **Keys.** The engine makes three keys for this account alone, in the key store under the Capsule's name. The Isonomic ID in the Capsule, its key log, its apps and its chats are not touched, and two computers in one account keep an ID each.
- **`account/wallet.json`** keeps the public halves, the wallet and the computers last read. It is written before a signature is sent, stays after a sign-out, and is needed to make the account's first record again.
- **One wallet for each Capsule folder.** Once the chain has, or may have, this computer in a wallet's account, no email and no other wallet signs in there. An ID that is an email account takes no wallet.
- **A new computer** is in as soon as the chain has the wallet's signature, with no wait. One with an approved app, a chat or a blob is refused, as before. Nothing takes a computer out again.
- **Signing in again** after a sign-out asks the wallet to connect and for no signature, since the chain has this computer already.
- **`account.devices`** reads the chain, or gives what was last read if it does not answer or "Only this device" is on. `added` is when this computer first read of each. `deployed` stays false and `anchor` `not_anchored`: those are about the ID's key log and the account contract's code, which a wallet's address does not have here.
- **Cancelling** counts until the signature is on its way. What the chain takes after that is kept. If its answer was lost, the engine looks once more when the person cancels; until then a new sign-in answers that one is finishing, so the window should cancel the old one first.

An ordinary build contains neither `wallet-login-test` nor `email-login-test`, refuses the variable, and shows a person who signed in this way as signed out.

**Tests.** `crates/account/tests/chain.rs`: the library's page over HTTP and a made-up chain: two computers, out and in again, another wallet, email, a computer in use, a lost answer, a refusal, lost keys, cancelling before and during, "Only this device", no chain. By hand on Linux: the engine's own program, a browser with a stand-in wallet, and the real contract on a local chain. Not tried: a wallet people use, a Mac.

## 2026-12-24 · A wallet brings a new computer in, in test builds

`ID_REF` moves to 2e75111. The stand-in sign-in service now keeps the key logs of wallet accounts too, so a wallet that has an account signs a new computer in to it.

- **One signature.** Once a wallet is connected, the page asks the engine what it is to sign: `GET /message?state=…&wallet=0x…` on the page's own port answers `{"message": …}`, or `{"why": …}` in words to show. A wallet with no account signs the owner message, as before. One that has an account signs the identity library's join message, which names this computer's keys and lasts ten minutes. A page that never asks can only link a new wallet.
- **Joining** puts this computer in the account and sets its own unused ID aside, as for email. A computer with an approved app, a chat or a blob is refused.
- **The service has the log first.** A wallet is linked, or a computer joins, only once the service has kept the new log. Each later sign-in leaves the log there again, and reads of computers that joined meanwhile. If an answer is lost, signing in again completes it; until then `identity/wallet-claim.json` keeps an email or another wallet off the ID.
- **The stand-in has to run for a wallet too.** Without it only a wallet this computer already belongs to signs in: another might have an account, and must not start a second.
- **Reads.** `account.devices` lists the computers in the account, this one first. `account.passkey` answers that none is set up. Every build serves both. Nothing keeps computers' names or kinds yet: they are "This computer" and "Computer 2", of kind `other`.

**Test builds only.** The entry that lets a computer in on a wallet's word is a draft. An ordinary build does not contain `email-login-test` and refuses such an entry, so it can't read the ID in a Capsule folder where a test build joined a wallet account. Use a separate folder for test builds.

**Limits.** A recovery kit saved after signing in changes the log here only; the service has it from the next sign-in. After an older kit is restored, one from before the sign-in or before another computer joined, the wallet can't sign in to that ID while the service keeps the longer log.

**Tests.** `crates/account/tests/wallet_second.rs`: joining, out and in again, lost answers, no service, the wrong words. `bin/isonomic-capsule/tests/wallet_sign_in.rs`: two engines and the stand-in itself.

## 2026-12-23 · Signing in with a wallet, and signing out, in test builds

Built with `test-sign-in`, the engine also serves `account.sign_in_begin`, `sign_in_finish` and `sign_in_cancel` for the method `wallet`, and `account.sign_out`. An ordinary build answers `unknown_method` to all four, and the page is not in it.

**The page** is three files in `crates/account/page/`, served by the engine on 127.0.0.1 at a port the system picks. It loads nothing from the network. It lists the wallets in the browser it is opened in, so the window has to open it in the browser that has the person's wallet. The window and the page show the same code.

**The exchange** is version 2 of the one below, for wallets only:

- The page's address has `v=2`, and `show`, the code.
- The wallet signs the identity library's owner message: the version 1 binding message and a last line, `This wallet may add computers`. It makes the wallet the ID's owner, so that it can bring in a new computer later. A wallet bound without that line never can.
- The answer is `{"v":2,"way":"wallet","wallet":"0x…","proof":"0x…"}`. An answer of version 1, or for an email, is refused.
- After a recovery kit's restore the wallet no longer owns the ID, until it signs in again and is bound again. See the limits above for an older kit.

**Waiting.** `sign_in_finish` waits on its own, so the window's connection answers other calls meanwhile. One page answers one finish. If the wait is dropped or cancelled before the wallet is linked, or "Only this device" is turned on meanwhile, the sign-in is stopped and nothing is kept.

**An ID that may be an email account takes no wallet.** `identity/email-login.json` is now written before the sign-in service is asked to take the ID, so a sign-in whose answer got lost can only be finished by email. A refusal, or a failure before anything is sent, undoes it.

**Signing out** forgets `identity/account.json` and nothing else. The ID, its key log and its keys stay, so apps and chats keep working, no recovery kit is asked for, and the same email or wallet signs in again. What this means:

- This computer's key stays in the account. No sign-out entry is written to the key log, and the sign-in service and other computers are not told. That entry would give the computer a new ID, and it is not settled where the apps' data and grants would go.
- Another email or wallet is refused on this computer, since its ID belongs to the first account. To try both ways, use a Capsule folder for each.
- `keep_data: false` is refused with `account_refused`: deleting the data here is not built.

**Tests.** `crates/account/tests/wallet.rs`: in, out and in again by wallet and by email, the refusals, how a page ends. `bin/isonomic-capsule/tests/wallet_sign_in.rs`: the engine's own program, its page and the window's client on one connection, and a restart. The page was also run by hand in a real browser on Linux against the engine, with a stand-in wallet: signed in, turned down and cancelled.

**Not tested:** a real wallet, a Mac, the window.

**Not done yet:** strict sign-in (`account.email_strict` answers `unknown_method`).

## 2026-12-23 · Signing in with an email code, in test builds

The engine serves `account.get`, `account.methods`, `account.email_begin`, `email_verify`, `email_create` and `email_join`, and sends `account_change` on `system.subscribe`. Signing in with a wallet and signing out are above; the other account calls answer `unknown_method`. The sign-in goes through the identity library's email login client. The browser sign-in below is unchanged and not offered: no page is set.

**Builds.** The real service does not exist yet, so an ordinary build has none: the email calls answer `unknown_method`, and it refuses `ISONOMIC_TEST_SIGN_IN_PORT` and logs that. The stand-in's client is only in a build with the `test-sign-in` feature, which must never be on in a build people download. To try it:

1. In the identity library's checkout: `cargo run --release -p email-login-test -- <folder>`. A folder inside the Capsule's, such as `<Capsule>/test-sign-in`, lets the window find the codes. It listens on 127.0.0.1:47620, takes only addresses that end in `.test` and `example.com` ones, and writes each code to `mailbox.txt` in the folder.
2. Here: `cargo build --release -p isonomic-capsule --features test-sign-in`. `ISONOMIC_TEST_SIGN_IN_PORT` names another port.

**A new address** (`email_create`). The person's ID and address stay as they are. One entry in the key log commits the service's managed key and a fresh rotation key. The service has the log before it is written here, so an answer lost on the way is made good by signing in again. So is a lost `account.json`. After a recovery kit brings the ID to a new computer, signing in tells the service, which forgets the account (the kit takes its managed key out) and has it anew.

**An address with an account** (`email_join`). The account's ID becomes the person's, and this computer's device key is added to it. This computer's own unused ID is set aside whole, as a kit restore does, and is put back if the join stops halfway. A computer with an approved app, a chat or a blob is refused, because what it holds belongs to its own ID: sign in before approving an app.

**Staying signed in.** `identity/account.json` counts only while the key log commits the managed key that `identity/email-login.json` names. No path, table key or key store name is made from the account's address or the email address. A sign-in under way is kept in memory only, and an engine that restarts starts it over. No address or code is logged.

While "Only this device" is on, the email calls answer `remote_disabled`.

**Tests.** `crates/account/tests/email.rs`: both ways in, a restart, lost answers, a stopped join, the refusals. `bin/isonomic-capsule/tests/email_sign_in.rs`: the engine's own program, the stand-in and the window's client over their sockets, then a second engine that is still signed in.

**Not tested:** a real sign-in service, the Mac key store, the window.

**Not done yet:**

- Changing or removing the email address. (The notice that a new computer joined is served from 2026-12-25, above.)
- A recovery kit saved before the sign-in still restores the ID, but on another computer that ID can't sign in to its email account: its log and the service's part ways. A kit saved after the sign-in works.
- A recovery kit can't be exported on a computer that joined: the kit belongs to the computer that made the account.

## 2026-12-23 · Sign-in through the browser, against a stand-in page

A new crate, `crates/account`, and one entry kind more in the person's key log (`crates/identity/src/person/wallet.rs`).

**The calls** (`account::Accounts`), for the wire to serve once it has them:

- `begin`: starts a sign-in and gives the page to open in the browser and when it stops waiting (ten minutes). The window opens it. A sign-in still waiting is replaced. Refused when already signed in, or with no page set.
- `cancel`: stops the one waiting for the browser.
- `progress`: idle, waiting, finishing, or failed with words to show.
- `account`: the account's address, the wallet's address, the way in, the email address if any, and when. The two addresses are separate fields: they are the same today and need not stay so.

An account is the person's. Nothing here names or counts workspaces, so an account can hold several.

**The exchange with the page, version 1.** Replaced by version 2, above. This is the engine's side of it.

1. The engine opens its loopback page on 127.0.0.1 at a port the system picks and gives the page's address with four parameters: `v` (`1`), `id` (this computer's Isonomic ID, `did:iso:…`), `return` (`http://127.0.0.1:<port>/callback`) and `state` (32 random bytes).
2. The page signs the person in and has the wallet sign, as a personal message, the identity library's version 1 binding message: `Isonomic ID binding v1`, a newline, and `id`. It should refuse a `return` that is not `http://127.0.0.1:<port>/callback`, and show the person that they are signing in a computer: a link sent by someone else carries that person's ID.
3. The page sends the browser to `return` with `state` as given and `code`, this JSON as text, percent-encoded: `{"v":1,"way":"email","wallet":"0x…","proof":"0x…","email":"name@example.com"}`. `way` is `email` or `wallet`; `wallet` is 20 bytes and `proof` the 65-byte signature, both in hexadecimal; `email` is required for `email`. The whole request must stay under 8 KB. If the person turns it down, `state` and `error` instead.
4. The engine checks the signature against its own ID, links the wallet, writes `identity/account.json`, and only then answers the browser with "You're signed in" or "The sign-in did not finish".

A return with another `state` is answered and ignored. The signature must be the wallet key's own (65 bytes, recovered to the address); one that only a contract can check is refused. The email address and the way in are the page's word: they are shown, and decide nothing.

**The key log.** Linking adds one entry that binds the wallet, signed by this computer's rotation key, which is then spent and deleted. The entry commits a fresh one and leaves the recovery kit's commitment as it was, so a saved kit still restores the ID. An ID linked to one wallet refuses another, and a kit's restore no longer sets such an ID aside as unused (`KitError::Linked`). Restoring an older kit where the Capsule still keeps the longer log goes on from that log instead of forking it. A kit saved before the sign-in holds the log without the wallet: after restoring from it on a new computer the person signs in again. A stop between the log and `account.json` leaves the wallet linked and the person signed out; signing in again adds nothing to the log.

**Tests.** `crates/account/tests/sign_in.rs`: both ways in, over HTTP on 127.0.0.1, then an engine started again on the same Capsule without its key store; a signature for another ID or by another wallet; a guessed state, a refusal, a replaced and a cancelled sign-in; a damaged or false `account.json`; an account that can't be written. `crates/identity/tests/wallet.rs`: the keys each entry spends and commits, a stopped attempt, a missing key.

**Not tested:** the real page and the real sign-in service, which do not exist yet; a browser; the Mac key store, since every test uses the in-memory one.

**Not done yet:**

- The wire: the window cannot reach this sign-in. It needs the page's address in the engine's configuration.
- A second computer. A wallet that already has an account on another computer is linked to this computer's own ID, and the engine cannot tell. Bringing it into the same account needs the identity library's join rule for a wallet's signature, which has not landed at `ID_REF` or on its main branch.
- Asking for a new recovery kit after a sign-in. The saved kit still restores the ID, without the wallet, and its status still says it is saved.
- Signing out, and recording the account on the chain.
