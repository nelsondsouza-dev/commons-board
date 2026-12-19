//! Typed identifiers and the clock unit. Each is validated once where it is made.

use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// A value that failed validation where it entered the core.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {what}: {value:?}")]
pub struct InvalidId {
    pub what: &'static str,
    pub value: String,
}

/// A project slug: a lowercase letter, then lowercase letters, digits or `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectId(String);

impl ProjectId {
    /// # Errors
    /// Returns [`InvalidId`] unless the value is a slug.
    pub fn new(value: &str) -> Result<Self, InvalidId> {
        let mut chars = value.chars();
        let head_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        let tail_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if head_ok && tail_ok {
            Ok(Self(value.to_owned()))
        } else {
            Err(InvalidId {
                what: "project id",
                value: value.to_owned(),
            })
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProjectId {
    type Error = InvalidId;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<ProjectId> for String {
    fn from(id: ProjectId) -> Self {
        id.0
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

macro_rules! text_id {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// # Errors
            /// Returns [`InvalidId`] when the value is empty.
            pub fn new(value: &str) -> Result<Self, InvalidId> {
                if value.is_empty() {
                    Err(InvalidId { what: $what, value: String::new() })
                } else {
                    Ok(Self(value.to_owned()))
                }
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidId;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(&value)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }
    };
}

text_id!(
    /// The caller's id for one command; a retry reuses it.
    CommandId,
    "command id"
);
text_id!(
    /// The key a sleeping task waits on for a signal.
    SignalKey,
    "signal key"
);
text_id!(
    /// Who holds an effect's lease.
    LeaseOwner,
    "lease owner"
);

macro_rules! row_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub struct $name(pub i64);
    };
}

row_id!(
    /// A manager instance.
    ManagerId
);
row_id!(
    /// A task.
    TaskId
);
row_id!(
    /// An effect in the outbox.
    EffectId
);
row_id!(
    /// A position in the step log; strictly increasing.
    StepSeq
);

/// Milliseconds on the caller's clock. Every process that opens one store must share the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Millis(pub i64);

impl Millis {
    #[must_use]
    pub fn plus(self, other: Millis) -> Millis {
        Millis(self.0.saturating_add(other.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_ids_are_slugs() {
        for ok in ["sage", "a", "alfred-2", "x-y-z9"] {
            assert_eq!(ProjectId::new(ok).map(String::from), Ok(ok.to_owned()));
        }
        for bad in ["", "Sage", "9lives", "-x", "a_b", "a b", "a/b", "é"] {
            let err = ProjectId::new(bad).expect_err(bad);
            assert_eq!(err.what, "project id");
            assert_eq!(err.value, bad);
        }
    }

    #[test]
    fn project_id_round_trips_through_json_and_rejects_bad_json() {
        let id = ProjectId::new("skills").expect("slug");
        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(json, "\"skills\"");
        assert_eq!(
            serde_json::from_str::<ProjectId>(&json).ok(),
            Some(id.clone())
        );
        assert!(serde_json::from_str::<ProjectId>("\"Not A Slug\"").is_err());
        assert_eq!(id.to_string(), "skills");
        assert_eq!(id.as_str(), "skills");
    }

    #[test]
    fn text_ids_refuse_empty_values() {
        assert_eq!(
            CommandId::new("c-1").map(|c| c.as_str().to_owned()),
            Ok("c-1".to_owned())
        );
        assert_eq!(CommandId::new("").map_err(|e| e.what), Err("command id"));
        assert_eq!(SignalKey::new("").map_err(|e| e.what), Err("signal key"));
        assert_eq!(LeaseOwner::new("").map_err(|e| e.what), Err("lease owner"));
        assert!(serde_json::from_str::<SignalKey>("\"\"").is_err());
        let key: SignalKey = serde_json::from_str("\"approve\"").expect("key");
        assert_eq!(String::from(key), "approve");
    }

    #[test]
    fn millis_add_saturates() {
        assert_eq!(Millis(5).plus(Millis(7)), Millis(12));
        assert_eq!(Millis(i64::MAX).plus(Millis(1)), Millis(i64::MAX));
    }

    mod arbitrary_input {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(512))]

            #[test]
            fn project_id_accepts_exactly_slugs(value in "\\PC{0,12}|[a-z][a-z0-9-]{0,12}") {
                let slug = value.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                    && value.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
                match ProjectId::new(&value) {
                    Ok(id) => {
                        prop_assert!(slug);
                        prop_assert_eq!(id.as_str(), value.as_str());
                        let json = serde_json::to_string(&id).expect("serialize");
                        prop_assert_eq!(serde_json::from_str::<ProjectId>(&json).ok(), Some(id));
                    }
                    Err(err) => {
                        prop_assert!(!slug);
                        prop_assert_eq!(err.value, value);
                    }
                }
            }

            #[test]
            fn project_id_deserialize_never_panics_on_arbitrary_json(text in "\\PC{0,24}") {
                let _ = serde_json::from_str::<ProjectId>(&text);
                let _ = serde_json::from_str::<CommandId>(&text);
            }
        }
    }
}
