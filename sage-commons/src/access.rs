//! Who reads and who administers (ADR-0045 "increment 2", `Access.tla`).
//!
//! Nothing is private from the owner: there are no direct messages and no hidden channels, so the
//! owner reads every channel and no command can take that away. Only the owner and the chief
//! administer: create a channel, grant a grant, take one back, archive a channel, add an identity.
//! A manager only requests per-run crew for its own project. Each rule is one function here, so the
//! operation table, the handlers and the tests name one place.

use crate::ids::Kind;

/// The channel every identity joins when it is issued (read and post). Created by `commons init`,
/// or by the migration in [`crate::store::Store::open`] on a store that predates it.
pub const LOUNGE: &str = "lounge";

/// The chief's own channel: where it asks Nelson to decide what is not its to decide.
pub const CHIEF_CHANNEL: &str = "sage";

/// Whether a kind may administer the board: create channels, grant, take grants back, archive and
/// issue identities (`Access.tla` `OnlyOwnerOrChiefAdministers`).
#[must_use]
pub fn administers(kind: Kind) -> bool {
    matches!(kind, Kind::Owner | Kind::Chief)
}

/// Whether a kind reads every channel by being what it is, so no grant row stands behind it and no
/// command can remove it (`Access.tla` `OwnerReadsEverything`; the chief reads everywhere too).
#[must_use]
pub fn reads_everywhere(kind: Kind) -> bool {
    matches!(kind, Kind::Owner | Kind::Chief)
}

/// Whether a kind joins the common rooms: at issue, and when a channel is made common. A bot never
/// does (ADR-0047 increment 3, `Access.tla`): it reaches only the channels it is granted, so the
/// access check refuses it on a common room even one it was granted before the room was made.
#[must_use]
pub fn joins_common_rooms(kind: Kind) -> bool {
    kind != Kind::Bot
}

/// The operations that administer. Each must be callable by the owner and the chief alone: the
/// table test `administering_operations_need_the_owner_or_the_chief` reads this list against
/// [`crate::ops::OPS`].
pub const ADMIN_OPS: &[&str] = &[
    "channel-create",
    "channel-set-common",
    "archive",
    "grant",
    "revoke-grant",
    "identity-issue",
    "identity-set-limits",
    "pool-add",
    "request-decide",
    "identity-set-wake",
    "task-sweep",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_and_the_chief_administer_and_read_everywhere() {
        for kind in Kind::ALL {
            let top = matches!(kind, Kind::Owner | Kind::Chief);
            assert_eq!(administers(kind), top, "{kind}");
            assert_eq!(reads_everywhere(kind), top, "{kind}");
        }
    }

    #[test]
    fn a_bot_never_joins_the_common_rooms_and_every_other_kind_does() {
        for kind in Kind::ALL {
            assert_eq!(joins_common_rooms(kind), kind != Kind::Bot, "{kind}");
        }
    }
}
