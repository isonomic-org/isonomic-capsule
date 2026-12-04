# Plan: scheduled runs (`crates/agents/src/schedule`)

Status: engine side built (see `docs/status/agents.md`). The window cannot reach it yet: that needs the wire calls below, which change the SDK's wire interface (**needs-master**).

## What it is

A person, or an agent acting for them, schedules a prompt to run later: once at a time, or on a repeating cron rule. Each run is a new conversation of the app that owns the schedule. That conversation is a harness session created from the schedule's preset, with the prompt as its first message. The harness host runs the turn, and the reply lands in the session's log like any other. Schedules and their runs survive a restart.

The engine knows nothing about windows: it keeps schedules, runs them, and says what happened. Showing a run, or a badge for one, is the window's business.

## Parts

| Part | What it does |
| --- | --- |
| `schedule::ScheduleStore` | Two tables in the registry database, beside the session log. `schedules` has one row per schedule: the whole record as JSON, plus `app`, `state` and `next_at` to look up by. `schedule_runs` has one row per run: (schedule, n), its outcome, and the record. |
| `schedule::Schedules` (the book) | Checks a new schedule, keeps it, cancels, lists. It claims due runs and records each run's progress. Each change goes to subscribers after it is written (`Change`), and wakes the scheduler. |
| `schedule::Scheduler` | Sends each due run through the harness host, as the owning app. It sleeps until the next run is due, the book changes, or 30 s pass, whichever comes first. |
| `schedule::tools` | `schedule_prompt`, `scheduled_runs` and `cancel_schedule`: engine tools, offered to sessions whose preset allows them. |
| `schedule::Cron`, `schedule::time` | Five-field cron rules and local dates and times, at an offset from UTC, with no zone database. |

`agents::Parts.schedules` turns it on. `agents::start` offers the tools, seals the host's open turns, then spawns the scheduler. The engine binary keeps the book in `registry_db` and reads times in the locale's zone.

## A schedule

- **Owner:** an app (`AppId`). Runs are that app's conversations, so they are listed, opened and purged with its sessions. An app reaches only its own schedules; another app's is `NotFound`, as if it did not exist. The shell (owner `None`) reaches all of them.
- **Preset and model:** a run's session is created from the schedule's preset, with its model if it names one. A schedule an agent makes takes its own session's preset and model.
- **When:** `At(ms)`, once; or `Cron(rule)`, repeating, in the person's local time. A one-off more than 5 minutes in the past is refused. One a moment ago runs at once, so a time meant as "now" is not refused for being late.
- **Title:** the given one (at most 120 characters), or the prompt's first line cut to about 60. Each run's conversation starts with it.
- **Limits:** a prompt is at most 16 KiB, and an app holds at most 32 active schedules. This bounds an agent that schedules runs which schedule more runs.
- **States:** `active` (it has a `next_at`), `done` (a one-off that ran), `cancelled`. Rows are never deleted. Cancelling twice, or cancelling a finished one-off, is not an error.

## Cron rules

The fields are `minute hour day-of-month month day-of-week`. Each takes `*`, `n`, `a-b`, `*/n`, `a-b/n` and `a/n`, and commas join them. Months and weekdays also take English three-letter names. Weekday 0 and 7 are both Sunday. When both day fields are restricted, a day that matches either one runs, as in the usual cron. `@hourly`, `@daily`/`@midnight`, `@weekly`, `@monthly` and `@yearly`/`@annually` are accepted.

A rule that never comes is refused when it is made, such as `0 0 30 2 *` (30 February). So is any malformed rule, with a sentence that names the field and the allowed range.

## Time and zones

- **The clock is injected** (`harness_core::Clock`): `WallClock` in the engine, `ManualClock` in every test. The scheduler's sleep goes through the injected `Spawner`.
- **Local time comes from the `Offset` trait.** `EngineLocale` implements it with the offset read at start, the same offset the harness uses for "today". A rule's next time is worked out at the offset in force at that moment.
  - **Known limit:** across a change of daylight saving time, a rule runs an hour off until the engine restarts. The engine restarts with the machine. A zone database would remove the limit, and `Offset` is where it would plug in.
- **The 30 s cap on sleep** catches a wall clock that jumps: the computer slept, or its clock was set. `Schedules::wake` makes the scheduler look again at once. The window can call it on wake once the wire exists.

## A run

