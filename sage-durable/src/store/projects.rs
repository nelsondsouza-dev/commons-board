//! Project and manager commands, seeding from the registry, and building a manager from a record.

use super::{json, log_created, log_step, parse, tasks, Ctx, Receipt, Store};
use crate::error::{Machine, StoreError};
use crate::ids::{CommandId, ManagerId, Millis, ProjectId};
use crate::manager::{self, ManagerEvent, ManagerState};
use crate::project::{self, ProjectEvent, ProjectState};
use crate::registry::{MemoryFile, ProjectRecord, Registry};
use crate::task::TaskEvent;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectView {
    pub state: ProjectState,
    pub record: ProjectRecord,
}

/// What a manager is built from: its id, its project's record, and that record's memory files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerSeed {
    pub manager: ManagerId,
    pub record: ProjectRecord,
    pub memory: Vec<MemoryFile>,
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Request<'a> {
    ProjectEvent {
        project: &'a ProjectId,
        event: ProjectEvent,
    },
    EnsureManager {
        project: &'a ProjectId,
    },
    ManagerEvent {
        manager: ManagerId,
        event: ManagerEvent,
    },
}

pub(crate) fn load_project(c: &Connection, id: &ProjectId) -> Result<ProjectView, StoreError> {
    let row: Option<(String, String)> = c
        .prepare_cached("SELECT state, record FROM projects WHERE id = ?1")?
        .query_row([id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (state, record) = row.ok_or_else(|| StoreError::UnknownProject(id.clone()))?;
    Ok(ProjectView {
        state: parse(&state)?,
        record: parse(&record)?,
    })
}

pub(crate) fn load_manager(
    c: &Connection,
    id: ManagerId,
) -> Result<(ProjectId, ManagerState), StoreError> {
    let row: Option<(String, String)> = c
        .prepare_cached("SELECT project_id, state FROM managers WHERE id = ?1")?
        .query_row([id.0], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (project, state) = row.ok_or(StoreError::UnknownManager(id))?;
    Ok((ProjectId::new(&project)?, parse(&state)?))
}

fn live_manager(c: &Connection, project: &ProjectId) -> Result<Option<ManagerId>, StoreError> {
    Ok(
        c.prepare_cached("SELECT id FROM managers WHERE project_id = ?1 AND status = 'active'")?
            .query_row([project.as_str()], |r| r.get(0).map(ManagerId))
            .optional()?,
    )
}

fn apply_manager(
    c: &Connection,
    ctx: &Ctx<'_>,
    id: ManagerId,
    event: ManagerEvent,
) -> Result<ManagerState, StoreError> {
    let (_, from) = load_manager(c, id)?;
    let to = manager::next(from, event)?;
    c.prepare_cached("UPDATE managers SET state = ?2 WHERE id = ?1")?
        .execute(params![id.0, json(&to)?])?;
    log_step(
        c,
        ctx,
        Machine::Manager,
        &id.0.to_string(),
        &event,
        Some(&from),
        &to,
    )?;
    Ok(to)
}

const INSERT_PROJECT: &str = "INSERT INTO projects (id, record, state) VALUES (?1, ?2, ?3)";

impl Store {
    /// Registers new projects as active and refreshes the record of known ones. Project state is
    /// never changed here, and projects missing from the registry are left alone. Returns how
    /// many projects were new.
    ///
    /// # Errors
    /// Only storage errors.
    pub fn seed_projects(&mut self, registry: &Registry, now: Millis) -> Result<usize, StoreError> {
        self.converge(now, |c, ctx| {
            let mut added = 0;
            for record in &registry.projects {
                let (id, text) = (record.id.as_str(), json(record)?);
                let known = c
                    .prepare_cached("UPDATE projects SET record = ?2 WHERE id = ?1")?
                    .execute(params![id, text])?;
                if known == 0 {
                    let state = ProjectState::Active;
                    c.prepare_cached(INSERT_PROJECT)?
                        .execute(params![id, text, json(&state)?])?;
                    log_created(c, ctx, Machine::Project, id, &state)?;
                    added += 1;
                }
            }
            Ok(added)
        })
    }

    /// Pauses, resumes or archives a project. Pausing stops its manager. Archiving aborts its
    /// live tasks bottom-up, then stops its manager.
    ///
    /// # Errors
    /// [`StoreError::UnknownProject`], or [`StoreError::Transition`] for an illegal event.
    pub fn project_event(
        &mut self,
        cmd: &CommandId,
        project: &ProjectId,
        event: ProjectEvent,
        now: Millis,
    ) -> Result<Receipt<ProjectState>, StoreError> {
        let request = Request::ProjectEvent { project, event };
        self.command(cmd, now, &request, |c, ctx| {
            let from = load_project(c, project)?.state;
            let to = project::next(from, event)?;
            if event == ProjectEvent::Archive {
                for task in tasks::live_roots(c, project)? {
                    tasks::apply(c, ctx, task, TaskEvent::Abort)?;
                }
            }
            if event != ProjectEvent::Resume {
                if let Some(manager) = live_manager(c, project)? {
                    apply_manager(c, ctx, manager, ManagerEvent::Stop)?;
                }
            }
            c.prepare_cached("UPDATE projects SET state = ?2 WHERE id = ?1")?
                .execute(params![project.as_str(), json(&to)?])?;
            log_step(
                c,
                ctx,
                Machine::Project,
                project.as_str(),
                &event,
                Some(&from),
                &to,
            )?;
            Ok(to)
        })
    }

    /// Returns the project's active manager, creating one if there is none.
    ///
    /// # Errors
    /// [`StoreError::ProjectNotActive`] unless the project is active.
    pub fn ensure_manager(
        &mut self,
        cmd: &CommandId,
        project: &ProjectId,
        now: Millis,
    ) -> Result<Receipt<ManagerId>, StoreError> {
        self.command(cmd, now, &Request::EnsureManager { project }, |c, ctx| {
            if load_project(c, project)?.state != ProjectState::Active {
                return Err(StoreError::ProjectNotActive(project.clone()));
            }
            if let Some(manager) = live_manager(c, project)? {
                return Ok(manager);
            }
            c.prepare_cached("INSERT INTO managers (project_id, state) VALUES (?1, ?2)")?
                .execute(params![project.as_str(), json(&ManagerState::Active)?])?;
            let id = ManagerId(c.last_insert_rowid());
            log_created(
                c,
                ctx,
                Machine::Manager,
                &id.0.to_string(),
                &ManagerState::Active,
            )?;
            Ok(id)
        })
    }

    /// Builds a manager for a project from its record: every memory path must exist, then the
    /// project's active manager is returned or created. A retry returns the same manager.
    ///
    /// # Errors
    /// [`StoreError::MemoryMissing`] before anything is written, else as
    /// [`Store::ensure_manager`].
    pub fn instantiate_manager(
        &mut self,
        cmd: &CommandId,
        project: &ProjectId,
        now: Millis,
    ) -> Result<ManagerSeed, StoreError> {
        let record = load_project(&self.conn, project)?.record;
        let memory = record.resolve_memory()?;
        let manager = self.ensure_manager(cmd, project, now)?.value;
        Ok(ManagerSeed {
            manager,
            record,
            memory,
        })
    }

    /// Releases or stops a manager.
    ///
    /// # Errors
    /// [`StoreError::UnknownManager`], or [`StoreError::Transition`] unless it is active.
    pub fn manager_event(
        &mut self,
        cmd: &CommandId,
        manager: ManagerId,
        event: ManagerEvent,
        now: Millis,
    ) -> Result<Receipt<ManagerState>, StoreError> {
        let request = Request::ManagerEvent { manager, event };
        self.command(cmd, now, &request, |c, ctx| {
            apply_manager(c, ctx, manager, event)
        })
    }

    /// # Errors
    /// [`StoreError::UnknownProject`] for a project that was never seeded.
    pub fn project(&self, id: &ProjectId) -> Result<ProjectView, StoreError> {
        load_project(&self.conn, id)
    }

    /// # Errors
    /// Only storage errors.
    pub fn live_manager(&self, project: &ProjectId) -> Result<Option<ManagerId>, StoreError> {
        live_manager(&self.conn, project)
    }

    /// # Errors
    /// [`StoreError::UnknownManager`] for an id the store never issued.
    pub fn manager_state(&self, id: ManagerId) -> Result<ManagerState, StoreError> {
        Ok(load_manager(&self.conn, id)?.1)
    }
}
