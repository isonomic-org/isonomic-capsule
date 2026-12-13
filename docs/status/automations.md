# Automations: status

Newest first.

## 2026-12-13 · Local automations v0: schedules on the registry, one step type

A new crate, `crates/automations`, and two tables in `registry.db` (schema step 8). No engine or service is imported: the scheduler is one task in the engine, and its store is the registry.

**What an automation is** (`automations::Spec`, kept as JSON):

- a name;
- a trigger (`Trigger`): a five-field cron expression read in a named time zone (`Cron { expr, zone }`), a fixed interval counted from a start time (`Interval { every_secs, from }`, 60 s to a year), one time (`Once { at }`, after which the automation turns itself off), or only "Run now" (`Manual`). `trigger::presets` gives hourly, daily, weekdays and weekly as cron;
- what to do with fires missed while the computer slept or the engine was not running (`MissedRuns`): `latest` (the default: one catch-up run for the newest missed fire, no older than 7 days, and the rest recorded as one skipped row with their count) or `none` (all recorded as skipped);
- its one step, an agent run (`AgentRun`): a preset of the automation's app, an optional model, the instructions, and a time limit (10 s to a day, 15 min by default). `{{scheduled_for}}`, `{{started_at}}` and `{{cause}}` are filled in for each run, so the instructions can say what to do with a run that comes late.

**Cron.** Minute, hour, day of the month, month, day of the week; `*`, numbers and names, ranges, steps and lists; 0 and 7 are Sunday; `@hourly`, `@daily`, `@weekly`, `@monthly`, `@yearly`. When both day fields are restricted a day matches either, as in the classic cron. Local times are read with the time zone database built into the engine, never the system's, so a schedule fires at the same times on every computer and in every test. A local time the clocks skip fires at the first minute that exists; one that happens twice fires once, the first time. An expression with no fire in five years (the 30th of February) is refused.

**The look at the schedules** (`Automations::tick`, `plan::plan`). Each automation keeps how far its schedule has been looked at. A look takes the fires since then: the newest runs if it is at most 2 minutes late, otherwise it is a missed fire and the rule above decides. Sleep needs no signal of its own: after a wake the clock has moved on and the next look finds the fires in between. A clock set back never fires a time again: the mark only moves forward, and each fire has one row (`UNIQUE (automation, fire)`). The loop (`Automations::serve`) looks at each fire and at least every 30 s (`Limits::most_between_looks`, `wait_for`), and at once after a change. A one-time automation whose time went by unlooked at (in a pause, or more than 7 days before the engine ran again) is recorded as missed and turned off. One automation's failed write is logged and the look goes on to the others.

**Runs.** Never two runs of one automation: a fire while one is queued or running is recorded as skipped (`overlap`). At most two runs at once across every app (`Limits`); others wait, queued. Each run is a row in the ledger (`automation_runs`): why it started (`schedule`, `catch_up`, `manual`), the fire it is for, its status (`queued`, `running`, `succeeded`, `failed`, `blocked`, `timed_out`, `cancelled`, `interrupted`, `skipped`), a reason, its session, its start and end, the agent's last reply (up to 16 KB) and the tokens its turn used. The newest 200 rows per automation are kept. Runs an engine left queued or running are marked `interrupted` at the next start and never started again: they may already have acted. "Run now" (`run_now`) works while an automation is off or paused and does not move its schedule. A turned-on automation, an ended pause and a changed schedule count from then: what they were off for is not caught up. Every change is written before it is told (`Automations::subscribe`).

**The agent run** (`AgentStep`). Made through the engine's agents interface as the automation's app would call it (`sessions.create`, `sessions.subscribe`, `sessions.send`), so every check of an app's own call applies: its manifest, the models it may use, the remote-model switch, the engine stopping. The session is the app's, titled with the automation's name, and an ordinary session of the preset's class: the host does not take unattended sessions yet. Nobody is there to answer: an approval the person has not already given for good, or a question the agent puts, stops the turn and ends the run as `blocked`, its session kept so the person can open it. A run past its time limit is stopped the same way and ends `timed_out`. A run for an app no longer set up fails without a session.

**Engine.** The binary opens the service on the registry after the agents host, and its loop's first look waits until the core services' start has settled (`Automations::serve_after`), so a run caught up at the start finds the database and model services up. It stops it first at shutdown: every run in hand is cancelled and written before the host stops. A run started while the service stops is stopped too.

**Tests.** Cron parsing, fire times across daylight-saving changes and year ends, the look's decisions, and the service on a manual clock with a stand-in runner (missed fires, overlap, the limit, once, pause, restart, the order of write and notice); the agent step over a stand-in agents interface (approval, question, time limit, cancel, refusals); and two runs end to end on the engine's agents host with a stand-in model server (`crates/agents/tests/automation_run.rs`). `tests/service_serve.rs` covers the loop's wait, a change waking it at once, the first look waiting for the start, a one-time automation missed in a pause or beyond the look's reach, and a failed write not stopping the look; the binary's `scheduled::tests` covers its first look waiting for the start and its runs written before its stop returns.

**Not done yet:**

- No wire interface: apps and the window cannot reach automations until the SDK has an `automations` interface (list, get, put, remove, enable, pause, run now, runs, and run events). Until then only the engine's own code can create one.
- Unattended sessions: a session class of their own, approvals kept for one automation only, and parking an ask for the person instead of stopping the run all need the harness.
- Triggers beyond time: app events, polling a connection, file changes.
- Retries, a battery rule, keeping the computer awake during a run, and notices on failure.
