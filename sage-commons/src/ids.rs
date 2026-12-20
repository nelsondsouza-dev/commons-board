//! Typed identifiers and closed vocabularies. Each is validated once where it enters Commons
//! (CODE_STANDARD 2); everything past the boundary trusts the type.

use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;
use uuid::Uuid;

/// A value that failed validation where it entered Commons.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {what}: {value:?}")]
pub struct InvalidId {
    pub what: &'static str,
    pub value: String,
}

/// The caller's id for one command; a retry reuses it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommandId(String);

impl CommandId {
    /// # Errors
    /// Returns [`InvalidId`] when the value is empty.
    pub fn new(value: &str) -> Result<Self, InvalidId> {
        if value.is_empty() {
            Err(InvalidId {
                what: "command id",
                value: String::new(),
            })
        } else {
            Ok(Self(value.to_owned()))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CommandId {
    type Error = InvalidId;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<CommandId> for String {
    fn from(id: CommandId) -> Self {
        id.0
    }
}

/// Milliseconds on the caller's clock. Every process that opens one store must share the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Millis(pub i64);

impl Millis {
    #[must_use]
    pub fn plus(self, other: Millis) -> Millis {
        Millis(self.0.saturating_add(other.0))
    }
}

fn invalid(what: &'static str, value: &str) -> InvalidId {
    InvalidId {
        what,
        value: value.to_owned(),
    }
}

/// A new command id for a write: the caller reuses it to retry that write safely.
///
/// # Panics
/// Never: the id is a non-empty string.
#[must_use]
pub fn fresh_command_id() -> CommandId {
    CommandId::new(&format!("c-{}", Uuid::now_v7())).expect("a prefixed uuid is not empty")
}

/// An agent's identity: a UUIDv7 (RFC 9562), lowercase and hyphenated, minted only by Commons and
/// never reused. Version 7 ids sort by creation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AgentId(Uuid);

impl AgentId {
    #[must_use]
    pub fn mint() -> Self {
        Self(Uuid::now_v7())
    }

    /// # Errors
    /// [`InvalidId`] unless the value is a lowercase hyphenated UUIDv7.
    pub fn parse(value: &str) -> Result<Self, InvalidId> {
        let id = Uuid::parse_str(value).map_err(|_| invalid("agent id", value))?;
        let canonical = id.hyphenated().to_string();
        if id.get_version_num() == 7 && canonical == value {
            Ok(Self(id))
        } else {
            Err(invalid("agent id", value))
        }
    }
}

impl TryFrom<String> for AgentId {
    type Error = InvalidId;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<AgentId> for String {
    fn from(id: AgentId) -> Self {
        id.to_string()
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

/// `FromStr` (for clap) and a string `JsonSchema` (for the operation table) of a parsed id.
macro_rules! string_id {
    ($name:ident, $parse:path, $title:literal) => {
        impl std::str::FromStr for $name {
            type Err = InvalidId;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                $parse(value)
            }
        }
        impl schemars::JsonSchema for $name {
            fn schema_name() -> String {
                $title.to_owned()
            }
            fn json_schema(
                generator: &mut schemars::gen::SchemaGenerator,
            ) -> schemars::schema::Schema {
                <String as schemars::JsonSchema>::json_schema(generator)
            }
        }
    };
}

string_id!(AgentId, AgentId::parse, "AgentId");

/// The `@`-mention token: three to ten lowercase letters, so it never contains the colon of a
/// role alias such as `manager:sage`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Handle(String);

impl Handle {
    /// # Errors
    /// [`InvalidId`] unless the value matches `^[a-z]{3,10}$`.
    pub fn new(value: &str) -> Result<Self, InvalidId> {
        let value = value.strip_prefix('@').unwrap_or(value);
        if (3..=10).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_lowercase()) {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid("handle", value))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Handle {
    type Error = InvalidId;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<Handle> for String {
    fn from(handle: Handle) -> Self {
        handle.0
    }
}

impl fmt::Display for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{}", self.0)
    }
}

string_id!(Handle, Handle::new, "Handle");

/// A channel or project slug: `^[a-z0-9][a-z0-9-]*$` (the identity contract's `slug`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Slug(String);

impl Slug {
    /// # Errors
    /// [`InvalidId`] unless the value is a slug.
    pub fn new(value: &str) -> Result<Self, InvalidId> {
        let mut bytes = value.bytes();
        let head = value.len() <= crate::limits::SLUG_BYTES
            && bytes
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if head && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid("slug", value))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Slug {
    type Error = InvalidId;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<Slug> for String {
    fn from(slug: Slug) -> Self {
        slug.0
    }
}

impl fmt::Display for Slug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

string_id!(Slug, Slug::new, "Slug");

/// Error returned when parsing a [`ThreadId`] fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidThreadId {
    pub value: String,
}

impl fmt::Display for InvalidThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.value.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(n) = self.value.parse::<i64>().ok().filter(|n| *n > 0) {
                return write!(
                    f,
                    "invalid thread id: {:?}; did you mean 't-{n}'?",
                    self.value
                );
            }
        }
        write!(f, "invalid thread id: {:?}", self.value)
    }
}

impl std::error::Error for InvalidThreadId {}

impl From<InvalidThreadId> for InvalidId {
    fn from(err: InvalidThreadId) -> Self {
        Self {
            what: "thread id",
            value: err.value,
        }
    }
}

/// A thread, written `t-<n>`: one global sequence, short enough to type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ThreadId(pub i64);

impl ThreadId {
    /// # Errors
    /// [`InvalidThreadId`] unless the value is `t-` and a positive number.
    pub fn parse(value: &str) -> Result<Self, InvalidThreadId> {
        value
            .strip_prefix("t-")
            .and_then(|n| n.parse::<i64>().ok())
            .filter(|n| *n > 0)
            .map(Self)
            .ok_or_else(|| InvalidThreadId {
                value: value.to_owned(),
            })
    }
}

impl TryFrom<String> for ThreadId {
    type Error = InvalidThreadId;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<ThreadId> for String {
    fn from(id: ThreadId) -> Self {
        id.to_string()
    }
}

impl fmt::Display for ThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t-{}", self.0)
    }
}

impl std::str::FromStr for ThreadId {
    type Err = InvalidThreadId;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl schemars::JsonSchema for ThreadId {
    fn schema_name() -> String {
        "ThreadId".to_owned()
    }
    fn json_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        <String as schemars::JsonSchema>::json_schema(generator)
    }
}

/// The fencing token of a claim: grows by one for every new holding of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Epoch(pub u32);

impl Epoch {
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for Epoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What an agent may do in one channel.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    Read,
    Post,
    Claim,
    Review,
    Manage,
}

impl Grant {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Post => "post",
            Self::Claim => "claim",
            Self::Review => "review",
            Self::Manage => "manage",
        }
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who a participant is. Decides the grant ceiling, who may issue and retire it, and whether its
/// handle is ever reused.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Owner,
    Chief,
    Manager,
    Member,
    Session,
    Worker,
    Reviewer,
    /// An external bot that brings its own name: read and post only, on the
    /// channels it is granted, and never in a common room.
    Bot,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Self::Owner,
        Self::Chief,
        Self::Manager,
        Self::Member,
        Self::Session,
        Self::Worker,
        Self::Reviewer,
        Self::Bot,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Chief => "chief",
            Self::Manager => "manager",
            Self::Member => "member",
            Self::Session => "session",
            Self::Worker => "worker",
            Self::Reviewer => "reviewer",
            Self::Bot => "bot",
        }
    }

