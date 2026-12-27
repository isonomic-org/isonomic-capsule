# Account: status

Newest first. Signing in to an Isonomic Account, and the account this computer keeps.

## 2026-12-27 · Signing in with a wallet inside the window: the wire calls

**What changed.** The SDK's calls for a wallet with no browser are served, in ordinary builds too (the sign-in page's calls stay for test builds). `SDK_REF` stays at fe6b95e.

- **`account.wallet_create { email_challenge?, kit_confirmed? }`** makes Isonomic's built-in wallet: the account is this computer's own ID, at its address, answered as kind `isonomic_wallet`, `deployed: false`, `not_anchored` (`paused` while "Only this device" is on). Nothing goes to a chain. With the kit alone it works offline, once `identity.kit_saved` was recorded and the key log still commits to that kit (`IdentityService::kit_confirmed`); before that it is `account_refused`. With an email challenge answered `new`, it finishes as `email_create` does (`Emails::create`), so the sign-in service keeps the account, `account.methods` reads the email with `managed: true`, and the challenge is spent; `remote_disabled` while "Only this device" is on, `service_unreachable` when the service can't be reached or the build has none, `bad_request` for an email that has an account. Neither is `bad_request`; a computer signed in is `account_refused`. An `account_change` with `signed_in` follows. `identity/account.json` keeps the kind (`way: isonomic_wallet`), so `account.get` reads it after a restart (`account/src/own.rs`).
- **`account.wallet_pair_begin / _status / _cancel`** are the phone sign-in's (`Accounts::phone_*`, 2026-12-25) on the wire (`account/src/wire/pairing.rs`). Each state has its step, counted from 1. `phone_status(session, after)` now answers step `after + 1`, waiting for it, or the last state once the pairing has ended; without `after`, the latest now. An unknown or replaced session is `code_expired`, an empty one `bad_request`. `done` carries the wallet's address beside the account. The broker answers a status beside the connection's other calls; a dropped connection drops only the waiting, and the pairing goes on. A cancel makes a waiting status answer `declined`, and is `done` for an ended or unknown pairing, offline too.
- **Rules at begin:** `sign_up` or `join` on a computer that is signed in, or `link` on one that is not, is `account_refused`. Without `ISONOMIC_WALLETCONNECT_PROJECT_ID`, begin is `service_unreachable` (the relay can't be asked), with words that say it is not set up.

**Not yet.** `link`: the identity library at `ID_REF` links a wallet to an email account only as one more key that may not let computers in (`Account::link_wallet`), not as the spec's wallet that brings computers in, and the sign-in service has no call to take the longer key log (`Client::update`). So a `link` pairing ends at once as `refused`, with words that say it isn't supported yet, before anything reaches the relay. A built-in wallet made with the email shows as an email account on a second computer that joins it by the email; one made with the kit alone can't add an email yet (`email_add` takes wallet accounts on a key log). The `wallet` interface (address, balance, sending).

**Tests.** `crates/account/tests/wallet_calls.rs`, through the account calls the broker asks (`Wire`), with the stand-in relay and phone: the built-in wallet with the kit (refused first, offline, kept over a restart, refused when signed in) and with an email (Only this device, kept by the service, an email with an account, no service); a phone sign-up step by step, with a dropped status; `after` past and before the end; cancel offline, ended and unknown; unknown and empty sessions; an unknown purpose; begin's rules, no project ID, Only this device, and `link`. `crates/account/tests/phone.rs` follows steps now. `crates/broker/tests/endpoints.rs`: a pairing's status waits beside other calls and ends with its connection, and an app may not begin one. The SDK's conformance checks cover the malformed calls (`account.checked`). Not tried: a real relay, a real wallet, a Mac, the window.

## 2026-12-27 · A wallet account adds an email

**What changed.** `account.email_add_begin` and `account.email_add_finish` are served (`account/src/email/add.rs`, `identity` `Person::email_add`). They take the same code step as signing in. Once the code is right, the identity library's `Client::add_email` registers the address with the account at the sign-in service, and `identity/added-email.json` keeps it (through a sign-out too, since the account keeps it), so `account.methods` shows it and an `account_change` with `method_changed` follows. The key log does not change. A new computer that signs in with the address finds the wallet account and is told to sign in with that wallet: the code alone lets no computer in, so `managed` stays false (the SDK's text says true; the identity library keeps no key for it). Refused: a computer that isn't signed in, an email account, an account that has an email, a wallet account on a chain (its key log binds no wallet), and an address with an account of its own (the code is spent). A wrong code keeps the challenge; a sign-in's calls can't use it, and signing out ends it. `SDK_REF` moves to cf5ddd2 and `ID_REF` to 4d18aa7. Part of #261.

**Not yet.** The sign-in service gives no way to read the address back, so only the computer that added it shows it; on another computer of the account an add isn't refused, and the service then changes the address. Changing or removing the email, and sending the account's longer key log to the sign-in service after it grows (`Client::update`).

**Tests.** `crates/account/tests/add_email.rs`, Linux only, against the identity library's in-memory sign-in service and a stand-in wallet.

## 2026-12-27 · A computer is told when another joins its wallet account

