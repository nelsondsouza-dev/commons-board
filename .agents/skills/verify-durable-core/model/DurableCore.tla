---------------------------- MODULE DurableCore -------------------------------
(***************************************************************************)
(* The durable core of sage-durable: projects, managers, tasks, the effect *)
(* outbox (claims, leases, attempts) and the signal slot, with the actors  *)
(* that act on them at once: the manager, executors that hold leases, the  *)
(* clock, and a process restart.                                           *)
(*                                                                         *)
(* Code: sage-durable/src/{project,manager,task,effect,signal}.rs (the     *)
(* pure `next` functions; the *Edges tables below are checked against them *)
(* by Rust tests), store/tasks.rs `apply` and `commit` (the one task write *)
(* path), store/effects.rs (`claim_effect`, `finish_effect`, `recover`),   *)
(* store/projects.rs (`project_event`, `ensure_manager`).                  *)
(*                                                                         *)
(* One action is one committed transaction (`Store::command` or           *)
(* `converge`: one BEGIN IMMEDIATE), so it is one indivisible step here.   *)
(* `Variant` selects a deliberately broken copy of one rule; "correct" is  *)
(* the code. check.sh shows that each variant violates the one check      *)
(* named for it.                                                           *)
(*                                                                         *)
(* Abstractions: one project, one signal key per task, a park is one of    *)
(* until / signal / either, time is the Tick and WakeDue actions, a task   *)
(* has at most one open run_step effect (its `gen` numbers them), and an   *)
(* interrupt effect has no attempts.                                       *)
(***************************************************************************)
EXTENDS Integers, FiniteSets, TLC

CONSTANTS Tasks, Workers, Mgrs, Admitters, MaxAttempts, MaxGen, Cap, Variant

TaskStates == {"none", "pending", "running", "sleeping", "waiting",
               "completed", "failed", "aborted"}
LiveStates == {"pending", "running", "sleeping", "waiting"}
Terminal == {"completed", "failed", "aborted"}

(* task.rs `next`, at the level of the status: <<from, event, to>>. *)
TaskEdges == {
    <<"pending", "start", "running">>,
    <<"running", "continue", "running">>,
    <<"running", "sleep", "sleeping">>,
    <<"running", "wait", "waiting">>,
    <<"sleeping", "wake", "pending">>,
    <<"waiting", "children_settled", "pending">>,
    <<"running", "complete", "completed">>,
    <<"pending", "fail", "failed">>, <<"running", "fail", "failed">>,
    <<"sleeping", "fail", "failed">>, <<"waiting", "fail", "failed">>,
    <<"pending", "abort", "aborted">>, <<"running", "abort", "aborted">>,
    <<"sleeping", "abort", "aborted">>, <<"waiting", "abort", "aborted">>
}

(* effect.rs `next`, at the level of the status; `release` goes to exhausted
   at the attempt limit and to pending below it. *)
EffectEdges == {
    <<"pending", "claim", "claimed">>,
    <<"claimed", "finish", "done">>,
    <<"claimed", "release", "pending">>,
    <<"claimed", "release_at_limit", "exhausted">>,
    <<"pending", "cancel", "cancelled">>,
    <<"claimed", "cancel", "cancelled">>
}

(* project.rs and manager.rs `next`: <<from, event, to>>. *)
ProjectEdges == {
    <<"active", "pause", "paused">>,
    <<"paused", "resume", "active">>,
    <<"active", "archive", "archived">>,
    <<"paused", "archive", "archived">>
}
ManagerEdges == {
    <<"active", "release", "released">>,
    <<"active", "stop", "stopped">>
}

(* signal.rs `next`: a slot is absent, held, consumed or expired. *)
SlotEdges == {
    <<"absent", "deliver", "held">>,
    <<"held", "consume", "consumed">>,
    <<"absent", "expire", "expired">>
}

