//! Working-copy files: path rules, creation, optimistic-concurrency saves and deletion.

use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set,
};

use super::entity::{project, project_file};
use super::objects::ObjectStore;
use super::{Clock, ModelError, ModelResult};

/// Largest accepted file content, in bytes.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
/// Largest number of files per project.
pub const MAX_FILES_PER_PROJECT: u64 = 200;

/// Validates and normalizes a project-relative file path such as `sections/intro.tex`.
///
/// Paths are relative, use `/` separators, contain no `.` or `..` segments, and end in an
/// extension of some toolchain's sources or a common text extension (`super::toolchain`).
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] with a readable reason.
pub fn normalize_path(raw: &str) -> ModelResult<String> {
    let path = raw.trim().replace('\\', "/");
    if path.is_empty() {
        return Err(ModelError::invalid("The file path is empty."));
    }
    if path.len() > 200 {
        return Err(ModelError::invalid(
            "The file path is longer than 200 characters.",
        ));
    }
    if path.starts_with('/') {
        return Err(ModelError::invalid(
            "Use a path relative to the project root.",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ModelError::invalid(
                "The path may not contain empty, `.` or `..` segments.",
            ));
        }
        if !segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(ModelError::invalid(
                "Use only letters, digits, `-`, `_`, `.` and `/` in file paths.",
            ));
        }
    }
    if super::toolchain::is_allowed_file(&path) {
        Ok(path)
    } else {
        Err(ModelError::invalid(format!(
            "Supported file types: {}.",
            super::toolchain::allowed_extensions()
                .map(|e| format!(".{e}"))
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }
}

fn check_content(content: &str) -> ModelResult<()> {
    if content.len() > MAX_FILE_BYTES {
        return Err(ModelError::invalid("The file is larger than 1 MiB."));
    }
    Ok(())
}

/// Lists a project's files ordered by path.
///
/// # Errors
///
/// Returns a database error.
pub async fn list<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
) -> ModelResult<Vec<project_file::Model>> {
    Ok(project_file::Entity::find()
        .filter(project_file::Column::ProjectId.eq(project_id))
        .order_by_asc(project_file::Column::Path)
        .all(db)
        .await?)
}

/// Loads one file of a project.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] when the file does not belong to the project.
pub async fn get<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
    file_id: i64,
) -> ModelResult<project_file::Model> {
    project_file::Entity::find_by_id(file_id)
        .filter(project_file::Column::ProjectId.eq(project_id))
        .one(db)
        .await?
        .ok_or(ModelError::NotFound("file"))
}

/// Reads the current content of a working-copy file from the object store.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] when the object is missing, or a storage error.
pub async fn read(store: &ObjectStore, file: &project_file::Model) -> ModelResult<String> {
    store.get_text(&file.sha256).await
}

/// Ids of every working-copy file, for cleaning up state of deleted files.
///
/// # Errors
///
/// Returns a database error.
pub async fn all_ids<C: ConnectionTrait>(db: &C) -> ModelResult<std::collections::HashSet<i64>> {
    Ok(project_file::Entity::find()
        .select_only()
        .column(project_file::Column::Id)
        .into_tuple::<i64>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

/// Inserts a working-copy row for content already stored as object `sha256`.
pub(crate) async fn insert_in<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
    path: &str,
    sha256: &str,
    now: DateTime<Utc>,
) -> ModelResult<project_file::Model> {
    let existing = project_file::Entity::find()
        .filter(project_file::Column::ProjectId.eq(project_id))
        .filter(project_file::Column::Path.eq(path))
        .one(txn)
        .await?;
    if existing.is_some() {
        return Err(ModelError::Conflict(format!("`{path}` already exists.")));
    }
    Ok(project_file::ActiveModel {
        project_id: Set(project_id),
        path: Set(path.to_owned()),
        sha256: Set(sha256.to_owned()),
        version: Set(1),
        updated_at: Set(now),
        ..Default::default()
    }
    .insert(txn)
    .await?)
}

/// Creates a new file in a project.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for a bad path or content, [`ModelError::Conflict`] when the
/// path exists, [`ModelError::NotFound`] for an unknown project.
pub async fn create(
    db: &sea_orm::DatabaseConnection,
    store: &ObjectStore,
    project_id: i64,
    raw_path: &str,
    content: &str,
    clock: &dyn Clock,
) -> ModelResult<project_file::Model> {
    let path = normalize_path(raw_path)?;
    check_content(content)?;
    // The object goes in first; if the transaction fails it is only an unreferenced object.
    let sha256 = store.put_text(content).await?;
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        super::project::get(txn, project_id).await?;
        let count = sea_orm::PaginatorTrait::count(
            project_file::Entity::find().filter(project_file::Column::ProjectId.eq(project_id)),
            txn,
        )
        .await?;
        if count >= MAX_FILES_PER_PROJECT {
            return Err(ModelError::invalid("A project holds at most 200 files."));
        }
        let file = insert_in(txn, project_id, &path, &sha256, now).await?;
        super::project::touch_in(txn, project_id, now).await?;
        Ok(file)
    })
    .await
}

/// Result of a save request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    /// The content was stored; `version` is the new version.
    Saved {
        /// The file's version after the save.
        version: i64,
    },
    /// Someone saved the file after the editor loaded it. Nothing was written; the caller keeps
    /// its text and receives the current stored state to resolve the conflict by hand.
    Conflict {
        /// The current stored version.
        current_version: i64,
        /// The current stored content.
        current_content: String,
    },
}

