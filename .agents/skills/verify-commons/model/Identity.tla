------------------------------ MODULE Identity ------------------------------
(***************************************************************************)
(* The identity lifecycle of Commons and the resolution of @-mentions     *)
(* (ADR-0047), next to the task model in Commons.tla.                      *)
(*                                                                         *)
(* An identity is issued, becomes active on its first command, and is     *)
(* retired. A standing identity (a manager) keeps its handle for good; a  *)
(* per-run identity (a worker) gives its handle back to the pool when it  *)
(* retires, so a later run may take it. A manager with live crew cannot   *)
(* retire. A retiring identity's unread mentions go to its manager, or to *)
(* the first live identity above it.                                      *)
(*                                                                         *)
(* A bot (ADR-0047 increment 3) brings its own name: its handle comes      *)
(* from BotHs, never from the pool, and only a bot may hold one.           *)
(*                                                                         *)
(* A mention is resolved once, when it is written. A handle that someone  *)
(* has posted under in this thread means that identity (its manager if it *)
(* is retired); otherwise the live identity with the handle; otherwise a  *)
(* retired holder's manager; otherwise the mention is refused.             *)
(*                                                                         *)
(* One action is one committed command. `Variant` selects a deliberately  *)
(* broken copy of one rule; check.sh shows each is caught by its one       *)
(* check. What a retired identity does to a claim is modelled in           *)
(* Commons.tla (`Revoke`), so tasks are not repeated here.                 *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Ids,        \* every identity except the chief
    Handles,    \* the pool
    Bots,       \* the identities that bring their own name
    BotHs,      \* their handles, outside the pool
    Standing,   \* the identities whose handles are never reissued
    Root,       \* the chief: live throughout
    Mgr,        \* Ids -> Ids \cup {Root}: the manager, fixed at issue
    NoH,        \* no handle
    MaxLog,     \* bound on posts (state constraint only)
    MaxMent,    \* bound on mentions (state constraint only)
    Variant

VARIABLES
    life,       \* id -> "none", "issued", "active" or "retired"
    hnd,        \* id -> its handle (kept after retiring, so history can name it)
    log,        \* the thread: the sequence of identities that posted
    ment,       \* the mentions written: records [h, tgt, read]
    last        \* the command the last step committed (for the action checks)

vars == <<life, hnd, log, ment, last>>

LiveState == {"issued", "active"}

(* The identity lifecycle, edge for edge: <<from, event, to>>. `issue` is the birth, not an  *)
(* edge of a stored identity. `reissue_token` changes no modelled state (tokens are not     *)
(* modelled): it is the design's edge that keeps an unused identity usable when the response *)
(* that carried its token was lost. The Rust `next` must have exactly these edges.          *)
Edges == {
    <<"none", "issue", "issued">>,
    <<"issued", "first_use", "active">>,
    <<"issued", "reissue_token", "issued">>,
    <<"issued", "retire", "retired">>,
    <<"active", "retire", "retired">>
}
Live(i) == IF i = Root THEN TRUE ELSE life[i] \in LiveState

\* The first live identity at or above i: the chief at the root.
RECURSIVE Up(_)
Up(i) == IF Live(i) THEN i ELSE Up(Mgr[i])

\* Two standing managers under the chief; two workers under the first manager; two bots of
\* the chief. A bot is standing too (Kind::Bot::is_standing): its own name is never
\* reissued, so a retired bot's handle stays out of every later issue.
MgrDef == [i \in Ids |-> IF i \in Standing \/ i \in Bots THEN Root ELSE "m1"]

NoCmd == [op |-> "none", i |-> Root, h |-> NoH, tgt |-> Root, exp |-> Root]

Init ==
    /\ life = [i \in Ids |-> "none"]
    /\ hnd = [i \in Ids |-> NoH]
    /\ log = <<>>
    /\ ment = <<>>
    /\ last = NoCmd

\* A handle is free when no live identity holds it and no standing identity
\* ever held it. The two variants drop one half each.
Free(h) ==
    /\ \A j \in Ids : hnd[j] = h => life[j] = "retired" \/ Variant = "issue_takes_live_handle"
    /\ \A j \in Ids : hnd[j] = h => j \notin Standing \/ Variant = "issue_takes_standing_handle"

Issue(i, h) ==
    /\ life[i] = "none"
    /\ Live(Mgr[i])
    /\ Free(h)
    /\ (i \in Bots) = (h \in BotHs) \/ Variant = "bot_takes_pool_name"
    /\ life' = [life EXCEPT ![i] = "issued"]
    /\ hnd' = [hnd EXCEPT ![i] = h]
    /\ last' = [NoCmd EXCEPT !.op = "issue", !.i = i, !.h = h]
    /\ UNCHANGED <<log, ment>>

FirstUse(i) ==
    /\ life[i] = "issued"
    /\ life' = [life EXCEPT ![i] = "active"]
    /\ last' = [NoCmd EXCEPT !.op = "first_use", !.i = i]
    /\ UNCHANGED <<hnd, log, ment>>

\* retire: release is in Commons.tla; here the unread mentions move up.
Retire(i) ==
    /\ life[i] \in LiveState
    /\ \/ Variant = "retire_with_live_crew"
       \/ \A j \in Ids : Mgr[j] = i => ~Live(j)
    /\ life' = [life EXCEPT ![i] = "retired"]
    /\ ment' = IF Variant = "retire_leaves_unread" THEN ment
               ELSE [k \in DOMAIN ment |->
                       IF ~ment[k].read /\ ment[k].tgt = i
                       THEN [ment[k] EXCEPT !.tgt = Up(Mgr[i])]
                       ELSE ment[k]]
    /\ last' = [NoCmd EXCEPT !.op = "retire", !.i = i]
    /\ UNCHANGED <<hnd, log>>

\* "revive_retired": a retired identity becomes active again, an edge the lifecycle must not have.
Revive(i) ==
    /\ Variant = "revive_retired"
    /\ life[i] = "retired"
    /\ life' = [life EXCEPT ![i] = "active"]
    /\ last' = [NoCmd EXCEPT !.op = "first_use", !.i = i]
    /\ UNCHANGED <<hnd, log, ment>>

Post(i) ==
    /\ life[i] = "active"
    /\ Len(log) < MaxLog
    /\ log' = Append(log, i)
    /\ last' = [NoCmd EXCEPT !.op = "post", !.i = i]
    /\ UNCHANGED <<life, hnd, ment>>

Posters(h) == {k \in 1..Len(log) : hnd[log[k]] = h}
LastPoster(h) == log[CHOOSE k \in Posters(h) : \A m \in Posters(h) : m <= k]
LiveHolders(h) == {j \in Ids : hnd[j] = h /\ life[j] \in LiveState}
RetiredHolders(h) == {j \in Ids : hnd[j] = h /\ life[j] = "retired"}

\* What the design says the target is when someone posted under the handle.
ThreadTarget(h) == IF Live(LastPoster(h)) THEN LastPoster(h) ELSE Up(Mgr[LastPoster(h)])

Resolved(h) ==
    LET viaThread == IF Posters(h) # {}
                     THEN {IF Variant = "mention_targets_retired" THEN LastPoster(h) ELSE ThreadTarget(h)}
                     ELSE {}
        viaLive == LiveHolders(h)
        viaRetired == {Up(Mgr[j]) : j \in RetiredHolders(h)}
    IN IF Variant = "mention_live_first"
       THEN IF viaLive # {} THEN viaLive
            ELSE IF viaThread # {} THEN viaThread ELSE viaRetired
       ELSE IF viaThread # {} THEN viaThread
            ELSE IF viaLive # {} THEN viaLive ELSE viaRetired

Mention(h) ==
    /\ Len(ment) < MaxMent
    /\ \E t \in Resolved(h) :
        /\ ment' = Append(ment, [h |-> h, tgt |-> t, read |-> FALSE])
        /\ last' = [NoCmd EXCEPT !.op = "mention", !.h = h, !.tgt = t,
                    !.exp = IF Posters(h) # {} THEN ThreadTarget(h) ELSE t]
    /\ UNCHANGED <<life, hnd, log>>

Read(k) ==
    /\ ~ment[k].read
    /\ Live(ment[k].tgt)
    /\ ment' = [ment EXCEPT ![k].read = TRUE]
    /\ last' = [NoCmd EXCEPT !.op = "read"]
    /\ UNCHANGED <<life, hnd, log>>

\* The run may end in any state; a state with nothing left to do is not a deadlock.
End == UNCHANGED vars

Next ==
    \/ \E i \in Ids, h \in Handles \cup BotHs : Issue(i, h)
    \/ \E i \in Ids : FirstUse(i) \/ Retire(i) \/ Post(i) \/ Revive(i)
    \/ \E h \in Handles \cup BotHs : Mention(h)
    \/ \E k \in 1..Len(ment) : Read(k)
    \/ End


Spec == Init /\ [][Next]_vars

Bounded == Len(log) <= MaxLog /\ Len(ment) <= MaxMent

TypeOK ==
    /\ life \in [Ids -> {"none", "issued", "active", "retired"}]
    /\ hnd \in [Ids -> (Handles \cup BotHs) \cup {NoH}]
    /\ \A i \in Ids : (life[i] = "none") = (hnd[i] = NoH)

\* No two live identities share a handle.
HandleUniqueAmongLive ==
    \A i, j \in Ids : i # j /\ life[i] \in LiveState /\ life[j] \in LiveState => hnd[i] # hnd[j]

\* A live identity's manager is live: the tree stays rooted in the chief.
LiveHasLiveManager ==
    \A i \in Ids : life[i] \in LiveState => Live(Mgr[i])

\* No unread mention is addressed to a retired identity.
UnreadTargetsLive ==
    \A k \in 1..Len(ment) : ~ment[k].read => Live(ment[k].tgt)

\* An issue takes a handle no live identity holds and no standing identity ever held.
IssueTakesFreeHandle ==
    [][last'.op = "issue" =>
        \A j \in Ids : hnd[j] = last'.h => (life[j] = "retired" /\ j \notin Standing)]_vars

\* Every change of an identity's lifecycle is an edge of the lifecycle table.
OnlyLifeEdges ==
    [][ \A i \in Ids :
          life'[i] # life[i] => \E ev \in {x[2] : x \in Edges} : <<life[i], ev, life'[i]>> \in Edges
      ]_vars

\* A mention is addressed to a live identity when it is written.
MentionTargetLive == [][last'.op = "mention" => Live(last'.tgt)]_vars

\* When someone posted under the handle in this thread, the mention goes to
\* that identity (or its first live manager), not to whoever holds the name now.
ThreadParticipantWins == [][last'.op = "mention" => last'.tgt = last'.exp]_vars

\* A bot's handle is its own: only a bot holds a BotHs handle and a bot never
\* holds a pool name (ADR-0047 increment 3).
BotBringsOwnName == [][last'.op = "issue" => ((last'.i \in Bots) = (last'.h \in BotHs))]_vars

=============================================================================
