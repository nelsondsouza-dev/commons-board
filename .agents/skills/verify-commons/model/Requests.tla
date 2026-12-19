------------------------------ MODULE Requests ------------------------------
(***************************************************************************)
(* How a repository joins the Commons board without Nelson (ADR-0045,      *)
(* increment 4): an access request is filed, then decided once by the     *)
(* chief's rules or by Nelson, or it expires; an approved request is       *)
(* onboarded. The chief approves only a repository that is inside Nelson's *)
(* policy; anything else it sends to Nelson, after which only Nelson       *)
(* decides it.                                                             *)
(*                                                                         *)
(* One action is one locked step on the request's file. Onboarding is a   *)
(* separate step that a crashed tick repeats, so it is modelled as an      *)
(* action that may run any number of times; the correct store makes the    *)
(* repeat a no-op (the manager and the channel exist already).             *)
(* `Variant` selects a deliberately broken copy of one rule; check.sh      *)
(* shows each is caught by its one check.                                  *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Reqs,       \* the requests that may be filed
    InPolicy,   \* the requests whose repository is inside Nelson's policy
    Variant

VARIABLES
    st,         \* request -> "none" | "pending" | "approved" | "rejected" | "expired"
    esc,        \* request -> sent to Nelson
    by,         \* request -> who approved it: "none" | "chief" | "owner"
    onb         \* request -> times its onboarding took effect

vars == <<st, esc, by, onb>>

\* The machine of a request in the code (`request::next`), as <<from, event, to>>.
Edges == {
    <<"pending", "escalate", "pending">>,
    <<"pending", "approve", "approved">>,
    <<"pending", "reject", "rejected">>,
    <<"pending", "expire", "expired">>
}

Init ==
    /\ st = [r \in Reqs |-> "none"]
    /\ esc = [r \in Reqs |-> FALSE]
    /\ by = [r \in Reqs |-> "none"]
    /\ onb = [r \in Reqs |-> 0]

Submit(r) ==
    /\ st[r] = "none"
    /\ st' = [st EXCEPT ![r] = "pending"]
    /\ UNCHANGED <<esc, by, onb>>

\* The chief approves a pending request that was not sent to Nelson, and only inside the policy.
ChiefApprove(r) ==
    /\ st[r] = "pending"
    /\ (~esc[r] \/ Variant = "chief_decides_escalated")
    /\ (r \in InPolicy \/ Variant = "approve_outside_policy"
          \/ (Variant = "chief_decides_escalated" /\ esc[r]))
    /\ st' = [st EXCEPT ![r] = "approved"]
    /\ by' = [by EXCEPT ![r] = "chief"]
    /\ UNCHANGED <<esc, onb>>

\* Outside the policy the chief asks Nelson, once.
Escalate(r) ==
    /\ st[r] = "pending" /\ ~esc[r] /\ r \notin InPolicy
    /\ esc' = [esc EXCEPT ![r] = TRUE]
    /\ UNCHANGED <<st, by, onb>>

OwnerApprove(r) ==
    /\ st[r] = "pending"
    /\ st' = [st EXCEPT ![r] = "approved"]
    /\ by' = [by EXCEPT ![r] = "owner"]
    /\ UNCHANGED <<esc, onb>>

\* Nelson rejects. The broken copy lets a reject land on an approved request, after its onboarding.
Reject(r) ==
    /\ (st[r] = "pending" \/ (Variant = "reject_after_approve" /\ st[r] = "approved"))
    /\ st' = [st EXCEPT ![r] = "rejected"]
    /\ UNCHANGED <<esc, by, onb>>

Expire(r) ==
    /\ (st[r] = "pending" \/ (Variant = "expire_approved" /\ st[r] = "approved"))
    /\ st' = [st EXCEPT ![r] = "expired"]
    /\ UNCHANGED <<esc, by, onb>>

\* Onboarding takes effect once the request is approved, and again, harmlessly, if a tick repeats it.
Onboard(r) ==
    /\ (st[r] = "approved" \/ (Variant = "onboard_before_decision" /\ st[r] = "pending"))
    /\ onb' = [onb EXCEPT ![r] =
                 IF Variant = "onboard_twice" THEN @ + 1 ELSE 1]
    /\ UNCHANGED <<st, esc, by>>

End == UNCHANGED vars

Next ==
    \/ \E r \in Reqs : Submit(r) \/ ChiefApprove(r) \/ Escalate(r) \/ OwnerApprove(r)
                       \/ Reject(r) \/ Expire(r) \/ Onboard(r)
    \/ End

Spec == Init /\ [][Next]_vars

Bounded == \A r \in Reqs : onb[r] <= 3

TypeOK ==
    /\ st \in [Reqs -> {"none", "pending", "approved", "rejected", "expired"}]
    /\ esc \in [Reqs -> BOOLEAN]
    /\ by \in [Reqs -> {"none", "chief", "owner"}]
    /\ onb \in [Reqs -> 0..3]

\* Nothing is onboarded unless its request is approved.
OnboardOnlyApproved == \A r \in Reqs : onb[r] > 0 => st[r] = "approved"

\* An approved request is onboarded at most once, however often a tick repeats the step.
OnboardOnce == \A r \in Reqs : onb[r] <= 1

\* The chief never approves outside Nelson's policy: an approval is the owner's or inside the policy.
ApprovalWithinPolicy == \A r \in Reqs : st[r] = "approved" => (by[r] = "owner" \/ r \in InPolicy)

\* A request sent to Nelson is approved only by Nelson.
EscalatedOnlyOwnerApproves == \A r \in Reqs : (st[r] = "approved" /\ esc[r]) => by[r] = "owner"

\* A rejected request was never acted on.
RejectedNeverActed == \A r \in Reqs : st[r] = "rejected" => onb[r] = 0

\* A decided request never changes.
TerminalAbsorbs ==
    [][\A r \in Reqs : st[r] \in {"approved", "rejected", "expired"} => st'[r] = st[r]]_vars

\* Every change of a request's state is an edge of the machine.
OnlyRequestEdges ==
    [][\A r \in Reqs :
         (st[r] \in {"pending", "approved", "rejected", "expired"} /\ st'[r] # st[r])
           => \E ev \in {x[2] : x \in Edges} : <<st[r], ev, st'[r]>> \in Edges]_vars

=============================================================================
