------------------------------- MODULE Wake ---------------------------------
(***************************************************************************)
(* Waking an identity for a mention (ADR-0045, increment 4): every unread  *)
(* mention of an identity whose wake is on is answered once, by a threaded *)
(* reply, whichever identity it is (the chief's chat lane, a project       *)
(* agent's headless harness), however a harness crashes and however two    *)
(* agents mention each other.                                              *)
(*                                                                         *)
(* A wake is one record per mention: claimed by a numbered attempt, then  *)
(* replied, skipped or failed. An attempt that ends without a reply says   *)
(* so at once (`Fail`): a cause a retry may change puts the mention back   *)
(* to be taken again after a backoff ("retrying"), the last attempt gives  *)
(* up, any other cause ends the wake ("failed"). The reply and the record  *)
(* are one step. A claim                                                  *)
(* lapses with the clock and a later attempt may take it; a process of an  *)
(* older attempt may still try to reply and is refused. Marking a mention  *)
(* read is the reader's and never touches the record. The one wake step    *)
(* that reads is the reply, which marks its own mention read.              *)
(*                                                                         *)
(* One identity answers a mention once (ADR-0055 section 5). The identity  *)
(* may have a live session (`live`, the environment's, free to flip): a    *)
(* wake never starts, retakes or reclaims for an identity while it is      *)
(* live, a live session answers (`answered`) only a mention it still sees  *)
(* unread, and a wake reply for a mention the identity answered since is   *)
(* refused and ends the wake as skipped.                                   *)
(*                                                                         *)
(* `Variant` selects a deliberately broken copy of one rule; check.sh      *)
(* shows each is caught by its one check.                                  *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    ThreadCap,  \* wakes one thread may start in the window
    AgentCap,   \* wakes one identity may start in the window
    MaxA,       \* attempts at one mention
    LiveOn,     \* the identity may have live sessions (Wake.cfg: no; WakeLive.cfg: yes, with one attempt)
    Variant

\* Four mentions. Mentions 1 and 2 are in one thread and addressed to two different identities,
\* so each can answer the other's; mentions 3 and 4 are in another thread, to identity 1, and
\* mention 3 is that identity's own post. Identity 1 has mentions in two threads, so its limit
\* is reached across threads.
Ms == 1..4
Thread == [m \in Ms |-> IF m >= 3 THEN 2 ELSE 1]
Target == [m \in Ms |-> IF m = 2 THEN 2 ELSE 1]
Own == {3}
\* Only identity 1 ever has a live session. The other identity shows nothing more, and the state
\* space stays small enough to check in full. The live rules are checked with one attempt
\* (WakeLive.cfg); retries are checked without live sessions (Wake.cfg).
LiveG == 1

Targets == {Target[m] : m \in Ms}
Threads == {Thread[m] : m \in Ms}

VARIABLES
    ws,         \* mention -> "none" | "claimed" | "retrying" | "failed" | "replied" | "skipped"
    att,        \* mention -> the current attempt number, 0 before the first
    lapsed,     \* mention -> the claim has lapsed
    posted,     \* mention -> the attempts that posted a reply in its thread
    rd,         \* mention -> "unread" | "read" (the reader's)
    why,        \* mention -> why it was closed: "none" | "own" | "limit" | "gaveup" | "failed"
    backoff,    \* mention -> a retrying wake is still waiting out its backoff
    ff,         \* mention -> the attempt that last ended without a reply, 0 if none
    noted,      \* mention -> a note says why it was closed without a reply
    fly,        \* the processes that may still reply: a set of <<mention, attempt>>
    live,       \* identity -> it has a live session now (the environment's, free to flip)
    answered,   \* mention -> its identity's own session posted an answer
    act         \* the last action, so a property can say who may change what

vars == <<ws, att, lapsed, posted, rd, why, noted, fly, act, backoff, ff, live, answered>>

\* The machine of a wake in the code (`wake::next`), as <<from, event, to>>.
Edges == {
    <<"claimed", "reclaim", "claimed">>,
    <<"claimed", "reply", "replied">>,
    <<"claimed", "skip", "skipped">>,
    <<"claimed", "fail", "retrying">>,
    <<"claimed", "fail", "failed">>,
    <<"claimed", "fail", "skipped">>,
    <<"retrying", "reclaim", "claimed">>
}

Init ==
    /\ ws = [m \in Ms |-> "none"]
    /\ att = [m \in Ms |-> 0]
    /\ lapsed = [m \in Ms |-> FALSE]
    /\ posted = [m \in Ms |-> {}]
    /\ rd = [m \in Ms |-> "unread"]
    /\ why = [m \in Ms |-> "none"]
    /\ backoff = [m \in Ms |-> FALSE]
    /\ ff = [m \in Ms |-> 0]
    /\ noted = [m \in Ms |-> FALSE]
    /\ fly = {}
    /\ live = [g \in Targets |-> FALSE]
    /\ answered = [m \in Ms |-> FALSE]
    /\ act = "init"

Started(S) == Cardinality({m \in S : ws[m] \in {"claimed", "retrying", "replied", "failed"}})
ThreadFull(m) == Started({x \in Ms : Thread[x] = Thread[m]}) >= ThreadCap
AgentFull(m) == Started({x \in Ms : Target[x] = Target[m]}) >= AgentCap
Refused(m) ==
    \/ (ThreadFull(m) /\ Variant # "claim_ignores_thread_limit")
    \/ (AgentFull(m) /\ Variant # "claim_ignores_agent_limit")

\* No wake starts, reclaims or retakes for an identity with a live session (the tick checks before
\* it asks the board for a mention). The broken copies ignore it.
NotLive(m) == ~live[Target[m]] \/ Variant \in {"claim_ignores_live", "wake_ignores_live"}

\* The first attempt takes a mention that is not the identity's own post and is within the limits.
Claim(m) ==
    /\ ws[m] = "none"
    /\ (m \notin Own \/ Variant = "claim_own_post")
    /\ ~Refused(m)
    /\ NotLive(m)
    /\ (~answered[m] \/ Variant = "claim_answered")
    /\ ws' = [ws EXCEPT ![m] = "claimed"]
    /\ att' = [att EXCEPT ![m] = 1]
    /\ fly' = fly \cup {<<m, 1>>}
    /\ rd' = IF Variant = "claim_marks_read" THEN [rd EXCEPT ![m] = "read"] ELSE rd
    /\ act' = "claim"
    /\ UNCHANGED <<lapsed, posted, why, noted, backoff, ff, live, answered>>

\* Closed without a reply at birth: its own post, or already answered by its own session, or over a
\* limit; with a note unless it is its own post or already answered.
SkipBirth(m) ==
    /\ ws[m] = "none"
    /\ (m \in Own \/ answered[m] \/ Refused(m))
    /\ ws' = [ws EXCEPT ![m] = "skipped"]
    /\ why' = [why EXCEPT ![m] = IF m \in Own THEN "own" ELSE IF answered[m] THEN "live" ELSE "limit"]
    /\ noted' = [noted EXCEPT ![m] = IF m \in Own \/ answered[m] \/ Variant = "skip_without_note" THEN FALSE ELSE TRUE]
    /\ act' = "skip_birth"
    /\ UNCHANGED <<att, lapsed, posted, rd, fly, backoff, ff, live, answered>>

\* Time passes: the claim lapses.
Lapse(m) ==
    /\ ws[m] = "claimed" /\ ~lapsed[m]
    /\ lapsed' = [lapsed EXCEPT ![m] = TRUE]
    /\ act' = "lapse"
    /\ UNCHANGED <<ws, att, posted, rd, why, noted, fly, backoff, ff, live, answered>>

\* A later attempt takes a claim that has lapsed; the broken copy takes a live one.
Reclaim(m) ==
    /\ ws[m] = "claimed" /\ att[m] < MaxA
    /\ (lapsed[m] \/ Variant = "reclaim_before_lapse")
    /\ NotLive(m)
    /\ att' = [att EXCEPT ![m] = @ + 1]
    /\ lapsed' = [lapsed EXCEPT ![m] = FALSE]
    /\ fly' = fly \cup {<<m, att[m] + 1>>}
    /\ act' = "reclaim"
    /\ UNCHANGED <<ws, posted, rd, why, noted, backoff, ff, live, answered>>

\* After the last attempt a lapsed claim is closed, with a note saying so.
GiveUp(m) ==
    /\ ws[m] = "claimed" /\ lapsed[m]
    /\ (att[m] = MaxA \/ Variant = "giveup_early")
    /\ ws' = [ws EXCEPT ![m] = "skipped"]
    /\ why' = [why EXCEPT ![m] = "gaveup"]
    /\ noted' = [noted EXCEPT ![m] = Variant # "skip_without_note"]
    /\ act' = "giveup"
    /\ UNCHANGED <<att, lapsed, posted, rd, fly, backoff, ff, live, answered>>

\* A process quotes its attempt and replies. The record and the reply are one step; the broken copy
\* posts without recording it, or lets a reply through that marks the mention read.
Reply(m, a) ==
    /\ <<m, a>> \in fly
    /\ ws[m] = "claimed" /\ (att[m] = a \/ Variant = "reply_ignores_attempt")
    /\ (~answered[m] \/ Variant \in {"reply_ignores_answered", "wake_ignores_live"})
    /\ posted' = [posted EXCEPT ![m] = @ \cup {a}]
    /\ ws' = IF Variant = "reply_not_recorded" THEN ws ELSE [ws EXCEPT ![m] = "replied"]
    /\ rd' = IF Variant = "reply_leaves_unread" THEN rd ELSE [rd EXCEPT ![m] = "read"]
    /\ fly' = fly \ {<<m, a>>}
    /\ act' = "reply"
    /\ UNCHANGED <<att, lapsed, why, noted, backoff, ff, live, answered>>

\* The reply of the attempt that holds the claim finds the identity's own session already answered:
\* it posts nothing and ends the wake skipped, in the same step. Nothing is lost, so no note.
ReplyLive(m, a) ==
    /\ <<m, a>> \in fly
    /\ ws[m] = "claimed" /\ att[m] = a /\ answered[m]
    /\ ws' = [ws EXCEPT ![m] = "skipped"]
    /\ why' = [why EXCEPT ![m] = "live"]
    /\ fly' = fly \ {<<m, a>>}
    /\ act' = "reply_live"
    /\ UNCHANGED <<att, lapsed, posted, rd, noted, backoff, ff, live, answered>>

\* An attempt ends without a reply and says why. A cause a retry may change puts the mention back
\* for a later attempt, after a backoff, until the last attempt, which gives up; any other cause
\* ends the wake. A reply to the thread's note is the same step. The broken copies let an attempt
\* that was taken over end the newer claim, retry past the last attempt, or end without a note.
Fail(m, a, retryable) ==
    /\ <<m, a>> \in fly
    /\ ws[m] = "claimed" /\ (att[m] = a \/ Variant = "fail_ignores_attempt")
    /\ ff' = [ff EXCEPT ![m] = a]
    /\ fly' = fly \ {<<m, a>>}
    /\ act' = "fail"
    /\ IF retryable /\ (a < MaxA \/ Variant = "fail_retries_forever")
         THEN /\ ws' = [ws EXCEPT ![m] = "retrying"]
              /\ backoff' = [backoff EXCEPT ![m] = TRUE]
              /\ UNCHANGED <<why, noted>>
         ELSE /\ ws' = [ws EXCEPT ![m] = IF retryable THEN "skipped" ELSE "failed"]
              /\ why' = [why EXCEPT ![m] = IF retryable THEN "gaveup" ELSE "failed"]
              /\ noted' = [noted EXCEPT ![m] = Variant # "fail_without_note"]
              /\ UNCHANGED backoff
    /\ UNCHANGED <<att, lapsed, posted, rd, live, answered>>

\* Time passes: the backoff of a retrying wake is over.
BackoffOver(m) ==
    /\ ws[m] = "retrying" /\ backoff[m]
    /\ backoff' = [backoff EXCEPT ![m] = FALSE]
    /\ act' = "backoff_over"
    /\ UNCHANGED <<ws, att, lapsed, posted, rd, why, noted, fly, ff, live, answered>>

\* A later attempt takes a retrying mention once its backoff is over; the broken copies take it
\* early, or take a wake that failed for good.
Retake(m) ==
    /\ (ws[m] = "retrying" \/ (Variant = "retake_failed" /\ ws[m] = "failed"))
    /\ att[m] < MaxA
    /\ (~backoff[m] \/ Variant = "retry_before_backoff")
    /\ NotLive(m)
    /\ ws' = [ws EXCEPT ![m] = "claimed"]
    /\ att' = [att EXCEPT ![m] = @ + 1]
    /\ lapsed' = [lapsed EXCEPT ![m] = FALSE]
    /\ backoff' = [backoff EXCEPT ![m] = FALSE]
    /\ fly' = fly \cup {<<m, att[m] + 1>>}
    /\ act' = "retake"
    /\ UNCHANGED <<posted, rd, why, noted, ff, live, answered>>

\* A process dies: it will never reply.
Crash(p) ==
    /\ p \in fly
    /\ fly' = fly \ {p}
    /\ act' = "crash"
    /\ UNCHANGED <<ws, att, lapsed, posted, rd, why, noted, backoff, ff, live, answered>>

\* The reader marks its mention read. The broken copy closes the wake with it.
MarkRead(m) ==
    /\ rd[m] = "unread"
    /\ rd' = [rd EXCEPT ![m] = "read"]
    /\ ws' = IF Variant = "mark_read_closes_wake" /\ ws[m] = "claimed"
               THEN [ws EXCEPT ![m] = "skipped"] ELSE ws
    /\ act' = "mark_read"
    /\ UNCHANGED <<att, lapsed, posted, why, noted, fly, backoff, ff, live, answered>>

\* The environment starts or ends a live session of an identity, at any time.
LiveFlip(g) ==
    /\ LiveOn
    /\ live' = [live EXCEPT ![g] = ~@]
    /\ act' = "live_flip"
    /\ UNCHANGED <<ws, att, lapsed, posted, rd, why, noted, fly, backoff, ff, answered>>

\* A live session answers a mention it still sees unread (its mentions hook shows unread ones), and
\* marks it read. A mention a wake reply already read is not shown to it.
LiveAnswer(m) ==
    /\ LiveOn /\ live[Target[m]] /\ rd[m] = "unread" /\ ~answered[m] /\ m \notin Own
    /\ answered' = [answered EXCEPT ![m] = TRUE]
    /\ rd' = [rd EXCEPT ![m] = "read"]
    /\ act' = "live_answer"
    /\ UNCHANGED <<ws, att, lapsed, posted, why, noted, fly, backoff, ff, live>>

End == UNCHANGED vars

Next ==
    \/ \E m \in Ms : Claim(m) \/ SkipBirth(m) \/ Lapse(m) \/ Reclaim(m) \/ GiveUp(m) \/ MarkRead(m)
        \/ BackoffOver(m) \/ Retake(m) \/ LiveAnswer(m)
    \/ LiveFlip(LiveG)
    \/ \E m \in Ms, a \in 1..MaxA : Reply(m, a) \/ ReplyLive(m, a) \/ Fail(m, a, TRUE) \/ Fail(m, a, FALSE)
    \/ \E p \in fly : Crash(p)
    \/ End

Spec == Init /\ [][Next]_vars

Bounded == \A m \in Ms : Cardinality(posted[m]) <= 2

TypeOK ==
    /\ ws \in [Ms -> {"none", "claimed", "retrying", "failed", "replied", "skipped"}]
    /\ ff \in [Ms -> 0..MaxA]
    /\ att \in [Ms -> 0..MaxA]
    /\ posted \in [Ms -> SUBSET (1..MaxA)]
    /\ rd \in [Ms -> {"unread", "read"}]
    /\ why \in [Ms -> {"none", "own", "limit", "gaveup", "failed", "live"}]
    /\ live \in [Targets -> BOOLEAN]
    /\ answered \in [Ms -> BOOLEAN]

\* A mention is answered at most once.
AtMostOneReply == \A m \in Ms : Cardinality(posted[m]) <= 1

\* One identity answers a mention once: not by a wake reply and again by its own session.
AtMostOneAnswer ==
    \A m \in Ms : Cardinality(posted[m]) + (IF answered[m] THEN 1 ELSE 0) <= 1

\* Only the attempt that holds the claim replies: an older one that was taken over is refused.
ReplyByCurrentAttempt == \A m \in Ms : \A a \in posted[m] : a = att[m]

\* A mention that is its own identity's post is never answered.
OwnPostNeverAnswered == \A m \in Own : posted[m] = {}

\* No thread has more wakes started than its limit, so two agents that mention each other stop.
ThreadLimitHolds ==
    \A t \in Threads : Started({m \in Ms : Thread[m] = t}) <= ThreadCap

\* No identity has more wakes started than its limit.
AgentLimitHolds ==
    \A g \in Targets : Started({m \in Ms : Target[m] = g}) <= AgentCap

\* A mention is closed without a reply only for a stated reason, and a reason a person should know
\* has a note in the thread: nothing is lost silently.
NoSilentLoss ==
    \A m \in Ms : ws[m] \in {"skipped", "failed"} =>
        (why[m] # "none" /\ (why[m] \in {"own", "live"} \/ noted[m]))

\* The wake gives up only after its last attempt.
GaveUpAfterAllAttempts == \A m \in Ms : why[m] = "gaveup" => att[m] = MaxA

\* A later attempt takes a claim only once it has lapsed.
ReclaimOnlyLapsed ==
    [][\A m \in Ms : att'[m] # att[m] => lapsed[m] \/ att[m] = 0 \/ ws[m] = "retrying"]_vars

\* Reading is the reader's, except that a wake's reply marks its own mention read (so a live session
\* that starts later does not answer it again); no other wake step changes it.
WakeNeverReads ==
    [][\A m \in Ms : rd'[m] # rd[m] =>
         \/ act' \in {"mark_read", "live_answer"}
         \/ (act' = "reply" /\ ws[m] = "claimed" /\ ws'[m] = "replied")]_vars

\* No wake starts, reclaims or retakes while the identity has a live session.
StartNeedsNoLive ==
    [][\A m \in Ms : (att'[m] # att[m]) => ~live[Target[m]]]_vars

\* A mention its identity already answered is never claimed: the wake closes it without a run.
AnsweredNeverClaimed ==
    [][\A m \in Ms : (ws[m] = "none" /\ ws'[m] = "claimed") => ~answered[m]]_vars

\* And marking read never changes a wake.
ReadNeverWakes ==
    [][act' = "mark_read" => \A m \in Ms : ws'[m] = ws[m] /\ att'[m] = att[m]]_vars

\* A wake that ended without a reply and may be retried always has an attempt left: the last one
\* gives up.
RetryingHasAttemptsLeft == \A m \in Ms : ws[m] = "retrying" => att[m] < MaxA

\* A failed attempt ends the claim of the attempt that holds it, never a newer one.
FailByCurrentAttempt ==
    [][\A m \in Ms : (ws[m] = "claimed" /\ ws'[m] \in {"retrying", "failed"}) => ff'[m] = att[m]]_vars

\* A retrying wake is taken again only after its backoff is over.
RetryOnlyAfterBackoff ==
    [][\A m \in Ms : (ws[m] = "retrying" /\ ws'[m] = "claimed") => ~backoff[m]]_vars

\* Every change of a wake's state is an edge of the machine.
OnlyWakeEdges ==
    [][\A m \in Ms :
         (ws[m] \in {"claimed", "retrying", "failed", "replied", "skipped"} /\ (ws'[m] # ws[m] \/ att'[m] # att[m]))
           => \E ev \in {x[2] : x \in Edges} : <<ws[m], ev, ws'[m]>> \in Edges]_vars

=============================================================================
