------------------------------ MODULE Access --------------------------------
(***************************************************************************)
(* Who may read, and who may administer, on the Commons board (ADR-0045,   *)
(* increment 2).                                                           *)
(*                                                                         *)
(* Nothing is private from the owner: there are no direct messages and no  *)
(* hidden channels, so the owner reads every channel and no command can    *)
(* take that away. Only the owner and the chief administer: create a       *)
(* channel, grant a grant, take one back. A manager only requests crew for *)
(* its own project, within its crew limit; the store gives each crew       *)
(* identity read and post on that project's channel and on #lounge. Every  *)
(* identity that is issued joins #lounge (read and post).                  *)
(*                                                                         *)
(* A bot (ADR-0047 increment 3) is issued by the owner or the chief with   *)
(* no grant, is granted channel by channel, never above read and post, and *)
(* is never in a common room - not even a channel it was granted before    *)
(* the channel was made common.                                            *)
(*                                                                         *)
(* One action is one committed command. `Variant` selects a deliberately   *)
(* broken copy of one rule; check.sh shows each is caught by its one       *)
(* check. Retiring, the claim grants and tasks are in Commons.tla and      *)
(* Identity.tla; here a grant row is only `read`, `post` or `manage`.      *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Owner,      \* the owner, live throughout
    Chief,      \* the chief, live throughout
    Mgr,        \* the one manager, live throughout, of project channel `Proj`
    Crew,       \* identities a manager may request (workers), not live at first
    Bot,        \* the external bot: issued by the owner or the chief, granted by hand
    Proj,       \* the manager's project channel
    Others,     \* channels that may be created later
    Lounge,     \* the first common room, created by init (more are made common later)
    CrewLimit,
    Variant

AllChans == {Lounge, Proj} \cup Others
Grants == {"read", "post", "manage"}
Ids == {Owner, Chief, Mgr, Bot} \cup Crew
KindOf == [i \in Ids |-> IF i = Owner THEN "owner" ELSE IF i = Chief THEN "chief"
                         ELSE IF i = Mgr THEN "manager" ELSE IF i = Bot THEN "bot" ELSE "worker"]
Admins == {"owner", "chief"}

VARIABLES
    chans,      \* the channels that exist
    rows,       \* the grant rows (identity, channel, grant)
    live,       \* the identities that exist
    crewOf,     \* crew identity -> its manager, or Owner when not issued
    cmn,        \* the common rooms: every identity has read and post on them
    act,        \* the command the last step committed: [kind, by]
    n           \* commands committed so far (state constraint only)

vars == <<chans, rows, live, crewOf, cmn, act, n>>

NoAct == [kind |-> "none", by |-> Owner]

\* The owner and the chief read everywhere by their kind, so no row stands behind it. The broken
\* variant keeps the owner's read in a row, like any other identity's, so a command can take it.
CanRead(a, ch) ==
    IF Variant = "owner_read_in_a_row"
      THEN <<a, ch, "read">> \in rows
      ELSE KindOf[a] \in Admins \/ <<a, ch, "read">> \in rows

Init ==
    /\ chans = {Lounge, Proj}
    /\ cmn = {Lounge}
    /\ live = {Owner, Chief, Mgr}
    /\ crewOf = [i \in Crew |-> Owner]
    /\ act = NoAct
    /\ n = 0
    /\ rows = IF Variant = "owner_read_in_a_row"
                THEN {<<Owner, c, "read">> : c \in {Lounge, Proj}}
                       \cup {<<i, c, g>> : i \in {Mgr}, c \in {Lounge, Proj}, g \in {"read", "post"}}
                ELSE {<<i, c, g>> : i \in {Mgr}, c \in {Lounge, Proj}, g \in {"read", "post"}}

CreateChannel(a, ch) ==
    /\ a \in live /\ ch \in AllChans \ chans
    /\ (KindOf[a] \in Admins \/ (Variant = "manager_creates_channel" /\ KindOf[a] = "manager"))
    /\ chans' = chans \cup {ch}
    /\ rows' = IF Variant = "owner_read_in_a_row" /\ a = Owner
                 THEN rows \cup {<<Owner, ch, "read">>} ELSE rows
    /\ act' = [kind |-> "create", by |-> a] /\ n' = n + 1
    /\ UNCHANGED <<live, crewOf, cmn>>

GrantTo(a, t, ch, g) ==
    /\ a \in live /\ t \in live /\ ch \in chans
    /\ (KindOf[t] \in Admins \/ KindOf[t] = "bot" \/ ch \in cmn \cup {Proj})   \* a project-bound identity only on its own project or a common room
    /\ (KindOf[a] \in Admins \/ (Variant = "manager_grants" /\ KindOf[a] = "manager"))
    /\ (KindOf[t] # "bot" \/ g \in {"read", "post"} \/ Variant = "bot_ceiling_raised")
    /\ (KindOf[t] # "bot" \/ ch \notin cmn)   \* a bot is never granted on a common room: the access check would refuse it whatever the row said
    /\ rows' = rows \cup {<<t, ch, g>>}
    /\ act' = [kind |-> "grant", by |-> a] /\ n' = n + 1
    /\ UNCHANGED <<chans, live, crewOf, cmn>>

\* Taking a grant back. The correct store refuses a target whose grant stands on its kind (the
\* owner and the chief), which here is a row that is not there to remove.
Revoke(a, t, ch, g) ==
    /\ a \in live /\ <<t, ch, g>> \in rows
    /\ ch \notin cmn   \* a common room is left by retiring, never by taking a grant back
    /\ KindOf[a] \in Admins
    /\ rows' = rows \ {<<t, ch, g>>}
    /\ act' = [kind |-> "revoke", by |-> a] /\ n' = n + 1
    /\ UNCHANGED <<chans, live, crewOf, cmn>>

\* A manager requests a worker: the store issues it, with read and post on the manager's own
\* project channel and on #lounge, if the manager has room in its crew limit.
Request(m, w) ==
    /\ KindOf[m] = "manager" /\ m \in live /\ w \in Crew \ live
    /\ (Cardinality({c \in Crew : c \in live /\ crewOf[c] = m}) < CrewLimit
         \/ Variant = "crew_over_limit")
    /\ live' = live \cup {w}
    /\ crewOf' = [crewOf EXCEPT ![w] = m]
    /\ rows' = rows
         \cup {<<w, Proj, g>> : g \in {"read", "post"}}
         \cup (IF Variant = "issue_skips_lounge" THEN {<<w, c, g>> : c \in cmn \ {Lounge}, g \in {"read", "post"}}
               ELSE IF Variant = "issue_skips_common" THEN {<<w, Lounge, g>> : g \in {"read", "post"}}
               ELSE {<<w, c, g>> : c \in cmn, g \in {"read", "post"}})
         \cup (IF Variant = "crew_on_any_channel"
                 THEN {<<w, c, "read">> : c \in (chans \ cmn) \ {Proj}} ELSE {})
    /\ act' = [kind |-> "request", by |-> m] /\ n' = n + 1
    /\ UNCHANGED <<chans, cmn>>

\* Marking a channel common: every live identity below the owner and the chief gets read and post
\* on it. A bot never does (ADR-0047 increment 3): the backfill skips it, and any grant row it
\* already held on the channel stays (the access check refuses it whatever the row said). Only
\* the owner and the chief do it; the broken copy lets a manager.
SetCommon(a, ch) ==
    /\ a \in live /\ ch \in chans \ cmn
    /\ (KindOf[a] \in Admins \/ (Variant = "manager_sets_common" /\ KindOf[a] = "manager"))
    /\ cmn' = cmn \cup {ch}
    /\ rows' = rows \cup {<<i, ch, g>> : i \in (live \ {Owner, Chief}) \ {Bot}, g \in {"read", "post"}}
    /\ act' = [kind |-> "setcommon", by |-> a] /\ n' = n + 1
    /\ UNCHANGED <<chans, live, crewOf>>

\* Issuing the bot: only the owner or the chief, with no grant at issue. The broken copy lets a
\* manager issue it.
IssueBot(a) ==
    /\ a \in live /\ Bot \notin live
    /\ (KindOf[a] \in Admins \/ (Variant = "manager_issues_bot" /\ KindOf[a] = "manager"))
    /\ live' = live \cup {Bot}
    /\ act' = [kind |-> "issuebot", by |-> a] /\ n' = n + 1
    /\ UNCHANGED <<chans, cmn, crewOf, rows>>

End == UNCHANGED vars

Next ==
    \/ \E a \in Ids, ch \in AllChans : CreateChannel(a, ch)
    \/ \E a \in Ids, t \in Ids, ch \in AllChans, g \in Grants : GrantTo(a, t, ch, g) \/ Revoke(a, t, ch, g)
    \/ \E a \in Ids, ch \in AllChans : SetCommon(a, ch)
    \/ \E w \in Crew : Request(Mgr, w)
    \/ \E a \in Ids : IssueBot(a)
    \/ End

Spec == Init /\ [][Next]_vars

Bounded == n <= 4

TypeOK ==
    /\ chans \subseteq AllChans
    /\ cmn \subseteq chans
    /\ rows \subseteq (Ids \X AllChans \X Grants)
    /\ live \subseteq Ids
    /\ crewOf \in [Crew -> Ids]

\* The owner reads every channel that exists, whatever any command did.
OwnerReadsEverything == \A ch \in chans : CanRead(Owner, ch)

\* Every identity but a bot joins every common room with read and post, whenever it is issued or
\* the room is made (ADR-0047 increment 3: a bot is never in one).
EveryoneInCommonRooms ==
    \A i \in (live \ {Owner, Chief}) \ {Bot} : \A c \in cmn : <<i, c, "read">> \in rows /\ <<i, c, "post">> \in rows

\* A manager's crew has grants on its project channel and #lounge only, and no more than the
\* crew limit is live under it.
CrewOnlyOnOwnProject ==
    \A i \in Crew : i \in live => \A r \in rows : r[1] = i => r[2] \in cmn \cup {Proj}

CrewWithinLimit ==
    Cardinality({c \in Crew : c \in live /\ crewOf[c] = Mgr}) <= CrewLimit

\* The store's access check (`grants::holds`): the rows, except that a bot is never in a common
\* room, whatever row stands behind it (ADR-0047 increment 3).
CanUse(i, ch, g) ==
    IF Variant = "bot_common_check_dropped" THEN <<i, ch, g>> \in rows
    ELSE ~(KindOf[i] = "bot" /\ ch \in cmn) /\ <<i, ch, g>> \in rows

\* A bot holds a grant only where it was granted, never above read and post, and it is never let
\* into a common room by any row (ADR-0047 increment 3).
BotOnlyReadPostGranted ==
    /\ \A r \in rows : r[1] = Bot => r[3] \in {"read", "post"}
    /\ \A ch \in cmn, g \in {"read", "post"} : ~CanUse(Bot, ch, g)

\* Only the owner and the chief create a channel, grant, take a grant back, mark a room common
\* or issue the bot.
OnlyOwnerOrChiefAdministers ==
    [][act'.kind \in {"create", "grant", "revoke", "setcommon", "issuebot"} => KindOf[act'.by] \in Admins]_vars

=============================================================================
