//! Durable state for Sage's projects, managers and tasks (ADR-0038).
//!
//! Each lifecycle is a pure state machine (`project`, `manager`, `task`, `effect`, `signal`). The store
//! commits every transition, its step log row and the effects it authorises in one SQLite
//! transaction, so a restart resumes instead of repeating a side effect.

pub mod effect;
pub mod error;
pub mod ids;
pub mod manager;
pub mod project;
pub mod registry;
pub mod signal;
pub mod store;
pub mod task;

#[cfg(test)]
mod model_tests;

/// A scratch directory under the build's target directory, never `/tmp` (a RAM disk here).
#[cfg(test)]
pub(crate) fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe
        .ancestors()
        .nth(3)
        .expect("test binaries live in <target>/<profile>/deps");
    let root = target.join("sage-durable-scratch");
    std::fs::create_dir_all(&root).expect("create scratch root");
    tempfile::tempdir_in(root).expect("create scratch dir")
}
