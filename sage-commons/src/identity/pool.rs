//! The name pool (ADR-0047): people who taught us, one handle each.
//!
//! The pool is the embedded seed plus the entries the chief added with `pool-add`, parsed into one
//! typed [`NamePool`]. The rules here are the Rust twin of `scripts/check_agent_identity.py`; the
//! tests run both against the same committed seed and the same mutants.

use crate::ids::Handle;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

const SEED: &str = include_str!("../../../docs/adr/contracts/agent-name-pool.v1.json");

/// A person no longer living, closed set of places. `woman` is read only by the balance rule.
macro_rules! closed_set {
    ($(#[$m:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
        pub enum $name { $(#[serde(rename = $text)] #[value(name = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            #[must_use]
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),+ } }
        }
    };
}

closed_set!(Region {
    Europe => "europe", NorthAmerica => "north-america", LatinAmerica => "latin-america",
    Africa => "africa", MiddleEast => "middle-east", SouthAsia => "south-asia",
    CentralAsia => "central-asia", EastAsia => "east-asia", SoutheastAsia => "southeast-asia",
    Oceania => "oceania",
});
closed_set!(Era {
    Ancient => "ancient", Medieval => "medieval", EarlyModern => "early-modern",
    Nineteenth => "nineteenth", Twentieth => "twentieth",
});
closed_set!(Field {
    Mathematics => "mathematics", Physics => "physics", Astronomy => "astronomy",
    Chemistry => "chemistry", LifeSciences => "life-sciences", Medicine => "medicine",
    EarthScience => "earth-science", Computing => "computing", Engineering => "engineering",
    LogicPhilosophy => "logic-philosophy", SocialScience => "social-science",
});

/// Balance rules, ADR-0047 "The name pool". Provisional choices of the ADR's author.
const MIN_ENTRIES: usize = 200;
const MAX_REGION_PERCENT: usize = 30;
const MIN_WOMEN_PERCENT: usize = 30;
const MIN_PER_FIELD: usize = 10;
const MIN_PER_ERA: [(Era, usize); 5] = [
    (Era::Ancient, 20),
    (Era::Medieval, 30),
    (Era::EarlyModern, 30),
    (Era::Nineteenth, 40),
    (Era::Twentieth, 40),
];
pub const NAME_MAX: usize = 80;
pub const NOTE_MAX: usize = 110;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PoolEntry {
    pub handle: Handle,
    pub name: String,
    /// The English Wikipedia article title: the record that the person is real.
    pub wikipedia: String,
    pub region: Region,
    pub era: Era,
    pub field: Field,
    pub woman: bool,
    pub note: String,
}

/// A rule the pool refused, with the cause (the entry's own values) and the fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PoolRefusal {
    pub code: &'static str,
    pub cause: String,
    pub fix: String,
}

fn refuse(code: &'static str, cause: String, fix: &str) -> PoolRefusal {
    PoolRefusal {
        code,
        cause,
        fix: fix.to_owned(),
    }
}

#[derive(Deserialize)]
struct Seed {
    schema_version: u32,
    reserved: Vec<String>,
    entries: Vec<PoolEntry>,
}

#[derive(Debug, Clone)]
pub struct NamePool {
    reserved: Vec<String>,
    entries: Vec<PoolEntry>,
}

impl NamePool {
    /// The embedded seed plus stored additions, every rule checked.
    ///
    /// # Errors
    /// [`PoolRefusal`] when the seed is malformed or the pool breaks a rule. Commons refuses to
    /// start on this (ADR-0047).
    pub fn load(extras: Vec<PoolEntry>) -> Result<Self, PoolRefusal> {
        Self::from_json(SEED, extras)
    }

    /// # Errors
    /// [`PoolRefusal`] when `json` does not parse or the pool breaks a rule.
    pub fn from_json(json: &str, extras: Vec<PoolEntry>) -> Result<Self, PoolRefusal> {
        let seed: Seed = serde_json::from_str(json).map_err(|e| {
            refuse(
                "bad_entry",
                format!("the name pool does not parse: {e}"),
                "fix the entry named above in docs/adr/contracts/agent-name-pool.v1.json",
            )
        })?;
        if seed.schema_version != 1 {
            return Err(refuse(
                "bad_entry",
                format!("the name pool has schema_version {}", seed.schema_version),
                "use schema_version 1",
            ));
        }
        let mut entries = seed.entries;
        entries.extend(extras);
        let pool = Self {
            reserved: seed.reserved,
            entries,
        };
        pool.validate()?;
        Ok(pool)
    }

    #[must_use]
    pub fn entries(&self) -> &[PoolEntry] {
        &self.entries
    }

    #[must_use]
    pub fn get(&self, handle: &Handle) -> Option<&PoolEntry> {
        self.entries.iter().find(|e| &e.handle == handle)
    }

    #[must_use]
    pub fn is_reserved(&self, handle: &str) -> bool {
        self.reserved.iter().any(|r| r == handle)
    }

