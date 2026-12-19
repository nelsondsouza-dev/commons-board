------------------------------ MODULE Commons ------------------------------
(***************************************************************************)
(* The task lifecycle of Commons, the agent board (ADR-0045), with its     *)
(* concurrent actors: agents that claim, renew, release and submit tasks,  *)
(* reviewers that accept or send back, a manager that creates, cancels and *)
(* revokes, the lease sweeper, and the clock.                              *)
(*                                                                         *)
(* One action is one committed store command: the store reads the task,   *)
(* applies the task machine's `next` and writes the new state, the claim,  *)
(* the dependents it unblocks and the timeline row in one immediate        *)
(* transaction, so the model treats it as indivisible.                     *)
(*                                                                         *)
(* A lease is lazy: a claim whose `until` has passed is not held, whatever *)
(* the sweeper has done. The sweeper (`Expire`) only makes the lapse       *)
(* visible on the timeline; the variant "no_sweeper" removes it and every  *)
(* check must still hold.                                                  *)
(*                                                                         *)
(* Agents keep every claim they were ever granted (`belief`), as a crashed *)
(* and restarted agent process, or two processes under one identity, may   *)
(* retry with any of them. A refused command is not a step.                *)
(*                                                                         *)
(* `Variant` selects a deliberately broken copy of one edge or one guard.  *)
(* "correct" is the design. check.sh shows that each variant violates the  *)
(* one check named for it.                                                 *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Agents,      \* registered agent identities
    Tasks,       \* task threads, created in any order their dependencies allow
    Deps,        \* task -> the tasks it depends on (each must exist first)
    Leases,      \* lease lengths an agent may ask for, in clock ticks
    MaxTime,     \* the clock's bound
    MaxEpoch,    \* bound on claims per task (state constraint only)
    ClaimLimit,  \* live claims one agent may hold at once (its grant)
    Owner,       \* the owner (Nelson) among Agents, or NoAgent: he may review his own work
    NoAgent,
    Variant

States == {"absent", "blocked", "ready", "claimed", "review", "done", "cancelled"}
Terminal == {"done", "cancelled"}
Open == {"blocked", "ready", "claimed", "review"}

(* The task machine, edge for edge: <<from, event, to>>. `create` is not an  *)
(* edge: a task is born blocked or ready. The Rust `next` must have exactly  *)
(* these edges (the test that reads this table arrives with the code).       *)
Edges == {
    <<"blocked", "deps_done", "ready">>,
    <<"ready", "claim", "claimed">>,
    <<"claimed", "claim", "claimed">>,
    <<"claimed", "renew", "claimed">>,
    <<"claimed", "release", "ready">>,
    <<"claimed", "expire", "ready">>,
    <<"claimed", "revoke", "ready">>,
    <<"claimed", "submit", "review">>,
    <<"review", "accept", "done">>,
    <<"review", "send_back", "ready">>,
    <<"blocked", "cancel", "cancelled">>,
    <<"ready", "cancel", "cancelled">>,
    <<"claimed", "cancel", "cancelled">>,
    <<"review", "cancel", "cancelled">>
}

(* Variants that add one edge, as a bug in `next` would. *)
ExtraEdge ==
    CASE Variant = "submit_closes_task"     -> {<<"claimed", "submit", "done">>}
      [] Variant = "cancel_overwrites_done" -> {<<"done", "cancel", "cancelled">>}
      [] OTHER                              -> {}

Table == Edges \cup ExtraEdge

Fires(s, event) == \E to \in States : <<s, event, to>> \in Table
\* The correct edge wins when a variant adds a second one for the same pair.
Target(s, event) ==
    IF \E to \in States : <<s, event, to>> \in ExtraEdge
    THEN CHOOSE to \in States : <<s, event, to>> \in ExtraEdge
    ELSE CHOOSE to \in States : <<s, event, to>> \in Edges

VARIABLES
    now,        \* the clock
    st,         \* task -> its stored state
    holder,     \* task -> the claim's agent (NoAgent unless claimed)
    epoch,      \* task -> the last claim number issued (the fencing token)
    until,      \* task -> when the claim's lease ends
    submitter,  \* task -> who submitted it for review (NoAgent unless in review)
    belief,     \* agent -> the <<task, epoch>> claims it was granted
    revoked,    \* agent -> its identity was revoked
    seen,       \* agent -> a count read before claiming (variant only)
    last        \* the command the last step committed (for the action checks)

vars == <<now, st, holder, epoch, until, submitter, belief, revoked, seen, last>>

NoOp == [op |-> "none", a |-> NoAgent, t |-> "none", e |-> 0]
Did(op, a, t, e) == [op |-> op, a |-> a, t |-> t, e |-> e]

Live(t) == st[t] = "claimed" /\ now < until[t]
LiveClaims(a) == {t \in Tasks : Live(t) /\ holder[t] = a}
AllDone(s, t) == \A d \in Deps[t] : s[d] = "done"
Dependents(t) == {u \in Tasks : t \in Deps[u]}

Init ==
    /\ now = 0
    /\ st = [t \in Tasks |-> "absent"]
    /\ holder = [t \in Tasks |-> NoAgent]
    /\ epoch = [t \in Tasks |-> 0]
    /\ until = [t \in Tasks |-> 0]
    /\ submitter = [t \in Tasks |-> NoAgent]
    /\ belief = [a \in Agents |-> {}]
    /\ revoked = [a \in Agents |-> FALSE]
    /\ seen = [a \in Agents |-> 0]
    /\ last = NoOp

CanAct(a) == ~revoked[a] \/ Variant = "revoked_token_still_acts"

(* ---- creating a task ------------------------------------------------- *)

\* create_task: every dependency must already exist and not be cancelled, so
\* the dependency graph is acyclic by construction and nothing waits forever.
BornAs(t) ==
    CASE Variant = "create_ignores_deps"                       -> "ready"
      [] Variant = "create_blocks_on_done_deps" /\ Deps[t] # {} -> "blocked"
      [] OTHER -> IF AllDone(st, t) THEN "ready" ELSE "blocked"

Create(t) ==
    /\ st[t] = "absent"
    /\ \A d \in Deps[t] : st[d] \notin {"absent", "cancelled"}
    /\ st' = [st EXCEPT ![t] = BornAs(t)]
    /\ last' = Did("create", NoAgent, t, 0)
    /\ UNCHANGED <<now, holder, epoch, until, submitter, belief, revoked, seen>>

(* ---- an agent's claim ------------------------------------------------ *)

\* The claim counts the agent's live claims and claims in one transaction.
\* "claim_reads_stale_count" uses a count read by an earlier command.
RoomFor(a, t) ==
    IF Variant = "claim_reads_stale_count"
    THEN seen[a] < ClaimLimit
    ELSE Cardinality(LiveClaims(a) \ {t}) < ClaimLimit

ReadCount(a) ==
    /\ Variant = "claim_reads_stale_count"
    /\ seen' = [seen EXCEPT ![a] = Cardinality(LiveClaims(a))]
    /\ last' = NoOp
    /\ UNCHANGED <<now, st, holder, epoch, until, submitter, belief, revoked>>

\* claim: a ready task, a lapsed claim (anyone's), or the caller's own live
\* claim (which renews it under the same epoch). A new holding gets a new epoch.
Claim(a, t, l) ==
    /\ CanAct(a)
    /\ Fires(st[t], "claim")
    /\ \/ st[t] = "ready"
       \/ ~Live(t)
       \/ holder[t] = a
       \/ Variant = "claim_steals_live_lease"
    /\ RoomFor(a, t)
    /\ LET own == Live(t) /\ holder[t] = a
           e == IF own \/ (Variant = "reclaim_reuses_epoch" /\ st[t] = "claimed")
                THEN epoch[t] ELSE epoch[t] + 1
       IN /\ st' = [st EXCEPT ![t] = Target(st[t], "claim")]
          /\ holder' = [holder EXCEPT ![t] = a]
          /\ epoch' = [epoch EXCEPT ![t] = e]
          /\ until' = [until EXCEPT ![t] = now + l]
          /\ belief' = [belief EXCEPT ![a] = @ \cup {<<t, e>>}]
          /\ last' = Did("claim", a, t, e)
    /\ UNCHANGED <<now, submitter, revoked, seen>>

\* What renew, release and submit require: the caller quotes a claim it was
\* granted, and that claim is the task's current, live one.
HolderGuard(op, a, t, e) ==
    /\ CanAct(a)
    /\ <<t, e>> \in belief[a]
    /\ st[t] = "claimed"
    /\ \/ holder[t] = a /\ epoch[t] = e
       \/ op = "release" /\ Variant = "release_by_other"
       \/ op = "submit" /\ Variant = "submit_ignores_epoch" /\ holder[t] = a
    /\ \/ now < until[t]
       \/ op = "submit" /\ Variant = "submit_after_lapse"
       \/ op = "renew" /\ Variant = "renew_revives_lapsed"

Renew(a, t, e, l) ==
    /\ HolderGuard("renew", a, t, e)
    /\ Fires(st[t], "renew")
    /\ until' = [until EXCEPT ![t] = now + l]
    /\ last' = Did("renew", a, t, e)
    /\ UNCHANGED <<now, st, holder, epoch, submitter, belief, revoked, seen>>

Release(a, t, e) ==
    /\ HolderGuard("release", a, t, e)
    /\ Fires(st[t], "release")
    /\ st' = [st EXCEPT ![t] = Target(st[t], "release")]
    /\ holder' = [holder EXCEPT ![t] = NoAgent]
    /\ until' = [until EXCEPT ![t] = 0]
    /\ last' = Did("release", a, t, e)
    /\ UNCHANGED <<now, epoch, submitter, belief, revoked, seen>>

\* submit (the CLI's `complete`): the work goes to review; the claim ends.
Submit(a, t, e) ==
    /\ HolderGuard("submit", a, t, e)
    /\ Fires(st[t], "submit")
    /\ st' = [st EXCEPT ![t] = Target(st[t], "submit")]
    /\ holder' = [holder EXCEPT ![t] = NoAgent]
    /\ until' = [until EXCEPT ![t] = 0]
    /\ submitter' = [submitter EXCEPT ![t] = a]
    /\ last' = Did("submit", a, t, e)
    /\ UNCHANGED <<now, epoch, belief, revoked, seen>>

(* ---- review ---------------------------------------------------------- *)

\* Accepting a task and unblocking every dependent whose dependencies are now
\* all done is one transaction.
Unblocks(s, u) ==
    CASE Variant = "accept_forgets_dependents" -> FALSE
      [] Variant = "unblock_on_first_dep"      -> \E d \in Deps[u] : s[d] = "done"
      [] OTHER                                 -> AllDone(s, u)

Accept(r, t) ==
    /\ CanAct(r)
    /\ st[t] = "review"
    /\ r # submitter[t] \/ r = Owner \/ Variant = "self_review"
    /\ Fires(st[t], "accept")
    /\ LET s == [st EXCEPT ![t] = Target(st[t], "accept")]
       IN st' = [u \in Tasks |-> IF s[u] = "blocked" /\ Unblocks(s, u) THEN "ready" ELSE s[u]]
    /\ submitter' = [submitter EXCEPT ![t] = NoAgent]
    /\ last' = Did("accept", r, t, 0)
    /\ UNCHANGED <<now, holder, epoch, until, belief, revoked, seen>>

SendBack(r, t) ==
    /\ CanAct(r)
    /\ st[t] = "review"
    /\ r # submitter[t] \/ r = Owner
    /\ Fires(st[t], "send_back")
    /\ st' = [st EXCEPT ![t] = Target(st[t], "send_back")]
    /\ submitter' = [submitter EXCEPT ![t] = NoAgent]
    /\ last' = Did("send_back", r, t, 0)
    /\ UNCHANGED <<now, holder, epoch, until, belief, revoked, seen>>

(* ---- the manager ----------------------------------------------------- *)

\* cancel_task is refused while a dependent is still open: it would wait forever.
Cancel(t) ==
    /\ Fires(st[t], "cancel")
    /\ \/ \A u \in Dependents(t) : st[u] \notin Open
       \/ Variant = "cancel_ignores_dependents"
    /\ st' = [st EXCEPT ![t] = Target(st[t], "cancel")]
    /\ holder' = [holder EXCEPT ![t] = NoAgent]
    /\ until' = [until EXCEPT ![t] = 0]
    /\ submitter' = [submitter EXCEPT ![t] = NoAgent]
    /\ last' = Did("cancel", NoAgent, t, 0)
    /\ UNCHANGED <<now, epoch, belief, revoked, seen>>

\* revoke_agent ends every claim the agent holds, in the same transaction.
Revoke(a) ==
    /\ ~revoked[a]
    /\ revoked' = [revoked EXCEPT ![a] = TRUE]
    /\ IF Variant = "revoke_keeps_claims"
       THEN UNCHANGED <<st, holder, until>>
       ELSE LET mine == {t \in Tasks : st[t] = "claimed" /\ holder[t] = a}
            IN /\ st' = [t \in Tasks |-> IF t \in mine THEN Target("claimed", "revoke") ELSE st[t]]
               /\ holder' = [t \in Tasks |-> IF t \in mine THEN NoAgent ELSE holder[t]]
               /\ until' = [t \in Tasks |-> IF t \in mine THEN 0 ELSE until[t]]
    /\ last' = Did("revoke", a, "none", 0)
    /\ UNCHANGED <<now, epoch, submitter, belief, seen>>

(* ---- the sweeper and the clock --------------------------------------- *)

\* expire_due(now): makes a lapsed claim visible as ready. Correctness never
\* waits for it.
Expire(t) ==
    /\ Variant # "no_sweeper"
    /\ st[t] = "claimed"
    /\ now >= until[t] \/ Variant = "expire_early"
    /\ st' = [st EXCEPT ![t] = Target(st[t], "expire")]
    /\ holder' = [holder EXCEPT ![t] = NoAgent]
    /\ until' = [until EXCEPT ![t] = 0]
    /\ last' = Did("expire", NoAgent, t, 0)
    /\ UNCHANGED <<now, epoch, submitter, belief, revoked, seen>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ last' = NoOp
    /\ UNCHANGED <<st, holder, epoch, until, submitter, belief, revoked, seen>>

\* The clock has run out: the model's end, not a deadlock.
End ==
    /\ now = MaxTime
    /\ UNCHANGED vars

Next ==
    \/ \E t \in Tasks : Create(t)
    \/ \E a \in Agents, t \in Tasks, l \in Leases : Claim(a, t, l)
    \/ \E a \in Agents : ReadCount(a)
    \/ \E a \in Agents, t \in Tasks, e \in 1..MaxEpoch, l \in Leases : Renew(a, t, e, l)
    \/ \E a \in Agents, t \in Tasks, e \in 1..MaxEpoch : Release(a, t, e)
    \/ \E a \in Agents, t \in Tasks, e \in 1..MaxEpoch : Submit(a, t, e)
    \/ \E r \in Agents, t \in Tasks : Accept(r, t) \/ SendBack(r, t)
    \/ \E t \in Tasks : Cancel(t) \/ Expire(t)
    \/ \E a \in Agents : Revoke(a)
    \/ Tick
    \/ End

Spec == Init /\ [][Next]_vars

\* Dependency shapes for the configs: t3 waits for both t1 and t2.
DiamondDeps == [t \in Tasks |-> IF t = "t3" THEN {"t1", "t2"} ELSE {}]
NoDeps == [t \in Tasks |-> {}]

\* Keeps the claim count finite; TLC still checks every rule in a state past it.
Bounded == \A t \in Tasks : epoch[t] <= MaxEpoch

Sym == Permutations(Agents)

(* ---- what must hold --------------------------------------------------- *)

TypeOK ==
    /\ now \in 0..MaxTime
    /\ st \in [Tasks -> States]
    /\ holder \in [Tasks -> Agents \cup {NoAgent}]
    /\ \A t \in Tasks : (holder[t] # NoAgent) <=> (st[t] = "claimed")
    /\ \A t \in Tasks : (submitter[t] # NoAgent) <=> (st[t] = "review")
    /\ revoked \in [Agents -> BOOLEAN]

\* Work starts only when everything it depends on is done.
DepsDoneBeforeWork ==
    \A t \in Tasks : st[t] \in {"ready", "claimed", "review", "done"} => AllDone(st, t)

\* A blocked task is still waiting on something: no lost wake-up, whichever
\* order the tasks were created in.
NoLostWakeup ==
    \A t \in Tasks : st[t] = "blocked" => ~AllDone(st, t)

\* Nothing waits on a cancelled task.
NoStrandedDependent ==
    \A t \in Tasks : st[t] = "blocked" => \A d \in Deps[t] : st[d] # "cancelled"

\* An agent never holds more live claims than its grant allows.
ClaimLimitHolds ==
    \A a \in Agents : Cardinality(LiveClaims(a)) <= ClaimLimit

\* A revoked identity holds no live claim.
RevokedHoldsNoLiveClaim ==
    \A t \in Tasks : Live(t) => ~revoked[holder[t]]

\* Only the current, live claim may renew, release or submit: a lapsed or
\* stolen lease is refused.
OnlyCurrentClaimActs ==
    [][ last'.op \in {"renew", "release", "submit"} =>
          LET a == last'.a
              t == last'.t
              e == last'.e
          IN st[t] = "claimed" /\ holder[t] = a /\ epoch[t] = e /\ now < until[t]
      ]_vars

\* A claim never takes a live lease from another agent.
ClaimNeverStealsLiveLease ==
    [][ last'.op = "claim" =>
          LET a == last'.a
              t == last'.t
          IN st[t] \in {"ready", "claimed"} /\ ~(Live(t) /\ holder[t] # a)
      ]_vars

\* Every new holding gets a fencing token never issued before for the task;
\* only renewing one's own live claim keeps it.
FreshEpochPerClaim ==
    [][ last'.op = "claim" =>
          LET a == last'.a
              t == last'.t
          IN (Live(t) /\ holder[t] = a /\ epoch'[t] = epoch[t]) \/ epoch'[t] > epoch[t]
      ]_vars

\* A revoked identity's commands are refused.
RevokedNeverActs ==
    [][ last'.op \in {"claim", "renew", "release", "submit", "accept", "send_back"} =>
          ~revoked[last'.a]
      ]_vars

\* Nobody reviews their own work (ADR-0035: workers never judge their own work), except the
\* owner (ADR-0045, Nelson's decision 2: he may accept his own submission, agents may not).
NoSelfReview ==
    [][ last'.op \in {"accept", "send_back"} => last'.a # submitter[last'.t] \/ last'.a = Owner ]_vars

\* Done only by a reviewer's acceptance.
DoneOnlyByAcceptance ==
    [][ \A t \in Tasks : (st'[t] = "done" /\ st[t] # "done") => st[t] = "review" ]_vars

\* Done and cancelled never change.
TerminalAbsorbs ==
    [][ \A t \in Tasks : st[t] \in Terminal => st'[t] = st[t] ]_vars

\* The sweeper ends only leases that have run out.
ExpireOnlyLapsed ==
    [][ last'.op = "expire" => now >= until[last'.t] ]_vars

\* Every change of a stored state is an edge of the task machine.
OnlyTaskEdges ==
    [][ \A t \in Tasks :
          (st[t] # "absent" /\ st'[t] # st[t]) => \E ev \in {x[2] : x \in Edges} : <<st[t], ev, st'[t]>> \in Edges
      ]_vars
=============================================================================
