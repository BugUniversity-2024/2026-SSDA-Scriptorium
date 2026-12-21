//! The schema: eleven tables.
//!
//! Traceability chain: `artifact` / `diagnostic` -> `build` -> `revision` -> `project`.
//! `build` doubles as the durable build queue: `status` with `queued_at` is the queue order, and
//! `idx_build_status_queued_at` serves the executor's claim query. File contents are not stored
//! here: `project_file.sha256` and `revision_file.sha256` name immutable objects in the data
//! directory's object store. Revision files are written once; the Model layer offers no update
//! path for them.
//!
//! `project_member` resolves the many-to-many relation between accounts and projects and carries
//! the per-project role; `invitation` holds pending invitations only (accepting or declining
//! deletes the row). `revision.author_id` and `build.requested_by` record who did what; they
//! restrict deleting the account, so history never loses its authors.
use sea_orm_migration::prelude::*;

const ACCOUNT_USERNAME_UNIQUE_INDEX: &str = "idx_account_username";
const SESSION_TOKEN_UNIQUE_INDEX: &str = "idx_session_token_hash";
const SESSION_ACCOUNT_INDEX: &str = "idx_session_account";
const PROJECT_FILE_PATH_UNIQUE_INDEX: &str = "idx_project_file_project_path";
const PROJECT_MEMBER_ACCOUNT_INDEX: &str = "idx_project_member_account";
const INVITATION_UNIQUE_INDEX: &str = "idx_invitation_project_invitee";
const INVITATION_INVITEE_INDEX: &str = "idx_invitation_invitee";
const REVISION_NUMBER_UNIQUE_INDEX: &str = "idx_revision_project_number";
const BUILD_QUEUE_INDEX: &str = "idx_build_status_queued_at";
const BUILD_PROJECT_INDEX: &str = "idx_build_project";
const ARTIFACT_KIND_UNIQUE_INDEX: &str = "idx_artifact_build_kind";
const DIAGNOSTIC_BUILD_INDEX: &str = "idx_diagnostic_build";

const MEMBER_ROLES: [&str; 2] = ["owner", "editor"];
const BUILD_STATUSES: [&str; 4] = ["queued", "running", "succeeded", "failed"];
const ARTIFACT_KINDS: [&str; 2] = ["pdf", "log"];
const DIAGNOSTIC_SEVERITIES: [&str; 2] = ["error", "warning"];

#[derive(DeriveMigrationName)]
pub struct Migration;

#[derive(DeriveIden)]
enum Account {
    Table,
    Id,
    Username,
    DisplayName,
    PasswordHash,
    CreatedAt,
}

#[derive(DeriveIden)]
enum Session {
    Table,
    Id,
    AccountId,
    TokenHash,
    CreatedAt,
    ExpiresAt,
}

#[derive(DeriveIden)]
enum Project {
    Table,
    Id,
    Name,
    MainFile,
    CreatedAt,
    UpdatedAt,
}

#[derive(DeriveIden)]
enum ProjectFile {
    Table,
    Id,
    ProjectId,
    Path,
    Sha256,
    Version,
    UpdatedAt,
}

#[derive(DeriveIden)]
enum ProjectMember {
    Table,
    ProjectId,
    AccountId,
    Role,
    JoinedAt,
}

#[derive(DeriveIden)]
enum Invitation {
    Table,
    Id,
    ProjectId,
    InviteeId,
    InviterId,
    CreatedAt,
}

#[derive(DeriveIden)]
enum Revision {
    Table,
    Id,
    ProjectId,
    Number,
    Message,
    AuthorId,
    CreatedAt,
}

#[derive(DeriveIden)]
enum RevisionFile {
    Table,
    RevisionId,
    Path,
    Sha256,
}

#[derive(DeriveIden)]
enum Build {
    Table,
    Id,
    ProjectId,
    RevisionId,
    MainFile,
    Status,
    RequestedBy,
    QueuedAt,
    StartedAt,
    FinishedAt,
    DurationMs,
    Summary,
}