    /// Entries whose handle is not in `unavailable`: no live identity holds it and no standing
    /// identity ever held it (the store computes that set from its rows).
    #[must_use]
    pub fn free<'a>(&'a self, unavailable: &HashSet<String>) -> Vec<&'a PoolEntry> {
        self.entries
            .iter()
            .filter(|e| !unavailable.contains(e.handle.as_str()))
            .collect()
    }

    /// Uniform among the free entries. `random` is an argument, as `now` is, so tests are
    /// deterministic. The modulo bias over a few hundred names is below one part in 10^16.
    #[must_use]
    pub fn draw<'a>(free: &[&'a PoolEntry], random: u64) -> Option<&'a PoolEntry> {
        let len = u64::try_from(free.len()).ok().filter(|n| *n > 0)?;
        free.get(usize::try_from(random % len).ok()?).copied()
    }

    fn validate(&self) -> Result<(), PoolRefusal> {
        let mut handles = HashSet::new();
        let mut names = HashSet::new();
        let mut titles = HashSet::new();
        for e in &self.entries {
            self.check_entry(e)?;
            let duplicate = |what: &str, value: &str| {
                refuse(
                    "duplicate_entry",
                    format!("{what} `{value}` is in the pool twice"),
                    "remove one of the two entries",
                )
            };
            if !handles.insert(e.handle.as_str()) {
                return Err(duplicate("the handle", e.handle.as_str()));
            }
            if !names.insert(e.name.as_str()) {
                return Err(duplicate("the name", &e.name));
            }
            if !titles.insert(e.wikipedia.as_str()) {
                return Err(duplicate("the wikipedia title", &e.wikipedia));
            }
        }
        let n = self.entries.len();
        if n < MIN_ENTRIES {
            return Err(refuse(
                "pool_balance",
                format!("the pool has {n} entries, at least {MIN_ENTRIES} are required"),
                "restore the pool entries",
            ));
        }
        for era in MIN_PER_ERA {
            self.floor("era", era.0.as_str(), era.1, |e| e.era == era.0)?;
        }
        for field in Field::ALL {
            self.floor("field", field.as_str(), MIN_PER_FIELD, |e| {
                e.field == *field
            })?;
        }
        for region in Region::ALL {
            self.floor("region", region.as_str(), 1, |e| e.region == *region)?;
        }
        self.balance(&self.entries)
    }

    fn floor(
        &self,
        what: &str,
        value: &str,
        floor: usize,
        pick: impl Fn(&PoolEntry) -> bool,
    ) -> Result<(), PoolRefusal> {
        let count = self.entries.iter().filter(|e| pick(e)).count();
        if count < floor {
            return Err(refuse(
                "pool_balance",
                format!("{what} {value} has {count} entries, at least {floor} are required"),
                "restore the pool entries",
            ));
        }
        Ok(())
    }

    /// Shape, grammar and reserved handles of one entry.
    fn check_entry(&self, e: &PoolEntry) -> Result<(), PoolRefusal> {
        if self.is_reserved(e.handle.as_str()) {
            return Err(refuse(
                "reserved_handle",
                format!("`{}` is reserved for a role or a system", e.handle.as_str()),
                "pick another handle for this person",
            ));
        }
        let bad = |why: String| {
            refuse(
                "bad_entry",
                format!("entry `{}`: {why}", e.handle.as_str()),
                "fix the entry and add it again",
            )
        };
        if e.name.is_empty() || e.name.chars().count() > NAME_MAX {
            return Err(bad(format!("the name must be 1 to {NAME_MAX} characters")));
        }
        if e.wikipedia.is_empty() {
            return Err(bad("the wikipedia title is empty".into()));
        }
        let one_sentence = e.note.ends_with('.') && !e.note.contains('\n');
        if e.note.chars().count() > NOTE_MAX || !one_sentence {
            return Err(bad(format!(
                "the note must be one sentence ending in a full stop, at most {NOTE_MAX} characters"
            )));
        }
        Ok(())
    }

    /// The balance limits that adding can break: no region above 30 percent, women at least 30.
    fn balance(&self, entries: &[PoolEntry]) -> Result<(), PoolRefusal> {
        let n = entries.len();
        let mut by_region: BTreeMap<Region, usize> = BTreeMap::new();
        for e in entries {
            *by_region.entry(e.region).or_default() += 1;
        }
        for (region, count) in by_region {
            if count * 100 > n * MAX_REGION_PERCENT {
                return Err(refuse(
                    "pool_balance",
                    format!(
                        "the pool would have {count} of {n} entries in {} (over {MAX_REGION_PERCENT} percent)",
                        region.as_str()
                    ),
                    "add a person from another region",
                ));
            }
        }
        let women = entries.iter().filter(|e| e.woman).count();
        if women * 100 < n * MIN_WOMEN_PERCENT {
            return Err(refuse(
                "pool_balance",
                format!("the pool would have {women} women of {n} entries (under {MIN_WOMEN_PERCENT} percent)"),
                "add a woman",
            ));
        }
        Ok(())
    }

    /// The rules a new entry must pass, evaluated on the pool as it would be with the entry in it.
    ///
    /// # Errors
    /// [`PoolRefusal`] naming the rule, the entry's own values and the fix.
    pub fn check_add(&self, entry: &PoolEntry) -> Result<(), PoolRefusal> {
        self.check_entry(entry)?;
        for (what, taken) in [
            (
                "handle",
                self.entries.iter().any(|e| e.handle == entry.handle),
            ),
            ("name", self.entries.iter().any(|e| e.name == entry.name)),
            (
                "wikipedia title",
                self.entries.iter().any(|e| e.wikipedia == entry.wikipedia),
            ),
        ] {
            if taken {
                return Err(refuse(
                    "duplicate_entry",
                    format!(
                        "the {what} of `{}` is already in the pool",
                        entry.handle.as_str()
                    ),
                    "the person is already there, or choose another short form for the handle",
                ));
            }
        }
        let mut grown = self.entries.clone();
        grown.push(entry.clone());
        self.balance(&grown)
    }

    /// Add an entry that passed [`NamePool::check_add`].
    pub fn push(&mut self, entry: PoolEntry) {
        self.entries.push(entry);
    }
}

#[cfg(test)]
mod pool_tests;
