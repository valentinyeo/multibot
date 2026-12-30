---- MODULE PromptQueue ----
EXTENDS Naturals, Sequences, FiniteSets

CONSTANT MaxMsgs

VARIABLES
  slot,           \* "idle", "starting", "running", "stopping"
  activeMsg,      \* 0 when idle, else 1..MaxMsgs
  delivered,      \* ActiveProcess.prompt_delivered
  deferredSteer,  \* ProcessState.deferred_steers contains session
  queue,          \* ProcessState.queues (FIFO sequence of 1..MaxMsgs)
  nextMsg,        \* Next message id to accept (1..MaxMsgs+1)
  completed,      \* Messages delivered to the agent
  dropped,        \* Messages stopped before delivery (must stay empty)
  retried,        \* Messages already resent on a fresh agy acp (QueuedPrompt.acp_retried)
  retiring        \* ProcessManager.retiring of the hub that owns the session

vars == <<slot, activeMsg, delivered, deferredSteer, queue, nextMsg, completed, dropped, retried, retiring>>

Range(s) == { s[i] : i \in 1..Len(s) }

Init ==
  /\ slot = "idle"
  /\ activeMsg = 0
  /\ delivered = FALSE
  /\ deferredSteer = FALSE
  /\ queue = <<>>
  /\ nextMsg = 1
  /\ completed = {}
  /\ dropped = {}
  /\ retried = {}
  /\ retiring = FALSE

\* Client sends a normal prompt while idle: prepare_dispatch -> starting.
SendWhileIdle ==
  /\ nextMsg <= MaxMsgs
  /\ slot = "idle"
  /\ ~retiring
  /\ slot' = "starting"
  /\ activeMsg' = nextMsg
  /\ delivered' = FALSE
  /\ deferredSteer' = FALSE
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<queue, completed, dropped, retried, retiring>>

\* Client sends a normal prompt while busy: enqueue at back of durable queue.
QueueWhileBusy ==
  /\ nextMsg <= MaxMsgs
  /\ slot # "idle"
  /\ queue' = Append(queue, nextMsg)
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<slot, activeMsg, delivered, deferredSteer, completed, dropped, retried, retiring>>

\* Client hits Force Send while active: enqueue prompt and either stop now (if delivered)
\* or arm DeferredSteer (if not yet delivered).
ForceSend ==
  /\ nextMsg <= MaxMsgs
  /\ slot \in {"starting", "running"}
  /\ queue' = Append(queue, nextMsg)
  /\ nextMsg' = nextMsg + 1
  /\ IF delivered
     THEN /\ slot' = "stopping"
          /\ deferredSteer' = FALSE
          /\ completed' = completed \cup {activeMsg}
          /\ UNCHANGED <<activeMsg, delivered, dropped>>
     ELSE /\ deferredSteer' = TRUE
          /\ UNCHANGED <<slot, activeMsg, delivered, completed, dropped>>
  /\ UNCHANGED <<retried, retiring>>

\* Force Send arrives while an earlier turn is already stopping: just append to queue.
ForceSendWhileStopping ==
  /\ nextMsg <= MaxMsgs
  /\ slot = "stopping"
  /\ queue' = Append(queue, nextMsg)
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<slot, activeMsg, delivered, deferredSteer, completed, dropped, retried, retiring>>

\* promote_child moves slot from starting to running.
PromoteChild ==
  /\ slot = "starting"
  /\ slot' = "running"
  /\ UNCHANGED <<activeMsg, delivered, deferredSteer, queue, nextMsg, completed, dropped, retried, retiring>>

\* prompt_delivered fires once stdin/ACP accepted the prompt; triggers deferred steer if armed.
PromptDelivered ==
  /\ slot = "running"
  /\ ~delivered
  /\ delivered' = TRUE
  /\ IF deferredSteer
     THEN /\ slot' = "stopping"
          /\ deferredSteer' = FALSE
          /\ completed' = completed \cup {activeMsg}
          /\ UNCHANGED <<activeMsg, queue, nextMsg, dropped>>
     ELSE UNCHANGED <<slot, activeMsg, deferredSteer, queue, nextMsg, completed, dropped>>
  /\ UNCHANGED <<retried, retiring>>

\* Active turn exits normally (after delivery). drain_next_queued starts the next queued prompt
\* if any, unless the hub is retiring.
FinishTurn ==
  /\ slot = "running"
  /\ delivered
  /\ completed' = completed \cup {activeMsg}
  /\ deferredSteer' = FALSE
  /\ IF Len(queue) > 0 /\ ~retiring
     THEN /\ slot' = "starting"
          /\ activeMsg' = Head(queue)
          /\ queue' = Tail(queue)
          /\ delivered' = FALSE
     ELSE /\ slot' = "idle"
          /\ activeMsg' = 0
          /\ queue' = queue
          /\ delivered' = FALSE
  /\ UNCHANGED <<nextMsg, dropped, retried, retiring>>