#[derive(DeriveIden)]
enum Artifact {
    Table,
    Id,
    BuildId,
    Kind,
    StoragePath,
    SizeBytes,
    Sha256,
    CreatedAt,
}

#[derive(DeriveIden)]
enum Diagnostic {
    Table,
    Id,
    BuildId,
    Severity,
    File,
    Line,
    Message,
    Hint,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        create_account(manager).await?;
        create_session(manager).await?;
        create_project(manager).await?;
        create_project_file(manager).await?;
        create_project_member(manager).await?;
        create_invitation(manager).await?;
        create_revision(manager).await?;
        create_revision_file(manager).await?;
        create_build(manager).await?;
        create_artifact(manager).await?;
        create_diagnostic(manager).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in [
            Diagnostic::Table.into_iden(),
            Artifact::Table.into_iden(),
            Build::Table.into_iden(),
            RevisionFile::Table.into_iden(),
            Revision::Table.into_iden(),
            Invitation::Table.into_iden(),
            ProjectMember::Table.into_iden(),
            ProjectFile::Table.into_iden(),
            Project::Table.into_iden(),
            Session::Table.into_iden(),
            Account::Table.into_iden(),
        ] {
            manager
                .drop_table(Table::drop().table(table).if_exists().to_owned())
                .await?;
        }
        Ok(())
    }
}

async fn create_index(
    manager: &SchemaManager<'_>,
    name: &str,
    table: impl IntoIden,
    columns: &[DynIden],
    unique: bool,
) -> Result<(), DbErr> {
    let mut index = Index::create();
    index.name(name).table(table);
    for column in columns {
        index.col(column.clone());
    }
    if unique {
        index.unique();
    }
    manager.create_index(index.to_owned()).await
}

async fn create_account(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Account::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Account::Id,
                ))
                .col(
                    ColumnDef::new(Account::Username)
                        .string_len(32)
                        .not_null()
                        .check(Func::char_length(Expr::col(Account::Username)).between(3, 32)),
                )
                .col(
                    ColumnDef::new(Account::DisplayName)
                        .string_len(64)
                        .not_null(),
                )
                .col(ColumnDef::new(Account::PasswordHash).text().not_null())
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Account::CreatedAt)
                        .not_null(),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        ACCOUNT_USERNAME_UNIQUE_INDEX,
        Account::Table,
        &[Account::Username.into_iden()],
        true,
    )
    .await
}

async fn create_session(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Session::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Session::Id,
                ))
                .col(ColumnDef::new(Session::AccountId).big_integer().not_null())
                .col(ColumnDef::new(Session::TokenHash).string_len(64).not_null())
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Session::CreatedAt)
                        .not_null(),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Session::ExpiresAt)
                        .not_null(),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Session::Table, Session::AccountId)
                        .to(Account::Table, Account::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        SESSION_TOKEN_UNIQUE_INDEX,
        Session::Table,
        &[Session::TokenHash.into_iden()],
        true,
    )
    .await?;
    create_index(
        manager,
        SESSION_ACCOUNT_INDEX,
        Session::Table,
        &[Session::AccountId.into_iden()],
        false,
    )
    .await
}

async fn create_project(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Project::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Project::Id,
                ))
                .col(ColumnDef::new(Project::Name).string_len(120).not_null())
                .col(ColumnDef::new(Project::MainFile).string_len(200).not_null())
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Project::CreatedAt)
                        .not_null(),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Project::UpdatedAt)
                        .not_null(),
                )
                .to_owned(),
        )
        .await
}

async fn create_project_file(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(ProjectFile::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    ProjectFile::Id,
                ))
                .col(
                    ColumnDef::new(ProjectFile::ProjectId)
                        .big_integer()
                        .not_null(),
                )
                .col(ColumnDef::new(ProjectFile::Path).string_len(200).not_null())
                .col(
                    ColumnDef::new(ProjectFile::Sha256)
                        .string_len(64)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(ProjectFile::Version)
                        .big_integer()
                        .not_null()
                        .default(1)
                        .check(Expr::col(ProjectFile::Version).gte(1)),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, ProjectFile::UpdatedAt)
                        .not_null(),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(ProjectFile::Table, ProjectFile::ProjectId)
                        .to(Project::Table, Project::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        PROJECT_FILE_PATH_UNIQUE_INDEX,
        ProjectFile::Table,
        &[
            ProjectFile::ProjectId.into_iden(),
            ProjectFile::Path.into_iden(),
        ],
        true,
    )
    .await
}