1. **Claim.** When `next_at <= now`, one transaction moves the schedule on and writes the run as `started`. A one-off becomes `done`. A cron rule's next time is the first one after *now*, so runs missed while the engine was stopped come as **one** run, started late. The run keeps `due_at` and `started_at`, so the lateness shows.
2. **Publish.** Subscribers hear the moved schedule and the started run, only after the commit.
3. **Create.** The session is created as `Caller::app(owner)`, with the schedule's preset, its model and its title as the session title. The run records the session id at once.
4. **Send.** The prompt is sent as the first message (`client_ref` `schedule:<id>:<n>`, in the host's audit records). The run becomes `sent`. The reply arrives in that session.
5. **Fail in words.** If the preset is gone, the session cannot be made, or the send is refused, the run becomes `failed` with a sentence that says why. A repeating schedule stays active.

**At most once.** If an engine stops between claim and send, the next engine fails that run at start ("the engine stopped before this run was sent", or "…while it was being sent; its conversation may hold the prompt" when the session already exists). It never sends the run a second time. A missed prompt is safer than a doubled one when the prompt acts on the person's behalf.

## Agents

| Tool | Input | Effects |
| --- | --- | --- |
| `schedule_prompt` | `prompt`; one of `at` (`YYYY-MM-DD HH:MM`, local; `Z` or `±HH:MM` also read), `in_minutes`, `cron`; optional `title` | `acts_outward` |
| `scheduled_runs` | none | none |
| `cancel_schedule` | `schedule` (id) | none |

- **Making a schedule asks the person first.** It acts for them later, unattended, so under the supervised policy the harness asks for approval before it runs. A preset can pre-approve it with `allow_outward`, as the test preset does. Listing and cancelling touch only the app's own schedules, and cancelling only takes work away.
- **What the agent hears.** The result names the schedule and its next run in the person's words: `Scheduled sch-3 ("Morning brief"). Next run: Monday, 7 December 2026, 08:30 (Europe/Lisbon, UTC+00:00).` A bad call is an error result the model can read and fix.
- **Each run gets the same tools,** under the same policy, because it uses the same preset. A tool that acts outward still asks during the run. The approval then waits in that conversation for the person, like any other.
- **Not offered in Isonomic Chat yet.** The built-in `chat` preset's `tools.allow` list is the harness's, and it does not name these tools. That is a request to isonomic-harness: add `schedule_prompt`, `scheduled_runs` and `cancel_schedule` to `chat.toml`. Until then, an app's own stored preset can offer them.

## The wire (proposal, needs-master)

The window reaches schedules through new `agents` methods. Adding them changes the SDK's wire interface (isonomic-sdk proto), so the shape below is a proposal for the orchestrator to approve. It goes to the SDK as a request. Nothing here is served until the SDK carries the types and `SDK_REF` moves.

| Method | Params | Reply |
| --- | --- | --- |
| `schedules.create` | `preset`, `prompt`, `title?`, `model?`, one of `at` (ms) or `cron`; the shell also names `app` | `schedule` (the record) |
| `schedules.list` | `app?` (shell only) | `schedules` (records, oldest first) |
| `schedules.cancel` | `schedule` | `schedule` |
| `schedules.runs` | `schedule` | `runs` (first first; each names its `session`) |
| `schedules.subscribe` | `app?` (shell only) | a stream of `schedule_changed` and `schedule_run` events |

- **Capability:** the existing `agents` access. `proto::auth` keeps an app to its own schedules, as for sessions.
- **Model checks:** `schedules.create`'s model goes through the same checks as `sessions.create` (manifest first, then the gateway's rule). A stored preset's models are checked as `check_preset_model` does.
- **Errors:** `bad_request` with the book's sentence, `not_found`, and `limit_exceeded` (or `bad_request`) for the 32-schedule limit.
- **Status:** the shell's status subscription could carry `schedule_run` events for a badge. That is also part of the same SDK change.

## Tests

All tests are hermetic: a manual clock, in-memory or temporary SQLite, and the harness's scripted model.

- `schedule/cron_tests.rs`: every field form and shortcut, either-day rules, a leap day years ahead, local offsets, and each refusal's wording.
- `schedule/book_tests.rs`:
  - a one-off claimed once;
  - missed cron runs coalesced into one;
  - refusals, ownership and the per-app limit;
  - persist-then-publish order;
  - a run cut off by a stop failed, never resent.
- `schedule/tool_tests.rs`: the tools' input forms, their readable errors, staying within the app, and the declared effects.
- `tests/scheduled_runs.rs`, through `agents::start`:
  - a due run becomes a new titled conversation holding the prompt and the reply;
  - a missing preset fails in words while the rule goes on;
  - a schedule outlives its engine (a dropped runtime), and its missed run comes at the next start;
  - an agent's `schedule_prompt` call later runs on the agent's preset.