/// Saves a file if it is still at `base_version` (optimistic concurrency).
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] or [`ModelError::Invalid`]; a version mismatch is not an
/// error but [`SaveOutcome::Conflict`].
pub async fn save(
    db: &sea_orm::DatabaseConnection,
    store: &ObjectStore,
    project_id: i64,
    file_id: i64,
    base_version: i64,
    content: &str,
    clock: &dyn Clock,
) -> ModelResult<SaveOutcome> {
    check_content(content)?;
    let sha256 = store.put_text(content).await?;
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let current = get(txn, project_id, file_id).await?;
        if current.version != base_version {
            return Ok(SaveOutcome::Conflict {
                current_version: current.version,
                current_content: read(store, &current).await?,
            });
        }
        if current.sha256 == sha256 {
            return Ok(SaveOutcome::Saved {
                version: current.version,
            });
        }
        let version = current.version + 1;
        let mut active: project_file::ActiveModel = current.into();
        active.sha256 = Set(sha256.clone());
        active.version = Set(version);
        active.updated_at = Set(now);
        active.update(txn).await?;
        super::project::touch_in(txn, project_id, now).await?;
        Ok(SaveOutcome::Saved { version })
    })
    .await
}

/// Records content written by a live editing room as object `sha256`. Succeeds only while the
/// row is still at `expected_version`; returns the new version, or `None` when another writer
/// (a restore, a save through the JSON endpoint) changed the file first, in which case the room
/// adopts the stored content instead.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] or a database error.
pub async fn store_live(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    file_id: i64,
    expected_version: i64,
    sha256: &str,
    clock: &dyn Clock,
) -> ModelResult<Option<i64>> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let current = get(txn, project_id, file_id).await?;
        if current.version != expected_version {
            return Ok(None);
        }
        if current.sha256 == sha256 {
            return Ok(Some(current.version));
        }
        let version = current.version + 1;
        let mut active: project_file::ActiveModel = current.into();
        active.sha256 = Set(sha256.to_owned());
        active.version = Set(version);
        active.updated_at = Set(now);
        active.update(txn).await?;
        super::project::touch_in(txn, project_id, now).await?;
        Ok(Some(version))
    })
    .await
}

/// Moves or renames a file inside its project. Content and version stay as they are; revisions
/// are not touched. When the file is the main document, the project's main file follows it, so
/// the main document must keep an extension a toolchain builds.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for a bad path, [`ModelError::Conflict`] when the target path
/// exists, [`ModelError::NotFound`] for an unknown project or file.
pub async fn rename(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    file_id: i64,
    raw_path: &str,
    clock: &dyn Clock,
) -> ModelResult<project_file::Model> {
    let path = normalize_path(raw_path)?;
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let project: project::Model = super::project::get(txn, project_id).await?;
        let file = get(txn, project_id, file_id).await?;
        if file.path == path {
            return Ok(file);
        }
        let taken = project_file::Entity::find()
            .filter(project_file::Column::ProjectId.eq(project_id))
            .filter(project_file::Column::Path.eq(path.as_str()))
            .one(txn)
            .await?
            .is_some();
        if taken {
            return Err(ModelError::Conflict(format!("`{path}` already exists.")));
        }
        let is_main = file.path == project.main_file;
        if is_main && super::toolchain::for_main(&path).is_none() {
            return Err(ModelError::invalid(format!(
                "The main document must stay a {} file. Choose another main document first.",
                super::toolchain::main_extensions_label()
            )));
        }
        let mut active: project_file::ActiveModel = file.into();
        active.path = Set(path.clone());
        active.updated_at = Set(now);
        let renamed = active.update(txn).await?;
        if is_main {
            let mut project: project::ActiveModel = project.into();
            project.main_file = Set(path);
            project.update(txn).await?;
        }
        super::project::touch_in(txn, project_id, now).await?;
        Ok(renamed)
    })
    .await
}

/// Deletes a file. The project's main file cannot be deleted.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] or [`ModelError::Conflict`] for the main file.
pub async fn delete(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    file_id: i64,
    clock: &dyn Clock,
) -> ModelResult<project_file::Model> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let project: project::Model = super::project::get(txn, project_id).await?;
        let file = get(txn, project_id, file_id).await?;
        if file.path == project.main_file {
            return Err(ModelError::Conflict(
                "The main file cannot be deleted. Choose another main file first.".into(),
            ));
        }
        project_file::Entity::delete_by_id(file.id)
            .exec(txn)
            .await?;
        super::project::touch_in(txn, project_id, now).await?;
        Ok(file)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::normalize_path;

    #[test]
    fn accepts_nested_tex_and_bib_paths() {
        assert_eq!(
            normalize_path(" sections/intro.tex ").unwrap(),
            "sections/intro.tex"
        );
        assert_eq!(normalize_path("refs.bib").unwrap(), "refs.bib");
        assert_eq!(normalize_path("a\\b.tex").unwrap(), "a/b.tex");
    }

    #[test]
    fn rejects_escaping_absolute_and_odd_paths() {
        for bad in [
            "",
            "/etc/passwd.tex",
            "../x.tex",
            "a/../b.tex",
            "a//b.tex",
            "./a.tex",
            "a b.tex",
            "image.png",
            "noext",
            "x.exe",
        ] {
            assert!(normalize_path(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(normalize_path(&format!("{}.tex", "a".repeat(200))).is_err());
    }
}