**What changed.** The look for computers that joined, every 2 minutes and 5 seconds after start, now covers wallet accounts too (`Wire::catch_up`, `account/src/wire/joins.rs`). It reads the account's key log from whoever keeps wallet accounts' logs (`identity::WalletLogs`, the test sign-in service in test builds). A longer log that goes on from the one here, still has this computer in it and is still the wallet's is kept here, so `account.devices` lists the new computer. Each join is told once, as for an email account, with the same `identity/joins-shown.json`. Before this, the first computer stayed at "1 computer" and was never told. Closes #273.

**Not yet.** A wallet account on a chain (`ISONOMIC_TEST_CHAIN`) reads its computers from the chain when asked, so its count grows, but nothing tells the window of a new one. Names and kinds of computers are still not kept.

**Tests.** `crates/account/tests/wallet_second.rs`: told once, nothing while "Only this device" is on, nothing read while the keeper of logs can't be reached, and a join no window heard told at the next look. Linux only, against an in-memory keeper of logs and a stand-in wallet.

## 2026-12-27 · Signing in against a hosted test service, in test builds

A build with `test-sign-in` takes `ISONOMIC_TEST_SIGN_IN_URL` and `ISONOMIC_TEST_SIGN_IN_KEY` in place of the stand-in on this computer, for email and for wallet accounts' key logs. The service must say it is in test mode, or signing in stays off and the log says why. The key is never logged. A URL with `ISONOMIC_TEST_CHAIN`, or without a key, is refused. An ordinary build takes no test service.

**Tests.** `bin/isonomic-capsule/tests/hosted_sign_in.rs`, skipped without the two variables: a new email address signs in with the code from the service's test mail, keeps it over a restart and signs out; a new wallet signs in, keeps it over a restart, and a second Capsule joins its account. Passed on Linux against the hosted test service on 2026-12-27, run from the shared cloud test workflow.

**Not tested:** a Mac, the window, a real wallet.

## 2026-12-25 · A phone wallet by QR code, through WalletConnect (engine side)

**What changed.** The engine can sign a person in with a phone wallet, with no browser: the app side of WalletConnect's Sign protocol, version 2, in the new crate `walletconnect`, and the glue in `account::phone`. Only version 1 is asked: one `personal_sign` of exactly what the page has a wallet sign today, the owner message for a new account or the identity library's join message for a computer joining one. The signature is checked offline and the computer signs in the same way as on the page (`Accounts::sign_in_with`), and the window is told the same way. Then the session is deleted; nothing stays connected.

- **Calls, engine side only** (the SDK has no wire types for them yet): `Accounts::phone_begin(purpose)` with `sign_up`, `join` or `link` gives `{session, uri, expires_at, computer_name, fingerprint}`. `uri` is the `wc:` address to draw as a QR code; it holds the pairing's key, so it is shown and never logged. `phone_status(session)` gives `waiting`, `connected {wallet, wallet_name}`, `signing`, then one of `done {account}`, `declined`, `expired` or `refused {why}`, each in turn, and waits for the next like `sign_in_finish`. An end stays told; an unknown or replaced session is `expired`. `phone_cancel(session)` stops it; one whose signature is being kept finishes unless it is not kept by then. A cancelled or replaced sign-in whose wallet is connected still ends the session, so the wallet is told.
- **Set up** with `ISONOMIC_WALLETCONNECT_PROJECT_ID` (a Reown project ID) and, to use another relay, `ISONOMIC_WALLETCONNECT_RELAY` (default `wss://relay.walletconnect.org`; `ws://` only on 127.0.0.1). Without a project ID, `phone_begin` answers that it is not set up.
- **Refused:** a `join` with a wallet that has no account; `link` (not supported yet); a signature that is not 65 bytes, which is how contract wallets answer (choice C5, "not supported yet"); a signature from another key than the connected wallet's. Nothing starts while "Only this device" is on, and nothing is kept if it is turned on meanwhile. A computer signed in on a test chain is refused, as on the page.
- **Times.** The code lasts 5 minutes; once connected, the wallet has 5 minutes to sign. The join message's own deadline stays 10 minutes. The end is told before the session is ended, and the relay has 10 seconds to take that.
- **On the relay:** a new Ed25519 client key for each pairing; the proposal names "Isonomic Desktop", no required namespaces and `eip155:1` with `personal_sign` as optional. The request names the chain of the account the wallet settled with.

**Not yet.** Typed-data admissions (version 2), wire calls, the QR code itself (Desktop and the UI Kit draw it), an icon in the proposal's metadata.

**Tests.** `crates/walletconnect/tests/vectors.rs` checks keys, key agreement, topics, type 0 and type 1 envelopes and the `did:key` against WalletConnect's published test vectors, copied in with their source. `crates/walletconnect/tests/session.rs` and `crates/account/tests/phone.rs` run through a stand-in relay and a stand-in phone on 127.0.0.1 (feature `stand-in`): signing up, a second computer joining, turned down at either step, expired, replaced and cancelled (also while signing), a relay that never takes the session's end, another key, a contract wallet, an unreachable relay, a wrong or missing project ID, "Only this device". Not tried: a real relay, a real wallet, a Mac.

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

**Not yet.** Wallet accounts (since added, see 2026-12-27). Names and kinds of computers are still not kept.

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

Older entries are in [Account, 23 Dec 2026](account-2026-12-23.md).