VARIABLES
    proj,        \* project state
    mgr,         \* manager -> none | active | released | stopped
    tst,         \* task -> status
    par,         \* task -> "none" | "root" | its owner task
    park,        \* task -> what a sleeping task waits for
    slot,        \* task -> the signal slot of its one key
    rs,          \* task -> its current run_step effect: none | pending | claimed | done | exhausted | cancelled
    gen,         \* task -> number of the current run_step effect
    att,         \* task -> claims of the current effect
    own,         \* task -> owner of the current claim
    exp,         \* task -> the lease of the current claim has ended
    intr,        \* task -> its interrupt effect: none | pending | claimed | done
    tokens,      \* every claim ever handed out: <<worker, task, gen, attempt>>
    stale,       \* a finish was accepted from a claim that was not the current one
    recovering,  \* boot recovery is releasing claims
    snap         \* admitter -> the live count it read earlier (variant only)

vars == <<proj, mgr, tst, par, park, slot, rs, gen, att, own, exp,
          intr, tokens, stale, recovering, snap>>

Live(s) == s \in LiveStates
Ch(t) == {x \in Tasks : par[x] = t}
LiveCh(t) == {x \in Ch(t) : Live(tst[x])}
Desc(t) ==
    LET d1 == Ch(t)
        d2 == UNION {Ch(c) : c \in d1}
    IN d1 \cup d2 \cup UNION {Ch(c) : c \in d2}
Admitted == {x \in Tasks : Live(tst[x]) /\ tst[x] # "pending"}
HasKey(pk) == pk \in {"signal", "either"}
HasDeadline(pk) == pk \in {"until", "either"}

Init ==
    /\ proj = "active"
    /\ mgr = [m \in Mgrs |-> "none"]
    /\ tst = [t \in Tasks |-> "none"]
    /\ par = [t \in Tasks |-> "none"]
    /\ park = [t \in Tasks |-> "none"]
    /\ slot = [t \in Tasks |-> "absent"]
    /\ rs = [t \in Tasks |-> "none"]
    /\ gen = [t \in Tasks |-> 0]
    /\ att = [t \in Tasks |-> 0]
    /\ own = [t \in Tasks |-> "none"]
    /\ exp = [t \in Tasks |-> FALSE]
    /\ intr = [t \in Tasks |-> "none"]
    /\ tokens = {}
    /\ stale = FALSE
    /\ recovering = FALSE
    /\ snap = [a \in Admitters |-> -1]

(* ---- the one place a task ends --------------------------------------- *)

\* store/tasks.rs `apply` for a terminal event: every live task `t` owns is
\* aborted first (deepest first, in the same transaction), then `t` ends, the
\* open effects of everything that ended are cancelled, a task that was
\* running gets an interrupt when `interruptSelf`, and an owner waiting for
\* its last child settles. `rsBase` is `rs` after the effect that caused the
\* end was itself finished or exhausted.
EndTask(t, new, interruptSelf, rsBase) ==
    LET S == IF Variant = "abort_cascade_skips_descendants"
                \/ (Variant = "complete_leaves_children_live" /\ new = "completed")
             THEN {} ELSE {x \in Desc(t) : Live(tst[x])}
        Gone == S \cup {t}
        owner == par[t]
        settle == /\ Variant # "owner_not_settled_by_last_child"
                  /\ owner \in Tasks
                  /\ tst[owner] = "waiting"
                  /\ LiveCh(owner) \ {t} = {}
    IN /\ tst' = [x \in Tasks |->
            IF x = t THEN new
            ELSE IF x \in S THEN "aborted"
            ELSE IF settle /\ x = owner THEN "pending"
            ELSE tst[x]]
       /\ park' = [x \in Tasks |-> IF x \in Gone THEN "none" ELSE park[x]]
       /\ rs' = [x \in Tasks |->
            IF Variant = "abort_without_cancel" /\ x = t THEN rsBase[x]
            ELSE IF x \in Gone /\ rsBase[x] \in {"pending", "claimed"} THEN "cancelled"
            ELSE rsBase[x]]
       /\ intr' = [x \in Tasks |->
            IF (x \in S /\ tst[x] = "running")
               \/ (x = t /\ interruptSelf /\ tst[t] = "running")
            THEN "pending" ELSE intr[x]]