async fn create_project_member(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(ProjectMember::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(ProjectMember::ProjectId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(ProjectMember::AccountId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(ProjectMember::Role)
                        .string_len(16)
                        .not_null()
                        .check(Expr::col(ProjectMember::Role).is_in(MEMBER_ROLES)),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(
                        manager,
                        ProjectMember::JoinedAt,
                    )
                    .not_null(),
                )
                .primary_key(
                    Index::create()
                        .col(ProjectMember::ProjectId)
                        .col(ProjectMember::AccountId),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(ProjectMember::Table, ProjectMember::ProjectId)
                        .to(Project::Table, Project::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(ProjectMember::Table, ProjectMember::AccountId)
                        .to(Account::Table, Account::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        PROJECT_MEMBER_ACCOUNT_INDEX,
        ProjectMember::Table,
        &[ProjectMember::AccountId.into_iden()],
        false,
    )
    .await
}

async fn create_invitation(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Invitation::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Invitation::Id,
                ))
                .col(
                    ColumnDef::new(Invitation::ProjectId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Invitation::InviteeId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Invitation::InviterId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Invitation::CreatedAt)
                        .not_null(),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Invitation::Table, Invitation::ProjectId)
                        .to(Project::Table, Project::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Invitation::Table, Invitation::InviteeId)
                        .to(Account::Table, Account::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Invitation::Table, Invitation::InviterId)
                        .to(Account::Table, Account::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        INVITATION_UNIQUE_INDEX,
        Invitation::Table,
        &[
            Invitation::ProjectId.into_iden(),
            Invitation::InviteeId.into_iden(),
        ],
        true,
    )
    .await?;
    create_index(
        manager,
        INVITATION_INVITEE_INDEX,
        Invitation::Table,
        &[Invitation::InviteeId.into_iden()],
        false,
    )
    .await
}

async fn create_revision(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Revision::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Revision::Id,
                ))
                .col(ColumnDef::new(Revision::ProjectId).big_integer().not_null())
                .col(
                    ColumnDef::new(Revision::Number)
                        .big_integer()
                        .not_null()
                        .check(Expr::col(Revision::Number).gte(1)),
                )
                .col(ColumnDef::new(Revision::Message).string_len(200).not_null())
                .col(ColumnDef::new(Revision::AuthorId).big_integer().not_null())
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Revision::CreatedAt)
                        .not_null(),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Revision::Table, Revision::ProjectId)
                        .to(Project::Table, Project::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Revision::Table, Revision::AuthorId)
                        .to(Account::Table, Account::Id)
                        .on_delete(ForeignKeyAction::Restrict),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        REVISION_NUMBER_UNIQUE_INDEX,
        Revision::Table,
        &[
            Revision::ProjectId.into_iden(),
            Revision::Number.into_iden(),
        ],
        true,
    )
    .await
}

