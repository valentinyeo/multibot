---
name: prompt-queue-formal
description: "Formally model-check multibotd's per-session prompt queue, Force Send interruption, and DeferredSteer delivery invariants with TLA+ / TLC."
---

# Prompt queue formal verification

Use this before shipping any change to how `multibotd` queues prompts, interrupts a turn for Force Send, defers a steer, drains the queue when a turn ends, or hands the queue to an upgraded hub. It answers one question that unit tests cannot: can a message a user sent disappear, get stranded, or leave a steer waiting on a turn that no longer exists, under any order of those events.

Run it when you touch the files in the coverage record. If you cannot tell whether your change touches them, run it anyway. It takes about a second.

## What is verified

Five promises, in plain English:

- **No prompt is dropped before the agent takes it.** Force Send may stop a turn as soon as it can, but a turn that has not yet taken its prompt is never stopped outright, because stopping it loses that prompt.
- **No accepted message vanishes.** Every message the daemon accepted is either the active message, still in the durable queue, or finished. Consecutive Force Sends and normal turn completions cannot lose one in between.
- **No prompt is stranded.** A session that reads as idle has an empty queue, so nothing sits behind a dead turn. The one exception is a retiring hub: its prompts wait on disk, and the hub that replaces it starts them.
- **A retiring hub starts nothing.** Once a newer binary asks to take over, the turn that is running can only end. New prompts and Force Sends are saved for the next hub.
- **No deferred steer is orphaned.** A `DeferredSteer` only exists while a turn is starting or running, has not taken its prompt yet, and has a queued prompt waiting for it.

If the checker reports a violation, the sequence it prints is a path through these states in the daemon's own words, not a TLA+ puzzle. Read it before touching the code.

## Coverage record

Sync commit: `a6115c5` plus the MBRU-554 change that added `retiring` to the model. Rechecked for MBRU-557, which needed no model change: the process ownership check runs inside `starting`, and its refusal ends the launch like any other failed one. MBRU-605 added `retried` and `RelaunchStaleHost`. Rechecked for MBRU-616, which needed no model change: `unload_idle_agy_acp_hosts` only removes a slot that reads idle with an empty queue, and `idle` in the model says nothing about whether a warm host exists.

This model describes these functions at that point:

- `crates/multibotd/src/process.rs`: `submit_prompt_scoped`, `force_prompt`, `prepare_dispatch`, `promote_child`, `on_process_exit`, `drain_next_queued`, `begin_retiring`, `has_active_turns`, `resume_persisted_queues`
- `crates/multibotd/src/process/agy_acp.rs`: `requeue_for_fresh_host`, `requeue_first`
- `crates/multibotd/src/process/interrupt.rs`: `DeferredSteer`, `defer_steer`, `prompt_delivered`, `take_deferred_steer`, `steer_turn`
- `crates/multibotd/src/process/queue_store.rs`: `save`, `load_all`
- `crates/multibotd/src/hub.rs`: the `pending_replace` exit in `serve`, `start_successor`

The mapping between the model and the code:

| Model variable | Code it stands for |
| --- | --- |
| `slot` | the session's `ActiveSlot` state: idle, starting, running, stopping |
| `activeMsg` | the message id of the prompt the active turn is holding, `0` when idle |
| `delivered` | `ActiveProcess::prompt_delivered()` |
| `deferredSteer` | `ProcessState::deferred_steers` contains this session |
| `queue` | `ProcessState::queues[session]`, a FIFO of waiting prompts |
| `completed` | turns that finished or were stopped after taking their prompt |
| `dropped` | turns stopped before taking their prompt. The model forbids this set from ever filling |
| `retried` | messages whose `QueuedPrompt::acp_retried` was set. Each one gets a single relaunch, so the model stays finite |
| `retiring` | `ProcessManager::is_retiring()` of the hub that owns the session. `HubReplaced` clears it because the next hub starts with `false` |

Move the sync commit forward only after you confirm the model still matches the code at the new commit. If the covered code changed and you cannot re-confirm it, run pstack `/maintain-formal-verification-skill` instead of editing the commit hash.

## Tool and bounds

TLC, from `tla2tools.jar`, on Java 11 or newer. Java 21 is what this box runs.

- `PromptQueue.tla` is the model and `PromptQueue.cfg` is the bound and invariant list, both beside this file.
- `MaxMsgs = 3` bounds the messages one session can accept, which is the smallest bound that still exercises a queue behind a Force Send.
- The config checks four invariants, the action property `NoNewTurnWhileRetiring`, and deadlock freedom, because TLC reports a state with no enabled action as an error unless a stuttering step covers it. `Done` covers the terminal state.
- The full graph is 503 states generated, 232 distinct, depth 23, in about one second with one worker.

Out of scope, and not something a pass here covers:

- Scheduling across several sessions. The model is one session.
- Launch failures, including the refusal in `process/turn_ownership.rs` when another live daemon still runs the chat. The prompt is reported failed to the sender. Unit tests cover that refusal.
- Disk failures, corrupt queue files, and crash recovery. `queue_store::save` and `load_all` are modeled as durable, and a lost write is not tested. A retiring hub refuses a prompt it cannot save; a unit test covers that.
- Whether the replacement process really starts. The model says what holds once it does; `tests/hub_integration.rs` covers the start.
- The ACP handshake timing race beyond `DELIVERY_GRACE`. The model treats delivery as an event, so it cannot catch a turn that never answers at all.
- Prompt text, agent selection, permissions, and the UI.

## How to run

```sh
java -XX:+UseParallelGC -cp "${TLA2TOOLS:-$HOME/.local/share/tla/tla2tools.jar}" tlc2.TLC \
  -workers 1 -metadir /tmp/tlc-prompt-queue \
  -config .claude/skills/prompt-queue-formal/PromptQueue.cfg \
  .claude/skills/prompt-queue-formal/PromptQueue.tla
```

Pass is `Model checking completed. No error has been found.` plus `0 states left on queue`. Anything else is a finding.

Read every result, pass or counterexample, with the pstack `/statechart` skill. On a violation it gives you the shortest path to the broken state in plain words. On a pass it draws how the session moves between states, which is the fastest way to see whether the model still looks like the daemon.

## Mutation proof: the check can fail

A check nobody has seen fail proves nothing. Each promise below was broken on purpose by editing a copy of the model, and each break was caught. The shipped model is unchanged. The state counts above the `RelaunchStaleHost` row date from before that action existed.

| Mutation | What it stands for | Caught by | States |
| --- | --- | --- | --- |
| Remove the `IF delivered` defer check in `ForceSend`, so a turn is stopped even before it took its prompt, and record the active message as dropped | MBRU-386, a Force Send that lost the prompt in flight | `NoDroppedBeforeDelivery`, at `Init -> SendWhileIdle(1) -> ForceSend(2)` | 5 |
| `FinishTurn` goes idle without draining the queue | a queued prompt stranded behind a finished turn | `NoStrandedQueue` | 62 |
| `StoppingExits` leaves `deferredSteer` armed with nothing queued | a steer waiting on a turn that already exited | `NoOrphanDeferredSteer` | 69 |
| `StoppingExits` clears the queue instead of draining it | a queued prompt silently discarded | `NoMessageVanished` | 69 |
| `FinishTurn` ignores `retiring` and drains | MBRU-554, an old hub that kept starting turns for 16 hours | `NoNewTurnWhileRetiring` | 92 |
| `StoppingExits` ignores `retiring` and drains | the same, after a Force Send | `NoNewTurnWhileRetiring` | 95 |
| `SendWhileIdle` ignores `retiring` | a new prompt launched on the old hub | `NoNewTurnWhileRetiring` | 8 |
| `HubReplaced` clears the queue | an upgrade that loses waiting prompts | `NoMessageVanished` | 26 |
| `HubReplaced` does not start the queue | an upgrade that leaves prompts waiting for good | `NoStrandedQueue` | 26 |
| `RelaunchStaleHost` on a retiring hub drops the prompt instead of putting it first in the queue | MBRU-605, a resend lost in a daemon upgrade | `NoMessageVanished` | 85 |

The first row is the one to reproduce when you doubt the model is live. Run TLC on the mutant and it reports `Error: Invariant NoDroppedBeforeDelivery is violated.` with the three-state behavior above.

The model as first written also failed to run: `PromptDelivered`'s deferred branch left `completed` unspecified, and TLC reported `Successor state is not completely specified by action PromptDelivered`. Adding `completed` to that branch's `UNCHANGED` list is what made the first run complete. If you see that error again, a branch is under-specified, and the fix belongs in the model, not in the invariant.

## Editing the model

- Keep the constant names. `statechart` output and this file both refer to `slot`, `delivered`, `deferredSteer`, and `queue`.
- Model one event per code path, and name the code function in a comment above each action.
- A change to an invariant is a change to what the repo promises. State the promise in the commit message, in plain words.
- Re-run the mutation proof for any invariant you add.

## Gotchas

- Do not bump the sync commit because a run passed. It records when a human or agent last confirmed the model describes the code, which is a different claim.
- `-metadir /tmp/tlc-prompt-queue` keeps fingerprint files out of the repo. Without it TLC writes scratch states into the current directory, and a failed run leaves a `PromptQueue_TTrace_*.tla` file next to the model that must not be committed.
- `MaxMsgs = 3` is a bound, not the product limit. A pass says the invariants hold for up to three messages. Raising the bound multiplies the graph; there is no need to.
- A TLC parse error or an under-specified branch is a model bug. A violated invariant is a finding about the design, and it stays a finding until the code or the promise changes.
- `tla2tools.jar` is not in the repo. If the jar is missing, TLC fails with a class-not-found error, which reads like a broken `java` call rather than a missing tool.