(* ---- manager and project --------------------------------------------- *)

\* store/projects.rs `ensure_manager`: the project's active manager, or a new one.
EnsureManager(m) ==
    /\ ~recovering
    /\ proj = "active"
    /\ mgr[m] = "none"
    /\ Variant = "ensure_manager_without_check" \/ \A x \in Mgrs : mgr[x] # "active"
    /\ mgr' = [mgr EXCEPT ![m] = "active"]
    /\ UNCHANGED <<proj, tst, par, park, slot, rs, gen, att, own, exp,
                   intr, tokens, stale, recovering, snap>>

\* `manager_event` Release
ReleaseManager(m) ==
    /\ ~recovering
    /\ mgr[m] = "active"
    /\ mgr' = [mgr EXCEPT ![m] = "released"]
    /\ UNCHANGED <<proj, tst, par, park, slot, rs, gen, att, own, exp,
                   intr, tokens, stale, recovering, snap>>

\* `project_event` Pause: the project's manager stops with it.
PauseProject ==
    /\ ~recovering
    /\ proj = "active"
    /\ proj' = "paused"
    /\ mgr' = IF Variant = "pause_leaves_manager" THEN mgr
              ELSE [m \in Mgrs |-> IF mgr[m] = "active" THEN "stopped" ELSE mgr[m]]
    /\ UNCHANGED <<tst, par, park, slot, rs, gen, att, own, exp,
                   intr, tokens, stale, recovering, snap>>

\* `project_event` Resume
ResumeProject ==
    /\ ~recovering
    /\ proj \in IF Variant = "resume_from_archived" THEN {"paused", "archived"} ELSE {"paused"}
    /\ proj' = "active"
    /\ UNCHANGED <<mgr, tst, par, park, slot, rs, gen, att, own, exp,
                   intr, tokens, stale, recovering, snap>>

\* `project_event` Archive: every live task aborts bottom-up, the manager stops.
ArchiveProject ==
    /\ ~recovering
    /\ proj \in {"active", "paused"}
    /\ proj' = "archived"
    /\ mgr' = [m \in Mgrs |-> IF mgr[m] = "active" THEN "stopped" ELSE mgr[m]]
    /\ LET S == IF Variant = "archive_leaves_tasks" THEN {}
                ELSE {x \in Tasks : Live(tst[x])}
       IN /\ tst' = [x \in Tasks |-> IF x \in S THEN "aborted" ELSE tst[x]]
          /\ park' = [x \in Tasks |-> IF x \in S THEN "none" ELSE park[x]]
          /\ rs' = [x \in Tasks |->
                IF x \in S /\ rs[x] \in {"pending", "claimed"} THEN "cancelled" ELSE rs[x]]
          /\ intr' = [x \in Tasks |->
                IF x \in S /\ tst[x] = "running" THEN "pending" ELSE intr[x]]
    /\ UNCHANGED <<par, slot, gen, att, own, exp, tokens, stale,
                   recovering, snap>>

(* ---- tasks ----------------------------------------------------------- *)

\* `create_task`: only the project's active manager, under a live owner.
CreateTask(t, p, m) ==
    /\ ~recovering
    /\ tst[t] = "none"
    /\ mgr[m] = "active"
    /\ p = "root" \/ (p \in Tasks /\ Live(tst[p]))
    /\ tst' = [tst EXCEPT ![t] = "pending"]
    /\ par' = [par EXCEPT ![t] = p]
    /\ UNCHANGED <<proj, mgr, park, slot, rs, gen, att, own, exp, intr, tokens,
                   stale, recovering, snap>>

