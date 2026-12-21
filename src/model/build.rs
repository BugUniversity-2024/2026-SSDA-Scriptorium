//! Builds: submission, the durable queue state machine, completion and queries.
//!
//! State machine (only this module writes `build.status`):
//!
//! ```text
//! queued --claim--> running --complete--> succeeded | failed
//!    ^                 |
//!    +---recover-------+   (process restarted while running)
//! ```

use chrono::Utc;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set,
};

use super::entity::{artifact, build, diagnostic, project, revision, revision_file};
use super::{Clock, ModelError, ModelResult};

/// Lifecycle state of a build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildStatus {
    /// Accepted and waiting for the executor.
    Queued,
    /// Claimed by the executor; the compiler is running.
    Running,
    /// Finished and produced a PDF.
    Succeeded,
    /// Finished without a PDF.
    Failed,
}

impl BuildStatus {
    /// The stored value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    /// Whether the build has reached a final state.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed)
    }
}

/// Kind of a stored build artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    /// The typeset document.
    Pdf,
    /// Compiler console output followed by the TeX log.
    Log,
}

impl ArtifactKind {
    /// The stored value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Log => "log",
        }
    }
}

/// A claimed build with the exact sources it must compile.
#[derive(Debug, Clone)]
pub struct ClaimedBuild {
    /// The build row, now `running`.
    pub build: build::Model,
    /// Files of the build's frozen revision.
    pub files: Vec<revision_file::Model>,
}

/// An artifact file the executor has already written to storage.
#[derive(Debug, Clone)]
pub struct NewArtifact {
    /// What the file is.
    pub kind: ArtifactKind,
    /// Path relative to the artifact root.
    pub storage_path: String,
    /// File size.
    pub size_bytes: i64,
    /// Hex SHA-256 of the file.
    pub sha256: String,
}

/// A diagnostic produced from compiler output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDiagnostic {
    /// `error` or `warning`.
    pub severity: &'static str,
    /// Project-relative source file, when known.
    pub file: Option<String>,
    /// 1-based line, when known.
    pub line: Option<i64>,
    /// The compiler message.
    pub message: String,
    /// A readable suggestion, when the message is recognized.
    pub hint: Option<String>,
}

/// The executor's report for one build.
#[derive(Debug, Clone)]
pub struct BuildReport {
    /// Whether a PDF was produced.
    pub succeeded: bool,
    /// One-line result shown in lists.
    pub summary: String,
    /// Wall time of the compiler run.
    pub duration_ms: i64,
    /// Files stored for this build.
    pub artifacts: Vec<NewArtifact>,
    /// Parsed diagnostics.
    pub diagnostics: Vec<NewDiagnostic>,
}

/// Everything the build page shows.
#[derive(Debug, Clone)]
pub struct BuildDetail {
    /// The build.
    pub build: build::Model,
    /// Its project.
    pub project: project::Model,
    /// The frozen revision it compiled.
    pub revision: revision::Model,
    /// Stored artifacts.
    pub artifacts: Vec<artifact::Model>,
    /// Parsed diagnostics.
    pub diagnostics: Vec<diagnostic::Model>,
}

impl BuildDetail {
    /// The build's status.
    #[must_use]
    pub fn status(&self) -> Option<BuildStatus> {
        BuildStatus::parse(&self.build.status)
    }

    /// The stored artifact of `kind`, if any.
    #[must_use]
    pub fn artifact(&self, kind: ArtifactKind) -> Option<&artifact::Model> {
        self.artifacts.iter().find(|a| a.kind == kind.as_str())
    }
}

/// Accepts a build of the project's current working copy: freezes (or reuses) a revision, then
/// enqueues the build. Returns at once; the executor compiles later.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] or [`ModelError::Invalid`] when the main file is missing.
pub async fn submit(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    requested_by: i64,
    clock: &dyn Clock,
) -> ModelResult<build::Model> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let now = super::now(clock)?;
        let project = super::project::get(txn, project_id).await?;
        let revision = super::revision::snapshot_or_reuse_in(
            txn,
            project_id,
            "Build snapshot",
            requested_by,
            now,
        )
        .await?;
        let has_main = super::revision::files(txn, revision.id)
            .await?
            .iter()
            .any(|f| f.path == project.main_file);
        if !has_main {
            return Err(ModelError::invalid(format!(
                "The main file `{}` does not exist.",
                project.main_file
            )));
        }
        Ok(build::ActiveModel {
            project_id: Set(project_id),
            revision_id: Set(revision.id),
            main_file: Set(project.main_file),
            status: Set(BuildStatus::Queued.as_str().to_owned()),
            queued_at: Set(now),
            requested_by: Set(requested_by),
            ..Default::default()
        }
        .insert(txn)
        .await?)
    })
    .await
}

