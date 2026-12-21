//! Database schema of Scriptorium.
//!
//! The schema is owned here and applied only through
//! `aster_forge_db_migration::run_product_migrations`, which runs it under a cross-process
//! migration lock and verifies the result. Scriptorium uses no Forge-owned tables, so the Forge
//! migration set is empty.

use sea_orm_migration::prelude::*;

mod m20261207_000001_initial_schema;

/// Migration lock namespace. A persistent deployment contract: keep it stable.
pub const MIGRATION_LOCK_NAMESPACE: &str = "scriptorium:database_migrations";

/// Scriptorium's migrator, in order.
pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261207_000001_initial_schema::Migration)]
    }
}

/// Applies every pending migration.
///
/// # Errors
///
/// Returns the failure of the lock, history check, migration or verification step.
pub async fn run(
    db: &sea_orm::DatabaseConnection,
) -> Result<aster_forge_db_migration::ForgeReady, aster_forge_db_migration::ForgeMigrationsError> {
    aster_forge_db_migration::run_product_migrations::<Migrator>(
        db,
        aster_forge_db_migration::ForgeMigrations::new(),
        &aster_forge_db_migration::MigrationLockOptions::new(MIGRATION_LOCK_NAMESPACE),
    )
    .await
}
