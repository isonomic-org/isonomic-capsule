# Settings: status

Newest first. What the window and each app keep by key (`crates/settings`), and which of the settings the window shows the engine can serve.

## 2026-12-23 · Settings kept by key, and what the window's Settings can count on

**Built** (`crates/settings`), the engine's side of the SDK's `settings` interface:

- **Kept in `registry.db`:** table `settings`, one row per scope and key, with its value as compact JSON (schema step 9, no format change). A scope is the window's own or one app's. The interface's limits hold: a key of 1 to 128 plain bytes, a value of at most 64 KiB and never `null`, 512 keys per scope.
- **`Settings`** has `get`, `list` (in key order), `set`, `remove` and `subscribe`. The engine knows nothing of what a key means.
- **Live:** `subscribe` answers the scope as it is, then every later change to it, whoever made it. A change is published on the registry's writer thread right after its commit, so changes arrive in the order they were stored, none falls between a snapshot and its feed, and one is published even if its caller stopped waiting. The same value again, or removing a key that holds nothing, tells nobody. A subscriber more than 256 changes behind is told it missed some and subscribes again.
- **Tests** (`settings/tests/settings.rs` and unit tests in `rules.rs`): scopes apart, values over a restart, the limits, what a subscriber hears, and a writer racing with subscribers.

The model settings built with it are in [Remote model providers](providers.md) and [Gateway](gateway.md).

### Which settings the engine serves

The engine builds on the SDK at `SDK_REF`, which has none of the calls marked "needs the pin". The SDK's main has them; the engine serves them once `SDK_REF` moves.

- **Served:** works on the wire today.
- **Needs the pin:** the engine's side is built. Moving `SDK_REF` and passing the call through is what is left.
- **Not yet:** the engine cannot do it. The last column says what is missing.

| Page | Setting | State | Call, or what is missing |
|---|---|---|---|
| Every page | A switch or choice the window keeps | needs the pin | `settings.*` |
| General | Which app to open on, the files folder | needs the pin | Kept as any other setting; the window acts on it |
| Models | Installed and available models, sizes, the reason one does not fit | served | `models.catalogue`, `system.profile` |
| Models | Install, progress, cancel, continue after a stop | served | `models.download`, `models.download_cancel` |
| Models | Remove | served | `models.remove` |
| Models | Connect or remove a provider | served | `models.provider_add`, `models.provider_remove`, `models.providers` |
| Models | Test a provider; change its name, address or key | needs the pin | `models.provider_test`, `models.provider_edit` |
| Models | What was sent to a provider | needs the pin | `models.usage`: totals since the start. Per month: not yet, the engine keeps no dates |
| Models | Only this device | needs the pin | `models.remote`, `models.remote_state`. It covers remote models only, not remote tool servers |
| Models | Default model, per task or for chat | not yet | The engine picks the default itself. No SDK call |
| Models | Unload idle models after | not yet | The computer's profile decides. No SDK call |
| Models | Where models are stored | not yet | The folder is fixed inside the Capsule. No SDK call to read or move it |
| Models | Pause a download; a model's state as it changes | not yet | No SDK call or event. A cancelled download continues where it stopped |
| Connectors | List, add, sign in, remove, tools, state as it changes | served | `connections.*` |
| Connectors | Allow, ask or off per tool; sign out; recent calls; try again | not yet | No SDK call. A tool that acts asks first |
| Connectors | The catalogue from the engine | not yet | No SDK call; the window keeps its own copy |
| Memory | List, search, add, edit, forget, reset | needs the pin | `memory.*` over `crates/memory` |
| Memory | The switches, export | not yet | `memory.settings`, `memory.configure` and `memory.export` have no engine side |
| Skills | Everything | not yet | `skills.*` is in the SDK; the engine has no skills store |
| Dictionary | Words | needs the pin | Kept under the window's own key, at most 64 KiB in all |
| Capsule & storage | Sizes by category and app, export, delete all data | not yet | No SDK call |
| Backups | Everything | not yet | No engine side and no SDK call |
| Privacy & permissions | What an app may reach, granting and ending it | served | `permissions.*` |
| Apps | Space used, install date | not yet | No SDK call |
| Account | This computer's identity, the recovery kit | served | `identity.*` |
| Account | Sign-in and the signed-in account | needs the pin | Built against a stand-in page (`crates/account`) |
| Account | Computers, sign-in methods, closing the account | not yet | `account.*` has no engine side for these |
| Devices & sync | Other devices, sync | not yet | The access list is built (`crates/devices`); no transport and no SDK call |
| Engine | Services, their logs, try again, stop | served | `system.*` |
| Appearance, Shortcuts, Notifications, Compute, Advanced, About | Their switches and choices | needs the pin | `settings.*`; the window acts on them |

**Known gaps in what is served,** to be closed next:

- A local tool server that dies while ready stays shown as ready; only its calls fail.
- A remote tool server that could not be reached stays failed until the engine restarts, or the person removes and adds it again.