\* `start_task`: the active manager admits a pending task while fewer than
\* `Cap` of the project's tasks are admitted, in one transaction.
\* Variant "start_checks_a_stale_count" is the earlier read-then-start code:
\* the count was read in another transaction.
StartTask(t, m, a) ==
    /\ ~recovering
    /\ tst[t] = "pending"
    /\ proj = "active"
    /\ Variant = "start_ignores_manager" \/ mgr[m] = "active"
    /\ gen[t] < MaxGen
    /\ IF Variant = "start_checks_a_stale_count"
       THEN snap[a] \in 0..(Cap - 1)
       ELSE Variant = "start_ignores_cap" \/ Cardinality(Admitted) < Cap
    /\ tst' = [tst EXCEPT ![t] = "running"]
    /\ rs' = [rs EXCEPT ![t] = "pending"]
    /\ gen' = [gen EXCEPT ![t] = @ + 1]
    /\ att' = [att EXCEPT ![t] = 0]
    /\ own' = [own EXCEPT ![t] = "none"]
    /\ exp' = [exp EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<proj, mgr, par, park, slot, intr, tokens, stale,
                   recovering, snap>>

\* The earlier admission read: the live count, in its own transaction.
ReadCount(a) ==
    /\ Variant = "start_checks_a_stale_count"
    /\ ~recovering
    /\ snap' = [snap EXCEPT ![a] = Cardinality(Admitted)]
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   exp, intr, tokens, stale, recovering>>

\* `abort_task`
AbortTask(t) ==
    /\ ~recovering
    /\ IF Variant = "abort_of_ended_task_allowed" THEN tst[t] # "none" ELSE Live(tst[t])
    /\ EndTask(t, "aborted", TRUE, rs)
    /\ UNCHANGED <<proj, mgr, par, slot, gen, att, own, exp, tokens,
                   stale, recovering, snap>>

(* ---- the outbox: claims, leases, attempts ---------------------------- *)

\* `claim_effect` for a pending run_step. Not while the project is paused or archived.
Claim(w, t) ==
    /\ ~recovering
    /\ rs[t] = "pending"
    /\ Variant = "claim_when_not_active" \/ proj = "active"
    /\ rs' = [rs EXCEPT ![t] = "claimed"]
    /\ att' = [att EXCEPT ![t] = @ + 1]
    /\ own' = [own EXCEPT ![t] = w]
    /\ exp' = [exp EXCEPT ![t] = FALSE]
    /\ tokens' = tokens \cup {<<w, t, gen[t], att[t] + 1>>}
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, gen, intr, stale,
                   recovering, snap>>

\* `claim_effect` for an interrupt effect: claimable whatever the project's state.
ClaimInterrupt(t) ==
    /\ ~recovering
    /\ intr[t] = "pending"
    /\ intr' = [intr EXCEPT ![t] = "claimed"]
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   exp, tokens, stale, recovering, snap>>

FinishInterrupt(t) ==
    /\ ~recovering
    /\ intr[t] = "claimed"
    /\ intr' = [intr EXCEPT ![t] = "done"]
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   exp, tokens, stale, recovering, snap>>

ReleaseInterrupt(t) ==
    /\ intr[t] = "claimed"
    /\ intr' = [intr EXCEPT ![t] = "pending"]
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   exp, tokens, stale, recovering, snap>>

\* The clock passes the end of a lease.
Tick(t) ==
    /\ ~recovering
    /\ rs[t] = "claimed"
    /\ ~exp[t]
    /\ exp' = [exp EXCEPT ![t] = TRUE]
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   intr, tokens, stale, recovering, snap>>

\* `effect::next` Release, with the task failing when the effect is exhausted.
ReleaseEffect(t) ==
    IF att[t] >= MaxAttempts /\ Variant # "release_skips_exhaustion"
    THEN IF Variant = "exhaustion_leaves_task_running"
         THEN /\ rs' = [rs EXCEPT ![t] = "exhausted"]
              /\ UNCHANGED <<tst, park, intr>>
         ELSE /\ EndTask(t, "failed", TRUE, [rs EXCEPT ![t] = "exhausted"])
    ELSE /\ rs' = [rs EXCEPT ![t] = "pending"]
         /\ UNCHANGED <<tst, park, intr>>

\* A claim whose lease ended is released by the next `claim_effect`.
Release(t) ==
    /\ ~recovering
    /\ rs[t] = "claimed"
    /\ exp[t]
    /\ ReleaseEffect(t)
    /\ UNCHANGED <<proj, mgr, par, slot, gen, att, own, exp, tokens,
                   stale, recovering, snap>>