/// Claims the oldest queued build (FIFO) and moves it to `running`.
///
/// # Errors
///
/// Returns a database error.
pub async fn claim_next(
    db: &sea_orm::DatabaseConnection,
    clock: &dyn Clock,
) -> ModelResult<Option<ClaimedBuild>> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let Some(next) = build::Entity::find()
            .filter(build::Column::Status.eq(BuildStatus::Queued.as_str()))
            .order_by_asc(build::Column::QueuedAt)
            .order_by_asc(build::Column::Id)
            .limit(1)
            .one(txn)
            .await?
        else {
            return Ok(None);
        };
        let claimed = build::Entity::update_many()
            .col_expr(
                build::Column::Status,
                Expr::value(BuildStatus::Running.as_str()),
            )
            .col_expr(build::Column::StartedAt, Expr::value(super::now(clock)?))
            .filter(build::Column::Id.eq(next.id))
            .filter(build::Column::Status.eq(BuildStatus::Queued.as_str()))
            .exec(txn)
            .await?;
        if claimed.rows_affected != 1 {
            return Ok(None);
        }
        let build = get(txn, next.id).await?;
        let files = super::revision::files(txn, build.revision_id).await?;
        Ok(Some(ClaimedBuild { build, files }))
    })
    .await
}

/// Records the result of a running build. A build that is no longer `running` (for example,
/// its project was deleted) is left untouched and `false` is returned.
///
/// # Errors
///
/// Returns a database error.
pub async fn complete(
    db: &sea_orm::DatabaseConnection,
    build_id: i64,
    report: BuildReport,
    clock: &dyn Clock,
) -> ModelResult<bool> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let status = if report.succeeded {
            BuildStatus::Succeeded
        } else {
            BuildStatus::Failed
        };
        let now = super::now(clock)?;
        let updated = build::Entity::update_many()
            .col_expr(build::Column::Status, Expr::value(status.as_str()))
            .col_expr(build::Column::FinishedAt, Expr::value(now))
            .col_expr(build::Column::DurationMs, Expr::value(report.duration_ms))
            .col_expr(build::Column::Summary, Expr::value(report.summary.clone()))
            .filter(build::Column::Id.eq(build_id))
            .filter(build::Column::Status.eq(BuildStatus::Running.as_str()))
            .exec(txn)
            .await?;
        if updated.rows_affected != 1 {
            return Ok(false);
        }
        for artifact in report.artifacts {
            artifact::ActiveModel {
                build_id: Set(build_id),
                kind: Set(artifact.kind.as_str().to_owned()),
                storage_path: Set(artifact.storage_path),
                size_bytes: Set(artifact.size_bytes),
                sha256: Set(artifact.sha256),
                created_at: Set(now),
                ..Default::default()
            }
            .insert(txn)
            .await?;
        }
        for diagnostic in report.diagnostics {
            diagnostic::ActiveModel {
                build_id: Set(build_id),
                severity: Set(diagnostic.severity.to_owned()),
                file: Set(diagnostic.file),
                line: Set(diagnostic.line),
                message: Set(diagnostic.message),
                hint: Set(diagnostic.hint),
                ..Default::default()
            }
            .insert(txn)
            .await?;
        }
        Ok(true)
    })
    .await
}

/// Returns builds left `running` by a stopped process to the queue. Called once at startup,
/// before the executor claims anything.
///
/// # Errors
///
/// Returns a database error.
pub async fn recover_interrupted(db: &sea_orm::DatabaseConnection) -> ModelResult<u64> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let result = build::Entity::update_many()
            .col_expr(
                build::Column::Status,
                Expr::value(BuildStatus::Queued.as_str()),
            )
            .col_expr(
                build::Column::StartedAt,
                Expr::value(Option::<chrono::DateTime<Utc>>::None),
            )
            .filter(build::Column::Status.eq(BuildStatus::Running.as_str()))
            .exec(txn)
            .await?;
        Ok::<_, ModelError>(result.rows_affected)
    })
    .await
}

/// Loads one build.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`].
pub async fn get<C: ConnectionTrait>(db: &C, build_id: i64) -> ModelResult<build::Model> {
    build::Entity::find_by_id(build_id)
        .one(db)
        .await?
        .ok_or(ModelError::NotFound("build"))
}

/// Lists a project's latest builds, newest first.
///
/// # Errors
///
/// Returns a database error.
pub async fn list_for_project<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
    limit: u64,
) -> ModelResult<Vec<build::Model>> {
    Ok(build::Entity::find()
        .filter(build::Column::ProjectId.eq(project_id))
        .order_by_desc(build::Column::Id)
        .limit(limit)
        .all(db)
        .await?)
}

/// Loads a build with everything needed to explain it.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`].
pub async fn detail<C: ConnectionTrait>(db: &C, build_id: i64) -> ModelResult<BuildDetail> {
    let build = get(db, build_id).await?;
    let project = super::project::get(db, build.project_id).await?;
    let revision = super::revision::get(db, build.revision_id).await?;
    let artifacts = artifact::Entity::find()
        .filter(artifact::Column::BuildId.eq(build_id))
        .order_by_asc(artifact::Column::Kind)
        .all(db)
        .await?;
    let diagnostics = diagnostic::Entity::find()
        .filter(diagnostic::Column::BuildId.eq(build_id))
        .order_by_asc(diagnostic::Column::Id)
        .all(db)
        .await?;
    Ok(BuildDetail {
        build,
        project,
        revision,
        artifacts,
        diagnostics,
    })
}

/// Loads the stored artifact of `kind` for a build.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] when the build has no such artifact.
pub async fn artifact<C: ConnectionTrait>(
    db: &C,
    build_id: i64,
    kind: ArtifactKind,
) -> ModelResult<artifact::Model> {
    artifact::Entity::find()
        .filter(artifact::Column::BuildId.eq(build_id))
        .filter(artifact::Column::Kind.eq(kind.as_str()))
        .one(db)
        .await?
        .ok_or(ModelError::NotFound("artifact"))
}
