//! Project records, parsed once at the boundary into types that cannot hold an invalid record.

use crate::error::StoreError;
use crate::ids::ProjectId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid registry: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("project {0} is listed twice")]
    Duplicate(ProjectId),
}

/// What a memory file holds for the manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Todo,
    Plan,
    Decisions,
}

/// A file or directory inside the repository that the manager is built from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryRef {
    pub kind: MemoryKind,
    #[serde(deserialize_with = "inside_repo")]
    pub path: PathBuf,
}

/// One project Sage manages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawRecord")]
pub struct ProjectRecord {
    pub id: ProjectId,
    /// Absolute and normalised.
    pub path: PathBuf,
    /// An `https://` remote.
    pub remote: String,
    /// The ship-gate command a manager appends `--repo <tree> begin|run|attest` to (ADR-0040);
    /// never empty, no empty argument.
    pub gate: Vec<String>,
    /// Never empty.
    pub memory: Vec<MemoryRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRecord {
    id: ProjectId,
    path: PathBuf,
    remote: String,
    gate: Vec<String>,
    memory: Vec<MemoryRef>,
}

impl TryFrom<RawRecord> for ProjectRecord {
    type Error = String;
    fn try_from(raw: RawRecord) -> Result<Self, Self::Error> {
        let normal = |c: Component<'_>| matches!(c, Component::RootDir | Component::Normal(_));
        if !raw.path.is_absolute() || !raw.path.components().all(normal) {
            return Err(format!("{}: path must be absolute and normalised", raw.id));
        }
        if raw
            .remote
            .strip_prefix("https://")
            .is_none_or(str::is_empty)
        {
            return Err(format!("{}: remote must be an https URL", raw.id));
        }
        if raw.gate.is_empty() || raw.gate.iter().any(String::is_empty) {
            return Err(format!("{}: gate must be a non-empty argv", raw.id));
        }
        if raw.memory.is_empty() {
            return Err(format!("{}: memory must name at least one file", raw.id));
        }
        Ok(ProjectRecord {
            id: raw.id,
            path: raw.path,
            remote: raw.remote,
            gate: raw.gate,
            memory: raw.memory,
        })
    }
}

fn inside_repo<'de, D: serde::Deserializer<'de>>(de: D) -> Result<PathBuf, D::Error> {
    let path = PathBuf::deserialize(de)?;
    let inside = path.components().next().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)));
    if inside {
        Ok(path)
    } else {
        Err(serde::de::Error::custom(format!(
            "memory path {} must be relative and stay inside the repository",
            path.display()
        )))
    }
}

/// A memory reference resolved on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFile {
    pub kind: MemoryKind,
    pub path: PathBuf,
}

impl ProjectRecord {
    /// The record's memory as canonical absolute paths, all present on disk and inside the repo.
    ///
    /// # Errors
    /// Returns [`StoreError::MemoryMissing`] for the first path that cannot be resolved, and
    /// [`StoreError::MemoryEscapes`] for the first one whose symlinks lead outside the repository.
    pub fn resolve_memory(&self) -> Result<Vec<MemoryFile>, StoreError> {
        let root = self
            .path
            .canonicalize()
            .map_err(|_| StoreError::MemoryMissing(self.path.clone()))?;
        self.memory
            .iter()
            .map(|m| {
                let joined = self.path.join(&m.path);
                let path = joined
                    .canonicalize()
                    .map_err(|_| StoreError::MemoryMissing(joined))?;
                if path.starts_with(&root) {
                    Ok(MemoryFile { kind: m.kind, path })
                } else {
                    Err(StoreError::MemoryEscapes(path))
                }
            })
            .collect()
    }
}

/// Every project record, with unique ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    pub projects: Vec<ProjectRecord>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegistry {
    project: Vec<ProjectRecord>,
}

impl Registry {
    /// # Errors
    /// Returns [`RegistryError`] for invalid TOML, an invalid record, or a repeated id.
    pub fn parse(text: &str) -> Result<Self, RegistryError> {
        let raw: RawRegistry = toml::from_str(text)?;
        let mut seen = BTreeSet::new();
        for record in &raw.project {
            if !seen.insert(&record.id) {
                return Err(RegistryError::Duplicate(record.id.clone()));
            }
        }
        Ok(Registry {
            projects: raw.project,
        })
    }

    /// # Errors
    /// Returns [`RegistryError::Read`] when the file cannot be read, else as [`Registry::parse`].
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        let text = std::fs::read_to_string(path).map_err(|source| RegistryError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text)
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