\* The process dies. Boot recovery (`Store::recover`) then releases every claim
\* in one transaction; no other action runs until it is done.
Restart ==
    /\ ~recovering
    /\ recovering' = TRUE
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   exp, intr, tokens, stale, snap>>

RecoverRelease(t) ==
    /\ recovering
    /\ rs[t] = "claimed"
    /\ ReleaseEffect(t)
    /\ UNCHANGED <<proj, mgr, par, slot, gen, att, own, exp, tokens,
                   stale, recovering, snap>>

RecoverReleaseInterrupt(t) ==
    /\ recovering
    /\ ReleaseInterrupt(t)

EndRecovery ==
    /\ recovering
    /\ Variant = "recovery_ends_early" \/ \A t \in Tasks : rs[t] # "claimed" /\ intr[t] # "claimed"
    /\ recovering' = FALSE
    /\ UNCHANGED <<proj, mgr, tst, par, park, slot, rs, gen, att, own,
                   exp, intr, tokens, stale, snap>>

(* ---- finishing a claim: the step's result applies in the same step ---- *)

\* `finish_effect` accepts a claim only from its current owner and attempt.
Accepts(tok) ==
    LET t == tok[2]
    IN /\ rs[t] \in IF Variant = "finish_without_claim" THEN {"claimed", "pending"} ELSE {"claimed"}
       /\ tok[3] = gen[t]
       /\ own[t] = tok[1]
       /\ Variant = "finish_ignores_attempt" \/ tok[4] = att[t]

Current(tok) ==
    LET t == tok[2]
    IN /\ rs[t] = "claimed"
       /\ tok[3] = gen[t]
       /\ own[t] = tok[1]
       /\ tok[4] = att[t]

Done(t) == [rs EXCEPT ![t] = "done"]

FinishContinue(tok) ==
    LET t == tok[2]
    IN /\ ~recovering
       /\ tok \in tokens
       /\ Accepts(tok)
       /\ gen[t] < MaxGen
       /\ stale' = (stale \/ ~Current(tok))
       /\ rs' = [rs EXCEPT ![t] = "pending"]
       /\ gen' = [gen EXCEPT ![t] = @ + 1]
       /\ att' = [att EXCEPT ![t] = 0]
       /\ own' = [own EXCEPT ![t] = "none"]
       /\ exp' = [exp EXCEPT ![t] = FALSE]
       /\ UNCHANGED <<proj, mgr, tst, par, park, slot, intr, tokens,
                      recovering, snap>>

FinishSleep(tok, pk) ==
    LET t == tok[2]
        used == slot[t] \in {"consumed", "expired"}
    IN /\ ~recovering
       /\ tok \in tokens
       /\ Accepts(tok)
       /\ stale' = (stale \/ ~Current(tok))
       /\ IF HasKey(pk) /\ used /\ Variant # "sleep_on_used_key_allowed"
          THEN /\ EndTask(t, "failed", TRUE, Done(t))
               /\ UNCHANGED <<slot>>
          ELSE /\ rs' = Done(t)
               /\ UNCHANGED <<intr>>
               /\ IF HasKey(pk) /\ slot[t] = "held"
                  THEN /\ tst' = [tst EXCEPT ![t] = "pending"]
                       /\ slot' = [slot EXCEPT ![t] = "consumed"]
                       /\ UNCHANGED <<park>>
                  ELSE /\ tst' = [tst EXCEPT ![t] = "sleeping"]
                       /\ park' = [park EXCEPT ![t] = pk]
                       /\ UNCHANGED <<slot>>
       /\ UNCHANGED <<proj, mgr, par, gen, att, own, exp, tokens,
                      recovering, snap>>

FinishWait(tok) ==
    LET t == tok[2]
    IN /\ ~recovering
       /\ tok \in tokens
       /\ Accepts(tok)
       /\ stale' = (stale \/ ~Current(tok))
       /\ rs' = Done(t)
       /\ tst' = [tst EXCEPT ![t] = IF LiveCh(t) = {} THEN "pending" ELSE "waiting"]
       /\ UNCHANGED <<proj, mgr, par, park, slot, gen, att, own, exp,
                      intr, tokens, recovering, snap>>

\* Completing while the task still owns live tasks is refused, which fails the task.
FinishComplete(tok) ==
    LET t == tok[2]
    IN /\ ~recovering
       /\ tok \in tokens
       /\ Accepts(tok)
       /\ stale' = (stale \/ ~Current(tok))
       /\ IF LiveCh(t) # {}
             /\ Variant \notin {"complete_with_live_children", "complete_leaves_children_live"}
          THEN EndTask(t, "failed", TRUE, Done(t))
          ELSE EndTask(t, "completed", FALSE, Done(t))
       /\ UNCHANGED <<proj, mgr, par, slot, gen, att, own, exp, tokens,
                      recovering, snap>>

FinishFail(tok) ==
    LET t == tok[2]
    IN /\ ~recovering
       /\ tok \in tokens
       /\ Accepts(tok)
       /\ stale' = (stale \/ ~Current(tok))
       /\ EndTask(t, "failed", FALSE, Done(t))
       /\ UNCHANGED <<proj, mgr, par, slot, gen, att, own, exp, tokens,
                      recovering, snap>>

(* ---- parking: the clock and signals ---------------------------------- *)

\* `wake_due`: a sleeping task whose deadline passed wakes; a signal key it waited on expires.
WakeDue(t) ==
    /\ ~recovering
    /\ tst[t] = "sleeping"
    /\ HasDeadline(park[t]) \/ Variant = "wake_signal_park_by_clock"
    /\ tst' = [tst EXCEPT ![t] = IF Variant = "wake_resumes_running" THEN "running" ELSE "pending"]
    /\ park' = IF Variant = "park_not_cleared_on_wake" THEN park
              ELSE [park EXCEPT ![t] = "none"]
    /\ slot' = [slot EXCEPT ![t] = IF HasKey(park[t]) THEN "expired" ELSE slot[t]]
    /\ UNCHANGED <<proj, mgr, par, rs, gen, att, own, exp, intr, tokens,
                   stale, recovering, snap>>

\* `signal`: kept if the slot is free, and it wakes a task sleeping on the key.
Signal(t) ==
    /\ ~recovering
    /\ Live(tst[t])
    /\ Variant = "signal_overwrites_a_used_slot" \/ slot[t] = "absent"
    /\ IF tst[t] = "sleeping" /\ HasKey(park[t]) /\ Variant # "signal_does_not_wake_sleeper"
       THEN /\ tst' = [tst EXCEPT ![t] = "pending"]
            /\ park' = [park EXCEPT ![t] = "none"]
            /\ slot' = [slot EXCEPT ![t] = "consumed"]
       ELSE /\ slot' = [slot EXCEPT ![t] = "held"]
            /\ UNCHANGED <<tst, park>>
    /\ UNCHANGED <<proj, mgr, par, rs, gen, att, own, exp, intr, tokens,
                   stale, recovering, snap>>

Next ==
    \/ \E m \in Mgrs : EnsureManager(m) \/ ReleaseManager(m)
    \/ PauseProject \/ ResumeProject \/ ArchiveProject
    \/ \E t \in Tasks :
          \/ \E p \in Tasks \cup {"root"} : \E m \in Mgrs : CreateTask(t, p, m)
          \/ \E m \in Mgrs : \E a \in Admitters : StartTask(t, m, a)
          \/ AbortTask(t)
          \/ \E w \in Workers : Claim(w, t)
          \/ ClaimInterrupt(t) \/ FinishInterrupt(t)
          \/ ReleaseInterrupt(t) \/ RecoverReleaseInterrupt(t)
          \/ Tick(t) \/ Release(t) \/ RecoverRelease(t)
          \/ WakeDue(t) \/ Signal(t)
    \/ \E a \in Admitters : ReadCount(a)
    \/ Restart \/ EndRecovery
    \/ \E tok \in tokens :
          \/ FinishContinue(tok) \/ FinishWait(tok)
          \/ FinishComplete(tok) \/ FinishFail(tok)
          \/ \E pk \in {"until", "signal", "either"} : FinishSleep(tok, pk)

Spec == Init /\ [][Next]_vars

Sym == Permutations(Tasks) \cup Permutations(Workers) \cup Permutations(Mgrs)
                \cup Permutations(Admitters)

(* ---- invariants ------------------------------------------------------ *)

TypeOK ==
    /\ proj \in {"active", "paused", "archived"}
    /\ mgr \in [Mgrs -> {"none", "active", "released", "stopped"}]
    /\ tst \in [Tasks -> TaskStates]
    /\ par \in [Tasks -> Tasks \cup {"none", "root"}]
    /\ park \in [Tasks -> {"none", "until", "signal", "either"}]
    /\ slot \in [Tasks -> {"absent", "held", "consumed", "expired"}]
    /\ rs \in [Tasks -> {"none", "pending", "claimed", "done", "exhausted", "cancelled"}]
    /\ gen \in [Tasks -> 0..MaxGen]
    /\ att \in [Tasks -> 0..(MaxAttempts + 1)]
    /\ own \in [Tasks -> Workers \cup {"none"}]
    /\ exp \in [Tasks -> BOOLEAN]
    /\ intr \in [Tasks -> {"none", "pending", "claimed", "done"}]
    /\ stale \in BOOLEAN
    /\ recovering \in BOOLEAN

\* A running task has its step in the outbox, and only a running task does:
\* work is never lost and an ended or sleeping task never has a step left over.
RunningHasItsStep ==
    \A t \in Tasks :
        (tst[t] = "running") <=> (rs[t] \in {"pending", "claimed"})

\* A live task is owned by a live task.
LiveTaskHasLiveOwner ==
    \A t \in Tasks : (Live(tst[t]) /\ par[t] \in Tasks) => Live(tst[par[t]])

\* A waiting task has a live task to wait for: the last child to end wakes it.
WaitingHasLiveChild ==
    \A t \in Tasks : tst[t] = "waiting" => LiveCh(t) # {}

\* A completed task owns no live task.
CompletedOwnsNothingLive ==
    \A t \in Tasks : tst[t] = "completed" => LiveCh(t) = {}

\* A task that ended while the project was archived leaves nothing live.
ArchivedHasNoLiveTask ==
    proj = "archived" => \A t \in Tasks : ~Live(tst[t])

\* A paused or archived project has no active manager.
OnlyActiveProjectHasManager ==
    proj # "active" => \A m \in Mgrs : mgr[m] # "active"

\* One active manager at most: the single writer of the project's work.
AtMostOneActiveManager ==
    Cardinality({m \in Mgrs : mgr[m] = "active"}) <= 1

\* An exhausted run_step has failed its task.
ExhaustionEndsTheTask ==
    \A t \in Tasks : rs[t] = "exhausted" => tst[t] = "failed"

\* No effect is claimed more than the attempt limit.
AttemptsBounded == \A t \in Tasks : att[t] <= MaxAttempts

\* A finish is only ever accepted from the claim that holds the effect (fencing).
FinishesAreFenced == ~stale

\* A park is held only while sleeping.
ParkOnlyWhenSleeping ==
    \A t \in Tasks : (park[t] # "none") => tst[t] = "sleeping"

\* A key serves one wait: no task sleeps on a key that already served one.
NoSleepOnUsedKey ==
    \A t \in Tasks : (tst[t] = "sleeping" /\ HasKey(park[t])) => slot[t] = "absent"

\* A held signal never sits beside a task sleeping on that key.
HeldSignalWakesTheSleeper ==
    \A t \in Tasks : (slot[t] = "held") => ~(tst[t] = "sleeping" /\ HasKey(park[t]))

\* At most `Cap` of the project's tasks are admitted (running, sleeping or waiting).
AdmissionBound == Cardinality(Admitted) <= Cap

(* ---- action properties ----------------------------------------------- *)

\* Every change of a task's status is an edge of task.rs `next`. A sleep on a
\* held signal, and a wait with nothing live to wait for, take two edges in one
\* transaction (running to sleeping or waiting, then to pending).
OnlyTaskEdges ==
    [][\A t \in Tasks :
        tst'[t] # tst[t] =>
          \/ tst[t] = "none"
          \/ (tst[t] = "running" /\ tst'[t] = "pending")
          \/ \E e \in {"start", "sleep", "wait", "wake", "children_settled",
                       "complete", "fail", "abort"} :
                <<tst[t], e, tst'[t]>> \in TaskEdges]_vars

\* Every change of the project's or a manager's state is an edge of `project::next` or
\* `manager::next`.
OnlyProjectAndManagerEdges ==
    [][/\ proj' # proj =>
          \E e \in {"pause", "resume", "archive"} : <<proj, e, proj'>> \in ProjectEdges
       /\ \A m \in Mgrs :
            (mgr[m] # "none" /\ mgr'[m] # mgr[m]) =>
              \E e \in {"release", "stop"} : <<mgr[m], e, mgr'[m]>> \in ManagerEdges]_vars

\* Every change of an effect's state is an edge of `effect::next`. A new effect (a new
\* `gen`) replaces the old one and is not a change of it.
OnlyEffectEdges ==
    [][\A t \in Tasks :
        (gen'[t] = gen[t] /\ rs[t] # "none" /\ rs'[t] # rs[t]) =>
          \E e \in {"claim", "finish", "release", "release_at_limit", "cancel"} :
              <<rs[t], e, rs'[t]>> \in EffectEdges]_vars

\* Every change of a signal slot is an edge of `signal::next`. A signal for a sleeper
\* delivers and consumes in one transaction.
OnlySlotEdges ==
    [][\A t \in Tasks :
        slot'[t] # slot[t] =>
          \/ (slot[t] = "absent" /\ slot'[t] = "consumed")
          \/ \E e \in {"deliver", "consume", "expire"} : <<slot[t], e, slot'[t]>> \in SlotEdges]_vars

\* Terminal tasks never change.
TerminalTasksAbsorb ==
    [][\A t \in Tasks : tst[t] \in Terminal => tst'[t] = tst[t]]_vars

\* Only the project's active manager creates tasks and starts them.
OnlyActiveManagerWrites ==
    [][\A t \in Tasks :
        /\ (tst[t] = "none" /\ tst'[t] # "none") => \E m \in Mgrs : mgr[m] = "active"
        /\ (tst[t] = "pending" /\ tst'[t] = "running") => \E m \in Mgrs : mgr[m] = "active"]_vars

\* No run_step is claimed while the project is paused or archived.
NoClaimWhileNotActive ==
    [][\A t \in Tasks : (rs[t] = "pending" /\ rs'[t] = "claimed") => proj = "active"]_vars

\* A task wakes only for a deadline it set or a signal it was given.
WakeMatchesPark ==
    [][\A t \in Tasks :
        (tst[t] = "sleeping" /\ tst'[t] = "pending")
          => (HasDeadline(park[t]) \/ slot'[t] = "consumed")]_vars

\* Once a signal slot is consumed or expired it never changes (a key serves one wait).
UsedSlotStaysUsed ==
    [][\A t \in Tasks : slot[t] \in {"consumed", "expired"} => slot'[t] = slot[t]]_vars

\* Completing never aborts work: a task ends completed only without live owned tasks.
CompletionNeverAbortsWork ==
    [][\A t \in Tasks :
        (tst[t] # "completed" /\ tst'[t] = "completed")
          => \A x \in Tasks : Live(tst[x]) => tst'[x] # "aborted"]_vars

\* Recovery ends only when no run_step is still claimed.
RecoveryReleasesEveryClaim ==
    [][(recovering /\ ~recovering') => \A t \in Tasks : rs[t] # "claimed"]_vars

=============================================================================
