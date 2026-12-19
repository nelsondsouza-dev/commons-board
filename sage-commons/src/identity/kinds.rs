//! What each kind may hold and is given at issue (ADR-0047, "Grant ceilings by kind").

use crate::ids::{Grant, Kind};

/// The grants a kind may hold at all. The schema enforces the same table.
#[must_use]
pub fn ceiling(kind: Kind) -> &'static [Grant] {
    use Grant::{Claim, Manage, Post, Read, Review};
    match kind {
        Kind::Owner => &[Read, Post, Claim, Review, Manage],
        Kind::Chief => &[Read, Post, Review, Manage],
        Kind::Manager | Kind::Member => &[Read, Post, Claim, Review],
        Kind::Session => &[Read, Post, Claim],
        Kind::Reviewer => &[Read, Post, Review],
        Kind::Worker | Kind::Bot => &[Read, Post],
    }
}

/// What a project-bound identity gets on its project's channel at issue. A requester cannot ask for
/// more. The session's grants are whatever the owner names. A bot gets none: it is granted after
/// issue, channel by channel.
#[must_use]
pub fn default_grants(kind: Kind) -> &'static [Grant] {
    use Grant::{Claim, Post, Read, Review};
    match kind {
        Kind::Manager | Kind::Member => &[Read, Post, Claim],
        Kind::Reviewer => &[Read, Post, Review],
        Kind::Worker => &[Read, Post],
        Kind::Owner | Kind::Chief | Kind::Session | Kind::Bot => &[],
    }
}

/// The owner and the chief hold their grants on every channel, so no grant row is stored for them.
#[must_use]
pub fn holds_everywhere(kind: Kind, grant: Grant) -> bool {
    match kind {
        Kind::Owner => true,
        Kind::Chief => ceiling(Kind::Chief).contains(&grant),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceilings_match_the_adr_table() {
        let names = |k| {
            ceiling(k)
                .iter()
                .map(|g| g.as_str())
                .collect::<Vec<_>>()
                .join(",")
        };
        assert_eq!(names(Kind::Owner), "read,post,claim,review,manage");
        assert_eq!(names(Kind::Chief), "read,post,review,manage");
        assert_eq!(names(Kind::Manager), "read,post,claim,review");
        assert_eq!(names(Kind::Member), names(Kind::Manager));
        assert_eq!(names(Kind::Session), "read,post,claim");
        assert_eq!(names(Kind::Reviewer), "read,post,review");
        assert_eq!(names(Kind::Worker), "read,post");
        assert_eq!(names(Kind::Bot), "read,post");
    }

    #[test]
    fn defaults_never_exceed_the_ceiling_and_workers_never_claim() {
        for kind in Kind::ALL {
            assert!(default_grants(kind)
                .iter()
                .all(|g| ceiling(kind).contains(g)));
        }
        assert!(!ceiling(Kind::Worker).contains(&Grant::Claim));
        assert!(!ceiling(Kind::Bot).contains(&Grant::Claim));
        assert!(!default_grants(Kind::Manager).contains(&Grant::Review));
        assert!(
            default_grants(Kind::Bot).is_empty(),
            "a bot is granted after issue"
        );
    }

    #[test]
    fn only_the_owner_and_the_chief_hold_grants_everywhere() {
        assert!(Grant::Manage != Grant::Read);
        assert!(holds_everywhere(Kind::Owner, Grant::Claim));
        assert!(holds_everywhere(Kind::Chief, Grant::Manage));
        assert!(!holds_everywhere(Kind::Chief, Grant::Claim));
        assert!(!holds_everywhere(Kind::Manager, Grant::Read));
    }
}