async fn create_revision_file(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(RevisionFile::Table)
                .if_not_exists()
                .col(
                    ColumnDef::new(RevisionFile::RevisionId)
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(RevisionFile::Path)
                        .string_len(200)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(RevisionFile::Sha256)
                        .string_len(64)
                        .not_null(),
                )
                .primary_key(
                    Index::create()
                        .col(RevisionFile::RevisionId)
                        .col(RevisionFile::Path),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(RevisionFile::Table, RevisionFile::RevisionId)
                        .to(Revision::Table, Revision::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await
}

async fn create_build(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Build::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(Build::Id))
                .col(ColumnDef::new(Build::ProjectId).big_integer().not_null())
                .col(ColumnDef::new(Build::RevisionId).big_integer().not_null())
                .col(ColumnDef::new(Build::MainFile).string_len(200).not_null())
                .col(
                    ColumnDef::new(Build::Status)
                        .string_len(16)
                        .not_null()
                        .check(Expr::col(Build::Status).is_in(BUILD_STATUSES)),
                )
                .col(ColumnDef::new(Build::RequestedBy).big_integer().not_null())
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Build::QueuedAt)
                        .not_null(),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Build::StartedAt)
                        .null(),
                )
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Build::FinishedAt)
                        .null(),
                )
                .col(ColumnDef::new(Build::DurationMs).big_integer().null())
                .col(ColumnDef::new(Build::Summary).text().null())
                .foreign_key(
                    ForeignKey::create()
                        .from(Build::Table, Build::ProjectId)
                        .to(Project::Table, Project::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Build::Table, Build::RevisionId)
                        .to(Revision::Table, Revision::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Build::Table, Build::RequestedBy)
                        .to(Account::Table, Account::Id)
                        .on_delete(ForeignKeyAction::Restrict),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        BUILD_QUEUE_INDEX,
        Build::Table,
        &[
            Build::Status.into_iden(),
            Build::QueuedAt.into_iden(),
            Build::Id.into_iden(),
        ],
        false,
    )
    .await?;
    create_index(
        manager,
        BUILD_PROJECT_INDEX,
        Build::Table,
        &[Build::ProjectId.into_iden(), Build::Id.into_iden()],
        false,
    )
    .await
}

async fn create_artifact(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Artifact::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Artifact::Id,
                ))
                .col(ColumnDef::new(Artifact::BuildId).big_integer().not_null())
                .col(
                    ColumnDef::new(Artifact::Kind)
                        .string_len(16)
                        .not_null()
                        .check(Expr::col(Artifact::Kind).is_in(ARTIFACT_KINDS)),
                )
                .col(
                    ColumnDef::new(Artifact::StoragePath)
                        .string_len(500)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Artifact::SizeBytes)
                        .big_integer()
                        .not_null()
                        .check(Expr::col(Artifact::SizeBytes).gte(0)),
                )
                .col(ColumnDef::new(Artifact::Sha256).string_len(64).not_null())
                .col(
                    aster_forge_db_migration::utc_date_time_column(manager, Artifact::CreatedAt)
                        .not_null(),
                )
                .foreign_key(
                    ForeignKey::create()
                        .from(Artifact::Table, Artifact::BuildId)
                        .to(Build::Table, Build::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        ARTIFACT_KIND_UNIQUE_INDEX,
        Artifact::Table,
        &[Artifact::BuildId.into_iden(), Artifact::Kind.into_iden()],
        true,
    )
    .await
}

async fn create_diagnostic(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Diagnostic::Table)
                .if_not_exists()
                .col(aster_forge_db_migration::big_integer_primary_key(
                    Diagnostic::Id,
                ))
                .col(ColumnDef::new(Diagnostic::BuildId).big_integer().not_null())
                .col(
                    ColumnDef::new(Diagnostic::Severity)
                        .string_len(16)
                        .not_null()
                        .check(Expr::col(Diagnostic::Severity).is_in(DIAGNOSTIC_SEVERITIES)),
                )
                .col(ColumnDef::new(Diagnostic::File).string_len(200).null())
                .col(ColumnDef::new(Diagnostic::Line).big_integer().null())
                .col(ColumnDef::new(Diagnostic::Message).text().not_null())
                .col(ColumnDef::new(Diagnostic::Hint).text().null())
                .foreign_key(
                    ForeignKey::create()
                        .from(Diagnostic::Table, Diagnostic::BuildId)
                        .to(Build::Table, Build::Id)
                        .on_delete(ForeignKeyAction::Cascade),
                )
                .to_owned(),
        )
        .await?;
    create_index(
        manager,
        DIAGNOSTIC_BUILD_INDEX,
        Diagnostic::Table,
        &[Diagnostic::BuildId.into_iden(), Diagnostic::Id.into_iden()],
        false,
    )
    .await
}
