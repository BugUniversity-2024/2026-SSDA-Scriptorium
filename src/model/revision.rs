//! Revisions: immutable snapshots of a working copy, history and restore.
//!
//! Revision files are inserted once and never updated; this module is the only writer and offers
//! no update path. A revision file refers to the immutable object that holds its content, so a
//! snapshot copies hashes, not text, and unchanged files share one object across revisions.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, Set,
};

use super::entity::{project_file, revision, revision_file};
use super::objects::ObjectStore;
use super::{Clock, ModelError, ModelResult};

/// A revision with its file count, for history listings.
#[derive(Debug, Clone)]
pub struct RevisionSummary {
    /// The revision header.
    pub revision: revision::Model,
    /// Number of files in the snapshot.
    pub file_count: u64,
}

/// Normalizes a revision message.
fn normalize_message(raw: &str) -> ModelResult<String> {
    let message = raw.trim();
    if message.is_empty() {
        return Ok("Snapshot".to_owned());
    }
    if message.chars().count() > 200 {
        return Err(ModelError::invalid(
            "The message is longer than 200 characters.",
        ));
    }
    Ok(message.to_owned())
}

async fn working_copy<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
) -> ModelResult<Vec<project_file::Model>> {
    super::file::list(txn, project_id).await
}

async fn latest<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
) -> ModelResult<Option<revision::Model>> {
    Ok(revision::Entity::find()
        .filter(revision::Column::ProjectId.eq(project_id))
        .order_by_desc(revision::Column::Number)
        .one(txn)
        .await?)
}

/// Loads the files of a revision ordered by path.
///
/// # Errors
///
/// Returns a database error.
pub async fn files<C: ConnectionTrait>(
    db: &C,
    revision_id: i64,
) -> ModelResult<Vec<revision_file::Model>> {
    Ok(revision_file::Entity::find()
        .filter(revision_file::Column::RevisionId.eq(revision_id))
        .order_by_asc(revision_file::Column::Path)
        .all(db)
        .await?)
}

/// The files of a revision with their contents, for the read-only revision page.
///
/// # Errors
///
/// Returns a database error, or [`ModelError::NotFound`] when an object is missing.
pub async fn files_with_content<C: ConnectionTrait>(
    db: &C,
    store: &ObjectStore,
    revision_id: i64,
) -> ModelResult<Vec<(revision_file::Model, String)>> {
    let mut out = Vec::new();
    for file in files(db, revision_id).await? {
        let content = store.get_text(&file.sha256).await?;
        out.push((file, content));
    }
    Ok(out)
}

/// Freezes the current working copy into a new revision, inside the caller's transaction.
pub(crate) async fn snapshot_in<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
    message: &str,
    author_id: i64,
    now: DateTime<Utc>,
) -> ModelResult<revision::Model> {
    let number = latest(txn, project_id).await?.map_or(1, |r| r.number + 1);
    let revision = revision::ActiveModel {
        project_id: Set(project_id),
        number: Set(number),
        message: Set(message.to_owned()),
        created_at: Set(now),
        author_id: Set(author_id),
        ..Default::default()
    }
    .insert(txn)
    .await?;
    for file in working_copy(txn, project_id).await? {
        revision_file::ActiveModel {
            revision_id: Set(revision.id),
            sha256: Set(file.sha256),
            path: Set(file.path),
        }
        .insert(txn)
        .await?;
    }
    Ok(revision)
}

/// Returns the latest revision when it matches the working copy byte for byte, otherwise
/// freezes a new one. A build of unchanged sources therefore reuses one revision, which keeps
/// its original author.
pub(crate) async fn snapshot_or_reuse_in<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
    message: &str,
    author_id: i64,
    now: DateTime<Utc>,
) -> ModelResult<revision::Model> {
    if let Some(latest) = latest(txn, project_id).await? {
        let frozen: BTreeMap<String, String> = files(txn, latest.id)
            .await?
            .into_iter()
            .map(|f| (f.path, f.sha256))
            .collect();
        let current: BTreeMap<String, String> = working_copy(txn, project_id)
            .await?
            .into_iter()
            .map(|f| (f.path, f.sha256))
            .collect();
        if frozen == current {
            return Ok(latest);
        }
    }
    snapshot_in(txn, project_id, message, author_id, now).await
}

