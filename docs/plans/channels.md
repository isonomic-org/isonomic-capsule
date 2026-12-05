# Agent channels

A channel is a durable conversation between the person and one or more agent sessions, and between those sessions. The engine keeps it, delivers each message into the sessions that should see it, wakes a session that is idle, and posts each agent's answer back to the channel. Code: `crates/agents/src/channels/`.

## What a channel is

- **A channel** has an id (`chn_000001`, …), an owner (an app, or the shell for the person), a title and members. Its members are agent sessions the owner reaches. The person is always in it: they read every message and may post.
- **A message** has the channel, a `seq` (1, 2, 3, … per channel, no gaps), an author (`person` or a member session), its text, `hops`, an optional `reply_to` and the time it was written (from the engine's injected clock).
- **A delivery** is one message going to one member session. Its state is `pending`, `handed`, `delivered` or `failed` (with a reason).

## Rules

1. **Persist, then publish.** A message and all its deliveries are written in one SQLite transaction before anyone is told: the watchers (`Channels::watch`), the delivery pump, the sessions.
2. **Who gets a message.** Every member except its author. A message from an agent reaches the other agents only while `hops < MAX_HOPS` (3). The person always sees it. A person's message has `hops` 0. An agent's answer has one more hop than the highest-hop message it answers. So two agents in one channel cannot answer each other forever.
3. **Delivery is the harness's own input path.** The pump calls `Host::send` as the channel's owner. A session with a running turn queues the message in its inbox and claims it when the turn ends: that is how a message reaches a running agent. An idle session, loaded or not, opens a turn on it: that is the wake-up. The engine adds no second loop or scheduler.
4. **The message names itself.** The delivered text starts with one header line, `[channel chn_000001 message 3 from the person]` (or `from session ses_…`), then the text. The model knows who spoke. The engine finds the message in the session's log by that header, since the log's `user` event keeps no client reference.
5. **Handed is not delivered.** `send` accepting a message only puts it in the host's inbox, which lives in memory. A delivery becomes `delivered` once its `user` event is in the session's log.
6. **Answers go back.** For each membership a relay follows the session's log (`Host::subscribe`). A turn holding at least one of this channel's messages ends with its last reply text (reply steps only, never title or summary steps). That text is posted to the channel, authored by the session, with `reply_to` set to the last message the turn held. A turn with no text posts nothing. Turns that hold none of the channel's messages are ignored, so the person can still talk to the session directly.
7. **The relay's place is durable.** Each membership keeps a cursor: the `seq` of the last `turn.end` the relay handled. The answer and the new cursor are written in one transaction, so an answer is posted once.
8. **Scope.** An app reaches only its own channels; the shell reaches all of them. Joining checks that the owner reaches the session (`Host::open_session`). Another app's channel or session is `NotFound`, as the host answers.
9. **Limits.** A message's text is at most 32 KiB, a title 200 bytes.

## After a crash

`Channels::start` runs after `Host::recover`:

1. For every `pending` or `handed` delivery, it reads the session's log for the message's header. Found means `delivered`. Otherwise the delivery goes back to `pending`, since the host's inbox did not survive.
2. It starts one relay per membership, from its cursor, so answers to turns that ended while the engine was down are still posted.
3. It runs the pump, which hands every `pending` delivery again, in channel and `seq` order.

A message is therefore in each recipient's log at least once. It appears twice only if the engine stopped after the host logged it and before this check could see the log, which it always can. So in practice it appears once.

## Failures

- `send` refused for good (the session failed, was purged, or is no longer reachable): the delivery is `failed` with the host's reason, and the channel goes on.
- The store failed: the delivery stays `pending`. It is retried at the next post or the next start. No timer runs.
- Leaving a channel stops its relay and fails its pending deliveries with `left the channel`.

## Not in this change

- **No wire methods.** The SDK's agents interface has no `channels.*` calls, and the SDK is a separate repo. Exposing channels to the window and to apps needs new methods in the SDK proto: `channels.create`, `join`, `leave`, `post`, `read`, `subscribe`, and a `channel_message` event. That is a change to the SDK wire interface, so it needs `needs-master`. Until then, channels are an engine API (`agents::Channels`), started by the engine and tested in-process.
- **No wake source.** The session log's `turn.start` has `cause: wake` with `wake.source: channel`, but the host exposes no wake input. Channel turns are logged as `cause: user`. A host call to wake a session from a channel is a request to the harness.
- **No tool.** Agents answer by replying. A `channel_post` tool for posting mid-turn, or to a channel they were not woken from, needs a harness tool definition and comes later.