\* A stale agy acp took the prompt but never answered it: requeue_for_fresh_host puts that prompt
\* back at the front and drops the host, then drain_next_queued starts it on a fresh one. Once per
\* message. A retiring hub leaves it saved for the next hub.
RelaunchStaleHost ==
  /\ slot = "running"
  /\ delivered
  /\ activeMsg \notin retried
  /\ retried' = retried \cup {activeMsg}
  /\ delivered' = FALSE
  /\ IF ~retiring
     THEN /\ slot' = "starting"
          /\ UNCHANGED <<activeMsg, queue>>
     ELSE /\ slot' = "idle"
          /\ activeMsg' = 0
          /\ queue' = <<activeMsg>> \o queue
  /\ UNCHANGED <<deferredSteer, nextMsg, completed, dropped, retiring>>

\* Stopped turn finishes exiting. drain_next_queued starts the next queued prompt if any, unless
\* the hub is retiring.
StoppingExits ==
  /\ slot = "stopping"
  /\ deferredSteer' = FALSE
  /\ IF Len(queue) > 0 /\ ~retiring
     THEN /\ slot' = "starting"
          /\ activeMsg' = Head(queue)
          /\ queue' = Tail(queue)
          /\ delivered' = FALSE
     ELSE /\ slot' = "idle"
          /\ activeMsg' = 0
          /\ queue' = queue
          /\ delivered' = FALSE
  /\ UNCHANGED <<nextMsg, completed, dropped, retried, retiring>>

\* A client with a newer binary connected: begin_retiring. It never clears on the same hub.
BeginRetiring ==
  /\ ~retiring
  /\ retiring' = TRUE
  /\ UNCHANGED <<slot, activeMsg, delivered, deferredSteer, queue, nextMsg, completed, dropped, retried>>

\* submit_prompt_scoped or force_prompt on an idle session of a retiring hub: only save it.
SendWhileRetiring ==
  /\ nextMsg <= MaxMsgs
  /\ slot = "idle"
  /\ retiring
  /\ queue' = Append(queue, nextMsg)
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<slot, activeMsg, delivered, deferredSteer, completed, dropped, retried, retiring>>

\* The hub exits once has_active_turns is false, whatever still waits. The next hub reads the
\* saved queue (load_all) and starts its first prompt (resume_persisted_queues).
HubReplaced ==
  /\ retiring
  /\ slot = "idle"
  /\ retiring' = FALSE
  /\ IF Len(queue) > 0
     THEN /\ slot' = "starting"
          /\ activeMsg' = Head(queue)
          /\ queue' = Tail(queue)
     ELSE UNCHANGED <<slot, activeMsg, queue>>
  /\ UNCHANGED <<delivered, deferredSteer, nextMsg, completed, dropped, retried>>

\* Terminal stuttering step once all MaxMsgs are delivered and session is idle.
Done ==
  /\ nextMsg > MaxMsgs
  /\ slot = "idle"
  /\ queue = <<>>
  /\ UNCHANGED vars

Next ==
  \/ SendWhileIdle
  \/ QueueWhileBusy
  \/ ForceSend
  \/ ForceSendWhileStopping
  \/ PromoteChild
  \/ PromptDelivered
  \/ FinishTurn
  \/ RelaunchStaleHost
  \/ StoppingExits
  \/ BeginRetiring
  \/ SendWhileRetiring
  \/ HubReplaced
  \/ Done

Spec == Init /\ [][Next]_vars

NoDroppedBeforeDelivery == dropped = {}

NoMessageVanished ==
  \A m \in 1..(nextMsg - 1) :
    (activeMsg = m) \/ (m \in Range(queue)) \/ (m \in completed)

NoStrandedQueue ==
  (slot = "idle" /\ ~retiring) => (queue = <<>>)

NoOrphanDeferredSteer ==
  deferredSteer => (slot \in {"starting", "running"} /\ ~delivered /\ Len(queue) > 0)

\* While a hub retires, the turn it runs can only end. HubReplaced clears `retiring` in the same
\* step that starts the next turn, so that start belongs to the new hub.
NoNewTurnWhileRetiring ==
  [][(retiring /\ retiring') => (activeMsg' \in {activeMsg, 0})]_vars

====