/// Records the current working copy as a named revision.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] or [`ModelError::Invalid`].
pub async fn create(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    raw_message: &str,
    author_id: i64,
    clock: &dyn Clock,
) -> ModelResult<revision::Model> {
    let message = normalize_message(raw_message)?;
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        super::project::get(txn, project_id).await?;
        snapshot_in(txn, project_id, &message, author_id, now).await
    })
    .await
}

/// Lists a project's revisions, newest first.
///
/// # Errors
///
/// Returns a database error.
pub async fn list<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
) -> ModelResult<Vec<RevisionSummary>> {
    let revisions = revision::Entity::find()
        .filter(revision::Column::ProjectId.eq(project_id))
        .order_by_desc(revision::Column::Number)
        .all(db)
        .await?;
    let mut out = Vec::with_capacity(revisions.len());
    for revision in revisions {
        let file_count = revision_file::Entity::find()
            .filter(revision_file::Column::RevisionId.eq(revision.id))
            .count(db)
            .await?;
        out.push(RevisionSummary {
            revision,
            file_count,
        });
    }
    Ok(out)
}

/// Loads one revision.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`].
pub async fn get<C: ConnectionTrait>(db: &C, revision_id: i64) -> ModelResult<revision::Model> {
    revision::Entity::find_by_id(revision_id)
        .one(db)
        .await?
        .ok_or(ModelError::NotFound("revision"))
}

/// Replaces the working copy with the files of `revision_id` and records the result as a new
/// revision, so history is never rewritten. Restored files get a new version, which makes any
/// editor still holding the old text detect a conflict on its next save.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] when the revision does not belong to the project.
pub async fn restore(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    revision_id: i64,
    author_id: i64,
    clock: &dyn Clock,
) -> ModelResult<revision::Model> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let project = super::project::get(txn, project_id).await?;
        let source = get(txn, revision_id).await?;
        if source.project_id != project_id {
            return Err(ModelError::NotFound("revision"));
        }
        let target: BTreeMap<String, String> = files(txn, revision_id)
            .await?
            .into_iter()
            .map(|f| (f.path, f.sha256))
            .collect();
        let now = super::now(clock)?;
        for file in working_copy(txn, project_id).await? {
            match target.get(&file.path) {
                None => {
                    project_file::Entity::delete_by_id(file.id)
                        .exec(txn)
                        .await?;
                }
                Some(sha256) if *sha256 != file.sha256 => {
                    let version = file.version + 1;
                    let mut active: project_file::ActiveModel = file.into();
                    active.sha256 = Set(sha256.clone());
                    active.version = Set(version);
                    active.updated_at = Set(now);
                    active.update(txn).await?;
                }
                Some(_) => {}
            }
        }
        let remaining: Vec<String> = working_copy(txn, project_id)
            .await?
            .into_iter()
            .map(|f| f.path)
            .collect();
        for (path, sha256) in &target {
            if !remaining.contains(path) {
                super::file::insert_in(txn, project_id, path, sha256, now).await?;
            }
        }
        if !target.contains_key(&project.main_file)
            && let Some(buildable) = target
                .keys()
                .find(|p| super::toolchain::for_main(p).is_some())
        {
            let mut active: super::entity::project::ActiveModel = project.into();
            active.main_file = Set(buildable.clone());
            active.update(txn).await?;
        }
        super::project::touch_in(txn, project_id, now).await?;
        snapshot_in(
            txn,
            project_id,
            &format!("Restored revision #{}", source.number),
            author_id,
            now,
        )
        .await
    })
    .await
}
