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
  dropped         \* Messages stopped before delivery (must stay empty)

vars == <<slot, activeMsg, delivered, deferredSteer, queue, nextMsg, completed, dropped>>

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

\* Client sends a normal prompt while idle: prepare_dispatch -> starting.
SendWhileIdle ==
  /\ nextMsg <= MaxMsgs
  /\ slot = "idle"
  /\ slot' = "starting"
  /\ activeMsg' = nextMsg
  /\ delivered' = FALSE
  /\ deferredSteer' = FALSE
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<queue, completed, dropped>>

\* Client sends a normal prompt while busy: enqueue at back of durable queue.
QueueWhileBusy ==
  /\ nextMsg <= MaxMsgs
  /\ slot # "idle"
  /\ queue' = Append(queue, nextMsg)
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<slot, activeMsg, delivered, deferredSteer, completed, dropped>>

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

\* Force Send arrives while an earlier turn is already stopping: just append to queue.
ForceSendWhileStopping ==
  /\ nextMsg <= MaxMsgs
  /\ slot = "stopping"
  /\ queue' = Append(queue, nextMsg)
  /\ nextMsg' = nextMsg + 1
  /\ UNCHANGED <<slot, activeMsg, delivered, deferredSteer, completed, dropped>>

\* promote_child moves slot from starting to running.
PromoteChild ==
  /\ slot = "starting"
  /\ slot' = "running"
  /\ UNCHANGED <<activeMsg, delivered, deferredSteer, queue, nextMsg, completed, dropped>>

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

\* Active turn exits normally (after delivery) and drains the next queued prompt if any.
FinishTurn ==
  /\ slot = "running"
  /\ delivered
  /\ completed' = completed \cup {activeMsg}
  /\ deferredSteer' = FALSE
  /\ IF Len(queue) > 0
     THEN /\ slot' = "starting"
          /\ activeMsg' = Head(queue)
          /\ queue' = Tail(queue)
          /\ delivered' = FALSE
     ELSE /\ slot' = "idle"
          /\ activeMsg' = 0
          /\ queue' = <<>>
          /\ delivered' = FALSE
  /\ UNCHANGED <<nextMsg, dropped>>

\* Stopped turn finishes exiting and drains the next queued prompt if any.
StoppingExits ==
  /\ slot = "stopping"
  /\ deferredSteer' = FALSE
  /\ IF Len(queue) > 0
     THEN /\ slot' = "starting"
          /\ activeMsg' = Head(queue)
          /\ queue' = Tail(queue)
          /\ delivered' = FALSE
     ELSE /\ slot' = "idle"
          /\ activeMsg' = 0
          /\ queue' = <<>>
          /\ delivered' = FALSE
  /\ UNCHANGED <<nextMsg, completed, dropped>>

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
  \/ StoppingExits
  \/ Done

Spec == Init /\ [][Next]_vars

NoDroppedBeforeDelivery == dropped = {}

NoMessageVanished ==
  \A m \in 1..(nextMsg - 1) :
    (activeMsg = m) \/ (m \in Range(queue)) \/ (m \in completed)

NoStrandedQueue ==
  (slot = "idle") => (queue = <<>>)

NoOrphanDeferredSteer ==
  deferredSteer => (slot \in {"starting", "running"} /\ ~delivered /\ Len(queue) > 0)

====
