//! Projects: creation from a starter template, listing, main-file choice and deletion.

use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, Set,
};

use super::build::BuildStatus;
use super::entity::{build, project, project_file};
use super::membership::{self, Role};
use super::{Clock, ModelError, ModelResult};

/// A project together with the figures shown in the project list.
#[derive(Debug, Clone)]
pub struct ProjectSummary {
    /// The project row.
    pub project: project::Model,
    /// Number of files in the working copy.
    pub file_count: u64,
    /// The most recent build, if any.
    pub last_build: Option<build::Model>,
    /// The viewer's role in the project.
    pub role: Role,
    /// Display name of the owner.
    pub owner: String,
    /// Number of members, the owner included.
    pub member_count: usize,
}

/// Validates a project name.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for an empty or overlong name.
pub fn normalize_name(raw: &str) -> ModelResult<String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(ModelError::invalid("The project name is empty."));
    }
    if name.chars().count() > 120 {
        return Err(ModelError::invalid(
            "The project name is longer than 120 characters.",
        ));
    }
    Ok(name.to_owned())
}

/// Loads a project.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] for an unknown id.
pub async fn get<C: ConnectionTrait>(db: &C, project_id: i64) -> ModelResult<project::Model> {
    project::Entity::find_by_id(project_id)
        .one(db)
        .await?
        .ok_or(ModelError::NotFound("project"))
}

pub(crate) async fn touch_in<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
    now: DateTime<Utc>,
) -> ModelResult<()> {
    let project = get(txn, project_id).await?;
    let mut active: project::ActiveModel = project.into();
    active.updated_at = Set(now);
    active.update(txn).await?;
    Ok(())
}

/// Creates a project owned by `owner_id` from the default toolchain's starter files and
/// records it as revision 1.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for a bad name, or a database error.
pub async fn create(
    db: &sea_orm::DatabaseConnection,
    store: &super::objects::ObjectStore,
    raw_name: &str,
    owner_id: i64,
    clock: &dyn Clock,
) -> ModelResult<project::Model> {
    let name = normalize_name(raw_name)?;
    let starter = super::toolchain::default_toolchain().starter();
    let mut files = Vec::with_capacity(starter.len());
    for (path, text) in starter {
        files.push((*path, store.put_text(text).await?));
    }
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let project = project::ActiveModel {
            name: Set(name),
            main_file: Set(starter[0].0.to_owned()),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        }
        .insert(txn)
        .await?;
        membership::add_owner_in(txn, project.id, owner_id, now).await?;
        for (path, sha256) in &files {
            super::file::insert_in(txn, project.id, path, sha256, now).await?;
        }
        super::revision::snapshot_in(txn, project.id, "Project created", owner_id, now).await?;
        Ok(project)
    })
    .await
}

/// Lists the projects `account_id` is a member of, most recently changed first.
///
/// # Errors
///
/// Returns a database error.
pub async fn list<C: ConnectionTrait>(db: &C, account_id: i64) -> ModelResult<Vec<ProjectSummary>> {
    let roles: std::collections::HashMap<i64, Role> = membership::projects_of(db, account_id)
        .await?
        .into_iter()
        .collect();
    let projects = project::Entity::find()
        .filter(project::Column::Id.is_in(roles.keys().copied()))
        .order_by_desc(project::Column::UpdatedAt)
        .order_by_desc(project::Column::Id)
        .all(db)
        .await?;
    let mut summaries = Vec::with_capacity(projects.len());
    for project in projects {
        let file_count = project_file::Entity::find()
            .filter(project_file::Column::ProjectId.eq(project.id))
            .count(db)
            .await?;
        let last_build = build::Entity::find()
            .filter(build::Column::ProjectId.eq(project.id))
            .order_by_desc(build::Column::Id)
            .one(db)
            .await?;
        let members = membership::members(db, project.id).await?;
        let owner = members
            .iter()
            .find(|m| m.role == Role::Owner)
            .map(|m| m.account.display_name.clone())
            .unwrap_or_default();
        summaries.push(ProjectSummary {
            role: roles.get(&project.id).copied().unwrap_or(Role::Editor),
            owner,
            member_count: members.len(),
            project,
            file_count,
            last_build,
        });
    }
    Ok(summaries)
}

/// Selects which working-copy file the compiler starts from.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] when the file does not exist or no toolchain builds it.
pub async fn set_main_file(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    raw_path: &str,
    clock: &dyn Clock,
) -> ModelResult<project::Model> {
    let path = super::file::normalize_path(raw_path)?;
    if super::toolchain::for_main(&path).is_none() {
        return Err(ModelError::invalid(format!(
            "The main file must be a {} file.",
            super::toolchain::main_extensions_label()
        )));
    }
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let project = get(txn, project_id).await?;
        let exists = project_file::Entity::find()
            .filter(project_file::Column::ProjectId.eq(project_id))
            .filter(project_file::Column::Path.eq(path.as_str()))
            .one(txn)
            .await?
            .is_some();
        if !exists {
            return Err(ModelError::invalid(format!(
                "`{path}` is not a file of this project."
            )));
        }
        let mut active: project::ActiveModel = project.into();
        active.main_file = Set(path);
        active.updated_at = Set(now);
        Ok(active.update(txn).await?)
    })
    .await
}

/// Deletes a project with its files, revisions, builds and artifact records. Refused while a
/// build of the project is queued or running. Returns the deleted project; the caller removes
/// its artifact directory afterwards.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] or [`ModelError::Conflict`].
pub async fn delete(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
) -> ModelResult<project::Model> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let project = get(txn, project_id).await?;
        let active_builds = build::Entity::find()
            .filter(build::Column::ProjectId.eq(project_id))
            .filter(
                build::Column::Status
                    .is_in([BuildStatus::Queued.as_str(), BuildStatus::Running.as_str()]),
            )
            .count(txn)
            .await?;
        if active_builds > 0 {
            return Err(ModelError::Conflict(
                "A build of this project is still queued or running. Try again when it finishes."
                    .into(),
            ));
        }
        project::Entity::delete_by_id(project_id).exec(txn).await?;
        Ok(project)
    })
    .await
}