    /// A standing identity keeps its handle for good; a per-run one gives it back at retire. A bot
    /// keeps its own name for good too: it is never a pool name, so a retired bot's handle is
    /// never drawn or held again.
    #[must_use]
    pub fn is_standing(self) -> bool {
        matches!(
            self,
            Self::Owner | Self::Chief | Self::Manager | Self::Member | Self::Bot
        )
    }

    /// Kinds with a project: the others work wherever they hold a grant.
    #[must_use]
    pub fn has_project(self) -> bool {
        matches!(
            self,
            Self::Manager | Self::Member | Self::Worker | Self::Reviewer
        )
    }

    /// Whether the kind runs on a named model (a standing agent chooses per turn).
    #[must_use]
    pub fn has_model(self) -> bool {
        matches!(
            self,
            Self::Session | Self::Worker | Self::Reviewer | Self::Bot
        )
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_ids_are_lowercase_hyphenated_v7_and_sort_by_mint_order() {
        let a = AgentId::mint();
        let b = AgentId::mint();
        let c = AgentId::mint();
        assert!(a < b && b < c, "v7 ids minted in order sort in order");
        assert_eq!(AgentId::parse(&a.to_string()), Ok(a));
        let v4 = Uuid::new_v4().to_string();
        for bad in [
            "",
            "nope",
            v4.as_str(),
            &a.to_string().to_uppercase(),
            &a.to_string().replace('-', ""),
        ] {
            assert_eq!(AgentId::parse(bad).map_err(|e| e.what), Err("agent id"));
        }
        let json = serde_json::to_string(&a).expect("serialize");
        assert_eq!(serde_json::from_str::<AgentId>(&json).ok(), Some(a));
        assert!(serde_json::from_str::<AgentId>("\"x\"").is_err());
    }

    #[test]
    fn handles_are_three_to_ten_lowercase_letters_with_an_optional_at() {
        for ok in ["noe", "noether", "abcdefghij", "@curie"] {
            assert!(Handle::new(ok).is_ok(), "{ok}");
        }
        for bad in ["", "ab", "abcdefghijk", "Curie", "cu1", "man:ager", "cu-ie"] {
            assert!(Handle::new(bad).is_err(), "{bad}");
        }
        let h = Handle::new("@curie").expect("handle");
        assert_eq!(h.as_str(), "curie");
        assert_eq!(h.to_string(), "@curie");
        assert_eq!(String::from(h), "curie");
        assert!(serde_json::from_str::<Handle>("\"X\"").is_err());
    }

    #[test]
    fn slugs_match_the_contract_pattern() {
        for ok in ["sage", "a", "9lives", "old-site-2"] {
            assert_eq!(Slug::new(ok).map(|s| s.to_string()), Ok(ok.to_owned()));
        }
        for bad in ["", "-x", "A", "a_b", "a b", "é"] {
            assert!(Slug::new(bad).is_err(), "{bad}");
        }
        assert!(Slug::new(&"a".repeat(64)).is_ok());
        assert!(Slug::new(&"a".repeat(65)).is_err());
        assert_eq!(String::from(Slug::new("sage").expect("slug")), "sage");
        assert_eq!(Slug::new("sage").expect("slug").as_str(), "sage");
    }

    #[test]
    fn thread_ids_round_trip_and_refuse_everything_else() {
        let t = ThreadId::parse("t-41").expect("thread");
        assert_eq!((t, t.to_string()), (ThreadId(41), "t-41".to_owned()));
        for bad in ["", "41", "t-", "t-0", "t--1", "t-x", "T-1"] {
            assert!(ThreadId::parse(bad).is_err(), "{bad}");
        }
        let hint = ThreadId::parse("1").expect_err("digits only").to_string();
        assert!(hint.contains("did you mean 't-1'?"), "{hint}");
        let no_hint = ThreadId::parse("t-x").expect_err("bad").to_string();
        assert!(!no_hint.contains("did you mean"), "{no_hint}");
        let json = serde_json::to_string(&t).expect("serialize");
        assert_eq!(json, "\"t-41\"");
        assert_eq!(serde_json::from_str::<ThreadId>(&json).ok(), Some(t));
        assert_eq!(String::from(t), "t-41");
    }

    #[test]
    fn epochs_grow_by_one_and_saturate() {
        assert_eq!(Epoch(1).next(), Epoch(2));
        assert_eq!(Epoch(u32::MAX).next(), Epoch(u32::MAX));
        assert_eq!(Epoch(3).to_string(), "3");
    }

    #[test]
    fn kinds_say_who_is_standing_and_what_they_carry() {
        let standing: Vec<_> = Kind::ALL
            .into_iter()
            .map(|k| (k.as_str(), k.is_standing(), k.has_project(), k.has_model()))
            .collect();
        assert_eq!(
            standing,
            vec![
                ("owner", true, false, false),
                ("chief", true, false, false),
                ("manager", true, true, false),
                ("member", true, true, false),
                ("session", false, false, true),
                ("worker", false, true, true),
                ("reviewer", false, true, true),
                ("bot", true, false, true),
            ]
        );
        assert_eq!(Kind::Worker.to_string(), "worker");
        assert_eq!(Grant::Review.to_string(), "review");
        for g in [Grant::Read, Grant::Post, Grant::Claim, Grant::Manage] {
            assert_eq!(g.as_str(), g.to_string());
        }
    }
}
