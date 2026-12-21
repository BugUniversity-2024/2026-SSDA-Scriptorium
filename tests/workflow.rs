//! End-to-end checks of the Model layer on a real database migrated through
//! `run_product_migrations`, the build executor with the real Tectonic compiler, and the HTTP
//! controllers.
//!
//! SQLite by default. To run the same suite on PostgreSQL or MySQL, build with the backend
//! feature and point `SCRIPTORIUM_TEST_DATABASE_URL` at a server's admin database; every test then
//! creates its own fresh database there:
//!
//! ```text
//! SCRIPTORIUM_TEST_DATABASE_URL=postgres://postgres:pw@127.0.0.1:5432/postgres \
//!     cargo test --features postgres --test workflow
//! ```

use std::time::Duration;

use actix_web::{App, http::StatusCode, test, web};
use scriptorium::app::{AppState, app_state, open_database};
use scriptorium::model::build::{self, BuildReport, BuildStatus, NewDiagnostic};
use scriptorium::model::compiler::{ArtifactStore, BuildExecutor, BuildQueue, CompilerConfig};
use scriptorium::model::entity::{account as account_entity, project_file, revision_file};
use scriptorium::model::file::{self, SaveOutcome};
use scriptorium::model::membership::{self, Role};
use scriptorium::model::objects::ObjectStore;
use scriptorium::model::{Clock, ModelError, SystemClock, account, project, revision};
use sea_orm::{ActiveModelTrait, ConnectionTrait, EntityTrait, Set};
use tokio_util::sync::CancellationToken;

struct Fixture {
    _dir: tempfile::TempDir,
    db: aster_forge_db::DbHandles,
    artifacts: ArtifactStore,
    objects: ObjectStore,
    /// An account that owns the projects the Model tests create.
    owner: i64,
}

/// Inserts an account directly (no password work) for Model-level tests.
async fn person(db: &sea_orm::DatabaseConnection, username: &str) -> i64 {
    account_entity::ActiveModel {
        username: Set(username.to_owned()),
        display_name: Set(username.to_owned()),
        password_hash: Set("not-a-real-hash".to_owned()),
        created_at: Set(SystemClock.now()),
        ..Default::default()
    }
    .insert(db)
    .await
    .unwrap()
    .id
}

/// A new, empty database: a SQLite file in `dir`, or a fresh database on the server named by
/// `SCRIPTORIUM_TEST_DATABASE_URL`.
async fn fresh_database(dir: &std::path::Path) -> aster_forge_db::DatabaseConfig {
    let Some(admin) = std::env::var("SCRIPTORIUM_TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.is_empty())
    else {
        let url = format!("sqlite://{}?mode=rwc", dir.join("test.db").display());
        return aster_forge_db::DatabaseConfig::new(url);
    };
    let name = format!("scr_{}", aster_forge_utils::id::new_short_token());
    let server =
        aster_forge_db::Database::connect(&aster_forge_db::DatabaseConfig::new(admin.as_str()))
            .open()
            .await
            .unwrap();
    server
        .writer()
        .execute_unprepared(&format!("CREATE DATABASE {name}"))
        .await
        .unwrap();
    let (base, _) = admin.rsplit_once('/').unwrap();
    aster_forge_db::DatabaseConfig::new(format!("{base}/{name}"))
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let objects = ObjectStore::new(dir.path().join("objects"));
    let db = open_database(&fresh_database(dir.path()).await)
        .await
        .unwrap();
    let artifacts = ArtifactStore::new(dir.path().join("artifacts"));
    let owner = person(db.writer(), "owner").await;
    Fixture {
        _dir: dir,
        db,
        artifacts,
        objects,
        owner,
    }
}

/// Build settings that run `tectonic` as the LaTeX compiler.
fn compiler(
    tectonic: impl Into<std::path::PathBuf>,
    timeout: Duration,
    offline: bool,
) -> CompilerConfig {
    let mut config = CompilerConfig::new(timeout);
    config.programs.insert(
        scriptorium::model::toolchain::latex::TECTONIC.to_owned(),
        tectonic.into(),
    );
    config.offline = offline;
    config
}

fn tectonic() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join("tectonic"))
            .find(|p| p.is_file())
    })
}

#[tokio::test]
async fn garbage_collection_keeps_referenced_contents_only() {
    use scriptorium::model::objects::collect_garbage;
    let f = fixture().await;
    let p = project::create(f.db.writer(), &f.objects, "Drafts", f.owner, &SystemClock)
        .await
        .unwrap();
    let main = file::list(f.db.reader(), p.id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.path == "main.tex")
        .unwrap();
    // v2 is saved and then replaced by v3 without ever being frozen in a revision.
    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        main.id,
        1,
        "draft two",
        &SystemClock,
    )
    .await
    .unwrap();
    let draft_two = scriptorium::model::sha256_hex(b"draft two");
    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        main.id,
        2,
        "draft three",
        &SystemClock,
    )
    .await
    .unwrap();

    // Young objects are kept whatever their state.
    let kept = collect_garbage(f.db.reader(), &f.objects, Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(kept.removed, 0);
    let report = collect_garbage(f.db.reader(), &f.objects, Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(report.removed, 1, "only the unreferenced draft goes");
    assert!(f.objects.get(&draft_two).await.is_err());
    let now = file::get(f.db.reader(), p.id, main.id).await.unwrap();
    assert_eq!(file::read(&f.objects, &now).await.unwrap(), "draft three");
    // Revision 1 still has its original main.tex.
    let first = revision::files_with_content(f.db.reader(), &f.objects, 1)
        .await
        .unwrap();
    assert!(
        first
            .iter()
            .any(|(x, text)| x.path == "main.tex" && text.contains("\\documentclass"))
    );
}

#[tokio::test]
async fn migrations_are_idempotent_and_enforce_the_schema() {
    let dir = tempfile::tempdir().unwrap();
    let database = fresh_database(dir.path()).await;
    let objects = ObjectStore::new(dir.path().join("objects"));
    let first = open_database(&database).await.unwrap();
    let owner = person(first.writer(), "owner").await;
    let created = project::create(first.writer(), &objects, "Thesis", owner, &SystemClock)
        .await
        .unwrap();
    drop(first);
    // A second start finds the history and applies nothing new.
    let db = open_database(&database).await.unwrap();
    assert_eq!(
        project::get(db.reader(), created.id).await.unwrap().name,
        "Thesis"
    );

    // CHECK constraint on the queue state.
    let bad_status = db
        .writer()
        .execute_unprepared("UPDATE build SET status = 'lost'")
        .await;
    assert!(bad_status.is_ok(), "no rows yet, nothing to violate");
    build::submit(db.writer(), created.id, owner, &SystemClock)
        .await
        .unwrap();
    assert!(
        db.writer()
            .execute_unprepared("UPDATE build SET status = 'lost'")
            .await
            .is_err(),
        "status outside the state machine must be rejected"
    );

    // History keeps its authors: they must exist and cannot be deleted while referenced.
    assert!(
        db.writer()
            .execute_unprepared("UPDATE revision SET author_id = 999999")
            .await
            .is_err(),
        "a revision's author must be an existing account"
    );
    assert!(
        db.writer()
            .execute_unprepared(&format!("DELETE FROM account WHERE id = {owner}"))
            .await
            .is_err(),
        "an account that wrote history cannot be deleted"
    );

    // Deleting a project cascades to every dependent row.
    project::delete(db.writer(), created.id).await.unwrap_err(); // queued build blocks it
    db.writer()
        .execute_unprepared("UPDATE build SET status = 'failed'")
        .await
        .unwrap();
    project::delete(db.writer(), created.id).await.unwrap();
    assert!(
        project_file::Entity::find()
            .all(db.reader())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        revision_file::Entity::find()
            .all(db.reader())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn project_files_and_optimistic_saves() {
    let f = fixture().await;
    let p = project::create(
        f.db.writer(),
        &f.objects,
        "  Report  ",
        f.owner,
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(p.name, "Report");
    assert!(matches!(
        project::create(f.db.writer(), &f.objects, "   ", f.owner, &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));

    let files = file::list(f.db.reader(), p.id).await.unwrap();
    let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["main.tex", "sections/introduction.tex"]);
    let history = revision::list(f.db.reader(), p.id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].file_count, 2);

    let intro = &files[1];
    // Two editors load version 1; the first save wins, the second gets a conflict.
    let first = file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        intro.id,
        1,
        "first",
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(first, SaveOutcome::Saved { version: 2 });
    let second = file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        intro.id,
        1,
        "second",
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(
        second,
        SaveOutcome::Conflict {
            current_version: 2,
            current_content: "first".into()
        }
    );
    assert_eq!(
        file::read(
            &f.objects,
            &file::get(f.db.reader(), p.id, intro.id).await.unwrap()
        )
        .await
        .unwrap(),
        "first"
    );
    // Saving identical content does not bump the version.
    assert_eq!(
        file::save(
            f.db.writer(),
            &f.objects,
            p.id,
            intro.id,
            2,
            "first",
            &SystemClock
        )
        .await
        .unwrap(),
        SaveOutcome::Saved { version: 2 }
    );
    // Oversized content is refused.
    let big = "x".repeat(file::MAX_FILE_BYTES + 1);
    assert!(matches!(
        file::save(
            f.db.writer(),
            &f.objects,
            p.id,
            intro.id,
            2,
            &big,
            &SystemClock
        )
        .await,
        Err(ModelError::Invalid(_))
    ));

    // New files: path rules and duplicates.
    file::create(
        f.db.writer(),
        &f.objects,
        p.id,
        "refs.bib",
        "",
        &SystemClock,
    )
    .await
    .unwrap();
    assert!(matches!(
        file::create(
            f.db.writer(),
            &f.objects,
            p.id,
            "refs.bib",
            "",
            &SystemClock
        )
        .await,
        Err(ModelError::Conflict(_))
    ));
    assert!(matches!(
        file::create(
            f.db.writer(),
            &f.objects,
            p.id,
            "../x.tex",
            "",
            &SystemClock
        )
        .await,
        Err(ModelError::Invalid(_))
    ));
    // A file of another project is not reachable.
    let other = project::create(f.db.writer(), &f.objects, "Other", f.owner, &SystemClock)
        .await
        .unwrap();
    assert!(matches!(
        file::get(f.db.reader(), other.id, intro.id).await,
        Err(ModelError::NotFound(_))
    ));

    // The main file cannot be deleted; the main file must exist.
    let main = &files[0];
    assert!(matches!(
        file::delete(f.db.writer(), p.id, main.id, &SystemClock).await,
        Err(ModelError::Conflict(_))
    ));
    assert!(matches!(
        project::set_main_file(f.db.writer(), p.id, "nope.tex", &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));
    project::set_main_file(
        f.db.writer(),
        p.id,
        "sections/introduction.tex",
        &SystemClock,
    )
    .await
    .unwrap();
    file::delete(f.db.writer(), p.id, main.id, &SystemClock)
        .await
        .unwrap();
}

#[tokio::test]
async fn renaming_files_keeps_content_and_moves_the_main_document() {
    let f = fixture().await;
    let p = project::create(f.db.writer(), &f.objects, "Rename", f.owner, &SystemClock)
        .await
        .unwrap();
    let files = file::list(f.db.reader(), p.id).await.unwrap();
    let main = files.iter().find(|x| x.path == "main.tex").unwrap().clone();
    let intro = files
        .iter()
        .find(|x| x.path == "sections/introduction.tex")
        .unwrap()
        .clone();

    let moved = file::rename(
        f.db.writer(),
        p.id,
        intro.id,
        " chapters/intro.tex ",
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(moved.path, "chapters/intro.tex");
    assert_eq!(
        moved.sha256, intro.sha256,
        "renaming keeps the content object"
    );
    assert_eq!(
        moved.version, intro.version,
        "renaming does not invalidate open editors"
    );

    // Renaming the main document carries the project's main file with it.
    file::rename(f.db.writer(), p.id, main.id, "thesis.tex", &SystemClock)
        .await
        .unwrap();
    assert_eq!(
        project::get(f.db.reader(), p.id).await.unwrap().main_file,
        "thesis.tex"
    );
    assert!(matches!(
        file::rename(f.db.writer(), p.id, main.id, "thesis.md", &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));
    assert!(matches!(
        file::rename(
            f.db.writer(),
            p.id,
            main.id,
            "chapters/intro.tex",
            &SystemClock
        )
        .await,
        Err(ModelError::Conflict(_))
    ));
    assert!(matches!(
        file::rename(f.db.writer(), p.id, main.id, "../escape.tex", &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));
    // Same path is a no-op; the frozen revision still has the old names.
    file::rename(f.db.writer(), p.id, main.id, "thesis.tex", &SystemClock)
        .await
        .unwrap();
    let first = revision::list(f.db.reader(), p.id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let frozen = revision::files(f.db.reader(), first.revision.id)
        .await
        .unwrap();
    assert!(frozen.iter().any(|x| x.path == "main.tex"));
    // Builds use the renamed main document.
    let b = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    assert_eq!(b.main_file, "thesis.tex");
}

#[tokio::test]
async fn revisions_are_reused_for_unchanged_sources_and_restore_creates_history() {
    let f = fixture().await;
    let p = project::create(f.db.writer(), &f.objects, "Notes", f.owner, &SystemClock)
        .await
        .unwrap();
    let files = file::list(f.db.reader(), p.id).await.unwrap();
    let main = files.iter().find(|x| x.path == "main.tex").unwrap();

    let b1 = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    let b2 = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    assert_eq!(
        b1.revision_id, b2.revision_id,
        "unchanged sources reuse one revision"
    );

    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        main.id,
        1,
        "changed",
        &SystemClock,
    )
    .await
    .unwrap();
    file::create(
        f.db.writer(),
        &f.objects,
        p.id,
        "extra.tex",
        "extra",
        &SystemClock,
    )
    .await
    .unwrap();
    let b3 = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    assert_ne!(b3.revision_id, b1.revision_id);
    // The earlier revision still holds the original bytes.
    let frozen = revision::files(f.db.reader(), b1.revision_id)
        .await
        .unwrap();
    let frozen_main = frozen.iter().find(|x| x.path == "main.tex").unwrap();
    assert!(
        f.objects
            .get_text(&frozen_main.sha256)
            .await
            .unwrap()
            .contains("\\documentclass")
    );
    assert!(!frozen.iter().any(|x| x.path == "extra.tex"));

    let restored = revision::restore(f.db.writer(), p.id, b1.revision_id, f.owner, &SystemClock)
        .await
        .unwrap();
    assert_eq!(restored.message, "Restored revision #1");
    let now = file::list(f.db.reader(), p.id).await.unwrap();
    assert_eq!(now.len(), 2, "files added after the revision are removed");
    let main_now = now.iter().find(|x| x.path == "main.tex").unwrap();
    assert!(
        file::read(&f.objects, main_now)
            .await
            .unwrap()
            .contains("\\documentclass")
    );
    assert_eq!(
        main_now.version, 3,
        "restore bumps the version so stale editors conflict"
    );
    let history = revision::list(f.db.reader(), p.id).await.unwrap();
    assert_eq!(history.first().unwrap().revision.number, 3);

    // A revision of another project cannot be restored here.
    let other = project::create(f.db.writer(), &f.objects, "Other", f.owner, &SystemClock)
        .await
        .unwrap();
    assert!(matches!(
        revision::restore(
            f.db.writer(),
            other.id,
            b1.revision_id,
            f.owner,
            &SystemClock
        )
        .await,
        Err(ModelError::NotFound(_))
    ));
}

#[tokio::test]
async fn queue_is_fifo_and_survives_restarts() {
    let f = fixture().await;
    let p = project::create(f.db.writer(), &f.objects, "Queue", f.owner, &SystemClock)
        .await
        .unwrap();
    let first = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    let second = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    assert_eq!(first.status, "queued");

    let claimed = build::claim_next(f.db.writer(), &SystemClock)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.build.id, first.id);
    assert_eq!(claimed.build.status, "running");
    assert_eq!(claimed.files.len(), 2);

    // The process "restarts": the running build goes back to the queue, ahead of the second.
    assert_eq!(build::recover_interrupted(f.db.writer()).await.unwrap(), 1);
    let again = build::claim_next(f.db.writer(), &SystemClock)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.build.id, first.id);

    let report = BuildReport {
        succeeded: false,
        summary: "boom".into(),
        duration_ms: 5,
        artifacts: vec![],
        diagnostics: vec![NewDiagnostic {
            severity: "error",
            file: Some("main.tex".into()),
            line: Some(3),
            message: "Undefined control sequence".into(),
            hint: None,
        }],
    };
    assert!(
        build::complete(f.db.writer(), first.id, report.clone(), &SystemClock)
            .await
            .unwrap()
    );
    // Completing twice is ignored: only a running build can finish.
    assert!(
        !build::complete(f.db.writer(), first.id, report, &SystemClock)
            .await
            .unwrap()
    );
    let detail = build::detail(f.db.reader(), first.id).await.unwrap();
    assert_eq!(detail.status(), Some(BuildStatus::Failed));
    assert_eq!(detail.diagnostics.len(), 1);

    let next = build::claim_next(f.db.writer(), &SystemClock)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.build.id, second.id);
    assert!(
        build::claim_next(f.db.writer(), &SystemClock)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn executor_typesets_and_explains_failures() {
    let Some(tectonic) = tectonic() else {
        eprintln!("tectonic not installed; skipping");
        return;
    };
    let f = fixture().await;
    let queue = BuildQueue::default();
    let executor = BuildExecutor::new(
        f.db.writer().clone(),
        f.artifacts.clone(),
        compiler(tectonic, Duration::from_secs(120), false),
        queue,
        std::sync::Arc::new(SystemClock),
        f.objects.clone(),
    );
    let shutdown = CancellationToken::new();
    let p = project::create(f.db.writer(), &f.objects, "Typeset", f.owner, &SystemClock)
        .await
        .unwrap();

    let ok = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    assert!(executor.run_next(&shutdown).await.unwrap());
    let detail = build::detail(f.db.reader(), ok.id).await.unwrap();
    assert_eq!(
        detail.status(),
        Some(BuildStatus::Succeeded),
        "{:?}",
        detail.build.summary
    );
    let pdf = detail.artifact(build::ArtifactKind::Pdf).unwrap();
    let bytes = std::fs::read(f.artifacts.path_of(pdf).unwrap()).unwrap();
    assert!(bytes.starts_with(b"%PDF"));
    assert_eq!(scriptorium::model::sha256_hex(&bytes), pdf.sha256);
    assert!(detail.artifact(build::ArtifactKind::Log).is_some());
    assert!(detail.build.duration_ms.is_some());

    // Break the build in an included file: the diagnostic names the file, line and package.
    let files = file::list(f.db.reader(), p.id).await.unwrap();
    let intro = files
        .iter()
        .find(|x| x.path == "sections/introduction.tex")
        .unwrap();
    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        intro.id,
        intro.version,
        "\\section{Intro}\n\\notacommand\n",
        &SystemClock,
    )
    .await
    .unwrap();
    let failed = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    executor.run_next(&shutdown).await.unwrap();
    let detail = build::detail(f.db.reader(), failed.id).await.unwrap();
    assert_eq!(detail.status(), Some(BuildStatus::Failed));
    assert!(detail.artifact(build::ArtifactKind::Pdf).is_none());
    let d = &detail.diagnostics[0];
    assert_eq!(d.file.as_deref(), Some("sections/introduction.tex"));
    assert_eq!(d.line, Some(2));
    assert!(d.hint.is_some());

    let main = files.iter().find(|x| x.path == "main.tex").unwrap();
    let broken = file::read(&f.objects, main).await.unwrap().replace(
        "\\usepackage{booktabs}",
        "\\usepackage{definitelynotapackage}",
    );
    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        main.id,
        main.version,
        &broken,
        &SystemClock,
    )
    .await
    .unwrap();
    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        intro.id,
        intro.version + 1,
        "Fine.\n",
        &SystemClock,
    )
    .await
    .unwrap();
    let missing = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    executor.run_next(&shutdown).await.unwrap();
    let detail = build::detail(f.db.reader(), missing.id).await.unwrap();
    assert_eq!(detail.status(), Some(BuildStatus::Failed));
    let d = &detail.diagnostics[0];
    assert_eq!(d.file.as_deref(), Some("main.tex"));
    assert_eq!(d.line, Some(3), "points at the \\usepackage line");
    assert!(
        d.hint
            .as_deref()
            .unwrap()
            .contains("`definitelynotapackage`"),
        "{d:?}"
    );

    // The earlier successful PDF is still served for its own build.
    assert!(
        build::artifact(f.db.reader(), ok.id, build::ArtifactKind::Pdf)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn executor_reports_a_missing_compiler_and_a_timeout() {
    let f = fixture().await;
    let shutdown = CancellationToken::new();
    let p = project::create(
        f.db.writer(),
        &f.objects,
        "Broken toolchain",
        f.owner,
        &SystemClock,
    )
    .await
    .unwrap();
    let executor = BuildExecutor::new(
        f.db.writer().clone(),
        f.artifacts.clone(),
        compiler("/nonexistent/tectonic", Duration::from_secs(5), true),
        BuildQueue::default(),
        std::sync::Arc::new(SystemClock),
        f.objects.clone(),
    );
    let b = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    executor.run_next(&shutdown).await.unwrap();
    let detail = build::detail(f.db.reader(), b.id).await.unwrap();
    assert_eq!(detail.status(), Some(BuildStatus::Failed));
    assert!(
        detail
            .build
            .summary
            .unwrap()
            .contains("could not be started")
    );
    assert_eq!(detail.diagnostics.len(), 1);

    // A stub that ignores its arguments and never finishes stands in for a hung compiler.
    let stub_dir = tempfile::tempdir().unwrap();
    let stub = stub_dir.path().join("hung-compiler");
    std::fs::write(&stub, "#!/bin/sh\nsleep 30\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let slow = BuildExecutor::new(
        f.db.writer().clone(),
        f.artifacts.clone(),
        compiler(stub, Duration::from_secs(1), false),
        BuildQueue::default(),
        std::sync::Arc::new(SystemClock),
        f.objects.clone(),
    );
    let b = build::submit(f.db.writer(), p.id, f.owner, &SystemClock)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    slow.run_next(&shutdown).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the deadline stops the process tree"
    );
    let detail = build::detail(f.db.reader(), b.id).await.unwrap();
    assert_eq!(detail.status(), Some(BuildStatus::Failed));
    assert!(
        detail.build.summary.unwrap().contains("time limit"),
        "timeout is reported"
    );
}

async fn service_state(f: &Fixture) -> web::Data<AppState> {
    web::Data::new(app_state(
        f.db.clone(),
        f.artifacts.clone(),
        BuildQueue::default(),
        account::Passwords::new(2).await.unwrap(),
        std::sync::Arc::new(SystemClock),
        f.objects.clone(),
        scriptorium::model::live::LiveHub::new(
            f.db.writer().clone(),
            f.objects.clone(),
            std::sync::Arc::new(SystemClock),
            f._dir.path().join("live"),
        ),
    ))
}

#[tokio::test]
async fn accounts_sessions_and_invitations() {
    let f = fixture().await;
    let passwords = account::Passwords::new(2).await.unwrap();

    // Registration normalizes the username and refuses duplicates and short passwords.
    let alice = account::register(
        f.db.writer(),
        &passwords,
        " Alice ",
        "Alice Liu",
        "correct horse",
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(alice.username, "alice");
    assert_ne!(
        alice.password_hash, "correct horse",
        "only the hash is stored"
    );
    assert!(matches!(
        account::register(
            f.db.writer(),
            &passwords,
            "ALICE",
            "",
            "another password",
            &SystemClock
        )
        .await,
        Err(ModelError::Conflict(_))
    ));
    assert!(matches!(
        account::register(f.db.writer(), &passwords, "bob", "", "short", &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));
    let bob = account::register(
        f.db.writer(),
        &passwords,
        "bob",
        "",
        "bob password",
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(
        bob.display_name, "bob",
        "display name defaults to the username"
    );

    // Wrong password and unknown user get the same answer.
    let wrong = account::authenticate(f.db.reader(), &passwords, "alice", "nope nope")
        .await
        .unwrap_err()
        .to_string();
    let unknown = account::authenticate(f.db.reader(), &passwords, "nobody", "nope nope")
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(wrong, unknown);
    assert_eq!(
        account::authenticate(f.db.reader(), &passwords, "Alice", "correct horse")
            .await
            .unwrap()
            .id,
        alice.id
    );

    // Sessions: the token resolves to the account until it is ended; the database holds a hash.
    let token = account::start_session(f.db.writer(), alice.id, &SystemClock)
        .await
        .unwrap();
    assert_eq!(
        account::session_account(f.db.reader(), &token, &SystemClock)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(alice.id)
    );
    let stored = scriptorium::model::entity::session::Entity::find()
        .all(f.db.reader())
        .await
        .unwrap();
    assert!(stored.iter().all(|s| s.token_hash != token));
    account::end_session(f.db.writer(), &token, &SystemClock)
        .await
        .unwrap();
    assert!(
        account::session_account(f.db.reader(), &token, &SystemClock)
            .await
            .unwrap()
            .is_none()
    );

    // The creator owns the project; others cannot see it.
    let p = project::create(
        f.db.writer(),
        &f.objects,
        "Shared paper",
        alice.id,
        &SystemClock,
    )
    .await
    .unwrap();
    assert_eq!(
        membership::require(f.db.reader(), p.id, alice.id)
            .await
            .unwrap(),
        Role::Owner
    );
    assert!(matches!(
        membership::require(f.db.reader(), p.id, bob.id).await,
        Err(ModelError::NotFound(_))
    ));
    assert!(
        project::list(f.db.reader(), bob.id)
            .await
            .unwrap()
            .is_empty()
    );

    // Invitation rules.
    assert!(matches!(
        membership::invite(f.db.writer(), p.id, alice.id, "nobody", &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));
    assert!(matches!(
        membership::invite(f.db.writer(), p.id, alice.id, "alice", &SystemClock).await,
        Err(ModelError::Invalid(_))
    ));
    let invitation = membership::invite(f.db.writer(), p.id, alice.id, "BOB", &SystemClock)
        .await
        .unwrap();
    assert!(matches!(
        membership::invite(f.db.writer(), p.id, alice.id, "bob", &SystemClock).await,
        Err(ModelError::Conflict(_))
    ));
    let received = membership::received_invitations(f.db.reader(), bob.id)
        .await
        .unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].project.name, "Shared paper");
    // Only the invitee can answer.
    assert!(matches!(
        membership::accept(f.db.writer(), invitation.id, alice.id, &SystemClock).await,
        Err(ModelError::NotFound(_))
    ));
    assert_eq!(
        membership::accept(f.db.writer(), invitation.id, bob.id, &SystemClock)
            .await
            .unwrap(),
        p.id
    );
    assert_eq!(
        membership::require(f.db.reader(), p.id, bob.id)
            .await
            .unwrap(),
        Role::Editor
    );
    assert!(
        membership::received_invitations(f.db.reader(), bob.id)
            .await
            .unwrap()
            .is_empty(),
        "accepting removes the invitation"
    );
    let listed = project::list(f.db.reader(), bob.id).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].owner, "Alice Liu");
    assert_eq!(listed[0].member_count, 2);

    // Editors cannot manage people; the owner cannot leave or be removed.
    assert!(matches!(
        membership::invite(f.db.writer(), p.id, bob.id, "owner", &SystemClock).await,
        Err(ModelError::Forbidden(_))
    ));
    assert!(matches!(
        membership::remove(f.db.writer(), p.id, bob.id, alice.id).await,
        Err(ModelError::Forbidden(_))
    ));
    assert!(matches!(
        membership::leave(f.db.writer(), p.id, alice.id).await,
        Err(ModelError::Invalid(_))
    ));

    // Work is attributed to whoever did it.
    let b = build::submit(f.db.writer(), p.id, bob.id, &SystemClock)
        .await
        .unwrap();
    assert_eq!(b.requested_by, bob.id);
    let r = revision::get(f.db.reader(), b.revision_id).await.unwrap();
    assert_eq!(
        r.author_id, alice.id,
        "unchanged sources reuse Alice's revision"
    );
    let main = file::list(f.db.reader(), p.id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.path == "main.tex")
        .unwrap();
    file::save(
        f.db.writer(),
        &f.objects,
        p.id,
        main.id,
        main.version,
        "Bob's text",
        &SystemClock,
    )
    .await
    .unwrap();
    let b = build::submit(f.db.writer(), p.id, bob.id, &SystemClock)
        .await
        .unwrap();
    let r = revision::get(f.db.reader(), b.revision_id).await.unwrap();
    assert_eq!(r.author_id, bob.id, "Bob's change is Bob's revision");
    let names = account::names(f.db.reader(), [alice.id, bob.id, alice.id])
        .await
        .unwrap();
    assert_eq!(names.get(&alice.id).map(String::as_str), Some("Alice Liu"));

    // Removing and leaving end access; the invitation can be withdrawn before it is answered.
    membership::remove(f.db.writer(), p.id, alice.id, bob.id)
        .await
        .unwrap();
    assert!(
        membership::require(f.db.reader(), p.id, bob.id)
            .await
            .is_err()
    );
    let again = membership::invite(f.db.writer(), p.id, alice.id, "bob", &SystemClock)
        .await
        .unwrap();
    membership::revoke(f.db.writer(), p.id, again.id, alice.id)
        .await
        .unwrap();
    assert!(matches!(
        membership::accept(f.db.writer(), again.id, bob.id, &SystemClock).await,
        Err(ModelError::NotFound(_))
    ));
    let third = membership::invite(f.db.writer(), p.id, alice.id, "bob", &SystemClock)
        .await
        .unwrap();
    membership::accept(f.db.writer(), third.id, bob.id, &SystemClock)
        .await
        .unwrap();
    membership::leave(f.db.writer(), p.id, bob.id)
        .await
        .unwrap();
    assert!(
        membership::require(f.db.reader(), p.id, bob.id)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn sessions_expire_on_the_injected_clock() {
    use aster_forge_utils::time::ManualClock;
    let f = fixture().await;
    let start = chrono::DateTime::parse_from_rfc3339("2026-12-07T09:00:00Z")
        .unwrap()
        .to_utc();
    let clock = ManualClock::new(start);
    let token = account::start_session(f.db.writer(), f.owner, &clock)
        .await
        .unwrap();
    clock.advance(chrono::TimeDelta::days(account::SESSION_DAYS) - chrono::TimeDelta::seconds(1));
    assert!(
        account::session_account(f.db.reader(), &token, &clock)
            .await
            .unwrap()
            .is_some(),
        "still valid one second before expiry"
    );
    clock.advance(chrono::TimeDelta::seconds(1));
    assert!(
        account::session_account(f.db.reader(), &token, &clock)
            .await
            .unwrap()
            .is_none(),
        "expired exactly at the deadline"
    );
    // Ending any session also sweeps the expired ones.
    account::end_session(f.db.writer(), "unrelated", &clock)
        .await
        .unwrap();
    assert!(
        scriptorium::model::entity::session::Entity::find()
            .all(f.db.reader())
            .await
            .unwrap()
            .is_empty()
    );
}

/// Signs up through the controller and returns the session cookie.
async fn sign_up<S, B>(app: &S, username: &str) -> actix_web::cookie::Cookie<'static>
where
    S: actix_web::dev::Service<
            actix_http::Request,
            Response = actix_web::dev::ServiceResponse<B>,
            Error = actix_web::Error,
        >,
{
    let resp = test::call_service(
        app,
        test::TestRequest::post()
            .uri("/register")
            .set_form([
                ("username", username),
                ("display_name", ""),
                ("password", "a long password"),
                ("password_confirm", "a long password"),
            ])
            .to_request(),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::SEE_OTHER,
        "registration of {username}"
    );
    let cookie = resp
        .response()
        .cookies()
        .find(|c| c.name() == scriptorium::controller::SESSION_COOKIE)
        .expect("session cookie")
        .into_owned();
    assert!(cookie.http_only().unwrap_or(false));
    assert_eq!(cookie.same_site(), Some(actix_web::cookie::SameSite::Lax));
    cookie
}

fn location(resp: &actix_web::dev::ServiceResponse<impl actix_web::body::MessageBody>) -> String {
    resp.headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

#[actix_web::test]
async fn http_controllers_render_views_and_map_errors() {
    let f = fixture().await;
    let app = test::init_service(
        App::new()
            .app_data(service_state(&f).await)
            .configure(scriptorium::controller::configure),
    )
    .await;

    // Without a session, pages send you to sign in and JSON calls get 401.
    let resp = test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&resp), "/login");
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/projects/1?file=2")
            .to_request(),
    )
    .await;
    assert_eq!(location(&resp), "/login?next=%2Fprojects%2F1%3Ffile%3D2");
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/projects/1/files/1")
            .set_json(serde_json::json!({"version": 1, "content": "x"}))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    for uri in ["/login", "/register"] {
        let resp = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    }

    let alice = sign_up(&app, "alice").await;
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/")
            .cookie(alice.clone())
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/projects")
            .cookie(alice.clone())
            .set_form([("name", "Demo")])
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let project_uri = location(&resp);
    assert!(project_uri.starts_with("/projects/"));

    let body = test::call_and_read_body(
        &app,
        test::TestRequest::get()
            .uri(&project_uri)
            .cookie(alice.clone())
            .to_request(),
    )
    .await;
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("id=\"editor\""));
    // The text is not in the page: the editor fetches it from the file's live room.
    assert!(!body.contains("\\documentclass"));
    assert!(body.contains("/live\""), "the editor names its live room");
    assert!(
        body.contains("src=\"&#x2f;static&#x2f;editor.js\"")
            || body.contains("src=\"/static/editor.js\"")
    );
    assert!(body.contains("id=\"share-dialog\""));

    // Static assets carry an entity tag; revalidating with it costs no body.
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/static/editor.js")
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let etag = resp
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/static/editor.js")
            .insert_header(("if-none-match", etag.as_str()))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);

    let project_id: i64 = project_uri
        .trim_start_matches("/projects/")
        .parse()
        .unwrap();
    let main = file::list(f.db.reader(), project_id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.path == "main.tex")
        .unwrap();
    let save_uri = format!("/projects/{project_id}/files/{}", main.id);
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&save_uri)
            .cookie(alice.clone())
            .set_json(serde_json::json!({"version": 1, "content": "v2"}))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&save_uri)
            .cookie(alice.clone())
            .set_json(serde_json::json!({"version": 1, "content": "stale"}))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(body["status"], "conflict");
    assert_eq!(body["current_content"], "v2");

    // Renaming through the controller redirects back to the renamed file.
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/projects/{project_id}/files/{}/rename", main.id))
            .cookie(alice.clone())
            .set_form([("path", "report.tex")])
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        project::get(f.db.reader(), project_id)
            .await
            .unwrap()
            .main_file,
        "report.tex"
    );

    // Invalid form input redirects back with a readable message.
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/projects/{project_id}/files"))
            .cookie(alice.clone())
            .set_form([("path", "../escape.tex")])
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert!(location(&resp).contains("error="));

    // Submitting a build answers at once with a redirect; the build waits in the queue.
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/projects/{project_id}/builds"))
            .cookie(alice.clone())
            .set_form([("file", main.id.to_string())])
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let builds = build::list_for_project(f.db.reader(), project_id, 5)
        .await
        .unwrap();
    let status_uri = format!("/builds/{}/status", builds[0].id);
    let status: serde_json::Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri(&status_uri)
            .cookie(alice.clone())
            .to_request(),
    )
    .await;
    assert_eq!(status["status"], "queued");
    assert_eq!(status["finished"], false);

    for (uri, expected) in [
        ("/projects/999999", StatusCode::NOT_FOUND),
        ("/builds/999999", StatusCode::NOT_FOUND),
        ("/builds/999999/pdf", StatusCode::NOT_FOUND),
        ("/nope", StatusCode::NOT_FOUND),
        ("/static/app.css", StatusCode::OK),
        ("/health", StatusCode::OK),
    ] {
        let resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(uri)
                .cookie(alice.clone())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), expected, "{uri}");
    }
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!("/projects/{project_id}/revisions"))
            .cookie(alice.clone())
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Sign-out ends the session on the server, not just in the browser.
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/logout")
            .cookie(alice.clone())
            .to_request(),
    )
    .await;
    assert_eq!(location(&resp), "/login");
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/")
            .cookie(alice.clone())
            .to_request(),
    )
    .await;
    assert_eq!(location(&resp), "/login", "the old cookie no longer works");
}

#[actix_web::test]
async fn http_sharing_controls_access() {
    let f = fixture().await;
    let app = test::init_service(
        App::new()
            .app_data(service_state(&f).await)
            .configure(scriptorium::controller::configure),
    )
    .await;
    let alice = sign_up(&app, "alice").await;
    let bob = sign_up(&app, "bob").await;
    let get = |uri: String, cookie: actix_web::cookie::Cookie<'static>| {
        test::TestRequest::get()
            .uri(&uri)
            .cookie(cookie)
            .to_request()
    };
    let post = |uri: String,
                cookie: actix_web::cookie::Cookie<'static>,
                form: Vec<(&'static str, String)>| {
        test::TestRequest::post()
            .uri(&uri)
            .cookie(cookie)
            .set_form(form)
            .to_request()
    };

    let resp = test::call_service(
        &app,
        post(
            "/projects".into(),
            alice.clone(),
            vec![("name", "Paper".into())],
        ),
    )
    .await;
    let project_uri = location(&resp);
    let project_id: i64 = project_uri
        .trim_start_matches("/projects/")
        .parse()
        .unwrap();
    let b = build::submit(
        f.db.writer(),
        project_id,
        membership_owner(&f, project_id).await,
        &SystemClock,
    )
    .await
    .unwrap();

    // Bob is not a member: the project, its builds and its history do not exist for him.
    for uri in [
        project_uri.clone(),
        format!("/projects/{project_id}/revisions"),
        format!("/builds/{}", b.id),
        format!("/builds/{}/pdf", b.id),
        format!("/revisions/{}", b.revision_id),
    ] {
        let resp = test::call_service(&app, get(uri.clone(), bob.clone())).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    let resp = test::call_service(
        &app,
        post(
            format!("/projects/{project_id}/delete"),
            bob.clone(),
            vec![],
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Alice invites Bob; Bob sees it on his project list and accepts.
    let resp = test::call_service(
        &app,
        post(
            format!("/projects/{project_id}/invitations"),
            alice.clone(),
            vec![("username", "bob".into())],
        ),
    )
    .await;
    assert_eq!(location(&resp), format!("/projects/{project_id}?share=1"));
    let resp = test::call_service(
        &app,
        post(
            format!("/projects/{project_id}/invitations"),
            alice.clone(),
            vec![("username", "carol".into())],
        ),
    )
    .await;
    assert!(
        location(&resp).contains("error="),
        "unknown usernames are reported"
    );
    let home = test::call_and_read_body(&app, get("/".into(), bob.clone())).await;
    let home = String::from_utf8(home.to_vec()).unwrap();
    assert!(home.contains("invited you to edit"));
    let invitation = membership::received_invitations(f.db.reader(), account_id(&f, "bob").await)
        .await
        .unwrap()
        .remove(0);
    let resp = test::call_service(
        &app,
        post(
            format!("/invitations/{}/accept", invitation.invitation.id),
            bob.clone(),
            vec![],
        ),
    )
    .await;
    assert_eq!(location(&resp), project_uri);
    let resp = test::call_service(&app, get(project_uri.clone(), bob.clone())).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = test::call_service(&app, get(format!("/builds/{}", b.id), bob.clone())).await;
    assert_eq!(resp.status(), StatusCode::OK);

    // An editor may not delete the project; the refusal comes back as a message.
    let resp = test::call_service(
        &app,
        post(
            format!("/projects/{project_id}/delete"),
            bob.clone(),
            vec![],
        ),
    )
    .await;
    assert!(location(&resp).contains("error=Only%20the%20project%20owner"));
    assert!(project::get(f.db.reader(), project_id).await.is_ok());

    // Bob leaves and loses access again.
    let resp = test::call_service(
        &app,
        post(format!("/projects/{project_id}/leave"), bob.clone(), vec![]),
    )
    .await;
    assert_eq!(location(&resp), "/");
    let resp = test::call_service(&app, get(project_uri.clone(), bob.clone())).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Wrong credentials re-render the form with one message for both cases.
    for (username, password) in [("alice", "wrong password"), ("nobody", "wrong password")] {
        let resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/login")
                .set_form([("username", username), ("password", password)])
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = String::from_utf8(test::read_body(resp).await.to_vec()).unwrap();
        assert!(body.contains("Wrong username or password."), "{username}");
    }
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/login")
            .set_form([
                ("username", "alice"),
                ("password", "a long password"),
                ("next", "//evil.example"),
            ])
            .to_request(),
    )
    .await;
    assert_eq!(
        location(&resp),
        "/",
        "only local paths are followed after sign-in"
    );
}

async fn account_id(f: &Fixture, username: &str) -> i64 {
    account::find_by_username(f.db.reader(), username)
        .await
        .unwrap()
        .unwrap()
        .id
}

async fn membership_owner(f: &Fixture, project_id: i64) -> i64 {
    membership::members(f.db.reader(), project_id)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.role == Role::Owner)
        .unwrap()
        .account
        .id
}

// ---------- Live editing rooms ----------

mod live {
    use super::*;
    use scriptorium::model::live::{LiveHub, Session, replace_text};
    use yrs::sync::{Message, MessageReader, SyncMessage};
    use yrs::updates::decoder::{Decode, DecoderV1};
    use yrs::updates::encoder::{Encode, Encoder, EncoderV1};
    use yrs::{Doc, GetString, OffsetKind, Options, ReadTxn, Text, Transact, Update};

    /// A browser stand-in: its own Yjs document and a session in the room.
    struct Client {
        doc: Doc,
        session: Session,
    }

    fn new_doc() -> Doc {
        Doc::with_options(Options {
            offset_kind: OffsetKind::Utf16,
            ..Options::default()
        })
    }

    fn encode(messages: Vec<Message>) -> Vec<u8> {
        let mut encoder = EncoderV1::new();
        for message in messages {
            message.encode(&mut encoder);
        }
        encoder.to_vec()
    }

    fn apply(doc: &Doc, bytes: &[u8]) {
        let mut decoder = DecoderV1::from(bytes);
        for message in MessageReader::new(&mut decoder) {
            if let Message::Sync(SyncMessage::SyncStep2(u) | SyncMessage::Update(u)) =
                message.unwrap()
            {
                doc.transact_mut()
                    .apply_update(Update::decode_v1(&u).unwrap())
                    .unwrap();
            }
        }
    }

    impl Client {
        /// Connects with `doc` (a fresh one, or one kept from an earlier connection) and runs the
        /// y-websocket handshake both ways.
        async fn connect(hub: &LiveHub, project: i64, file: i64, account: i64, doc: Doc) -> Self {
            let session = hub.join(project, file, account).await.unwrap();
            // The greeting carries the room's state vector: answer with what the room lacks,
            // and ask for what this client lacks.
            let mut decoder = DecoderV1::from(session.greeting.as_slice());
            let mut answer = Vec::new();
            for message in MessageReader::new(&mut decoder) {
                if let Message::Sync(SyncMessage::SyncStep1(sv)) = message.unwrap() {
                    let missing = doc.transact().encode_state_as_update_v1(&sv);
                    answer.push(Message::Sync(SyncMessage::SyncStep2(missing)));
                }
            }
            answer.push(Message::Sync(SyncMessage::SyncStep1(
                doc.transact().state_vector(),
            )));
            let reply = session.receive(&encode(answer)).await.unwrap();
            apply(&doc, &reply);
            Self { doc, session }
        }

        fn text(&self) -> String {
            let text = self.doc.get_or_insert_text("content");
            text.get_string(&self.doc.transact())
        }

        async fn type_text(&self, target: &str) {
            let update = replace_text(&self.doc, target);
            let reply = self
                .session
                .receive(&encode(vec![Message::Sync(SyncMessage::Update(update))]))
                .await
                .unwrap();
            assert!(reply.is_empty());
        }

        async fn insert_at_start(&self, chunk: &str) {
            let text = self.doc.get_or_insert_text("content");
            let update = {
                let mut txn = self.doc.transact_mut();
                text.insert(&mut txn, 0, chunk);
                txn.encode_update_v1()
            };
            self.session
                .receive(&encode(vec![Message::Sync(SyncMessage::Update(update))]))
                .await
                .unwrap();
        }

        /// Applies everything other connections sent so far.
        fn drain(&mut self) {
            while let Ok(message) = self.session.rx.try_recv() {
                if message.from != self.session.id {
                    apply(&self.doc, &message.bytes);
                }
            }
        }
    }

    async fn setup() -> (Fixture, LiveHub, i64, i64, i64) {
        let f = fixture().await;
        let bob = person(f.db.writer(), "bob").await;
        let p = project::create(f.db.writer(), &f.objects, "Live", f.owner, &SystemClock)
            .await
            .unwrap();
        let main = file::list(f.db.reader(), p.id)
            .await
            .unwrap()
            .into_iter()
            .find(|x| x.path == "main.tex")
            .unwrap();
        let hub = LiveHub::with_flush_delay(
            f.db.writer().clone(),
            f.objects.clone(),
            std::sync::Arc::new(SystemClock),
            f._dir.path().join("live"),
            Duration::from_millis(30),
        );
        (f, hub, p.id, main.id, bob)
    }

    async fn stored(f: &Fixture, project: i64, file_id: i64) -> (String, i64) {
        let row = file::get(f.db.reader(), project, file_id).await.unwrap();
        (file::read(&f.objects, &row).await.unwrap(), row.version)
    }

    #[tokio::test]
    async fn concurrent_edits_converge_and_are_written_back() {
        let (f, hub, p, file_id, bob) = setup().await;
        let (original, version) = stored(&f, p, file_id).await;
        let mut alice = Client::connect(&hub, p, file_id, f.owner, new_doc()).await;
        let mut bobs = Client::connect(&hub, p, file_id, bob, new_doc()).await;
        assert_eq!(
            alice.text(),
            original,
            "a new client receives the stored text"
        );
        assert_eq!(bobs.text(), original);

        // Both type before seeing each other's edit.
        alice
            .type_text(&format!("{original}% Alice was here\n"))
            .await;
        bobs.insert_at_start("% Bob was here\n").await;
        alice.drain();
        bobs.drain();
        assert_eq!(alice.text(), bobs.text(), "the two documents converge");
        assert!(alice.text().starts_with("% Bob was here\n"));
        assert!(alice.text().ends_with("% Alice was here\n"));

        hub.flush_project(p).await.unwrap();
        let (text, new_version) = stored(&f, p, file_id).await;
        assert_eq!(text, alice.text(), "the room wrote the merged text back");
        assert_eq!(new_version, version + 1);

        // Edits stop: the debounced write-back runs without being asked.
        alice.type_text(&format!("{}% later\n", alice.text())).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(stored(&f, p, file_id).await.0.ends_with("% later\n"));
        assert_eq!(hub.connections(file_id).await, 2);
        bobs.session.leave().await;
        alice.session.leave().await;
        assert_eq!(
            hub.connections(file_id).await,
            0,
            "the last leave closes the room"
        );
    }

    #[tokio::test]
    async fn another_writer_wins_and_open_editors_follow() {
        let (f, hub, p, file_id, bob) = setup().await;
        let mut alice = Client::connect(&hub, p, file_id, f.owner, new_doc()).await;
        let mut bobs = Client::connect(&hub, p, file_id, bob, new_doc()).await;
        let (_, version) = stored(&f, p, file_id).await;

        // Alice types, and before the room writes back, a save through the JSON endpoint lands.
        alice.type_text("Alice's unsaved draft").await;
        file::save(
            f.db.writer(),
            &f.objects,
            p,
            file_id,
            version,
            "Saved elsewhere",
            &SystemClock,
        )
        .await
        .unwrap();
        hub.flush_project(p).await.unwrap();
        assert_eq!(
            stored(&f, p, file_id).await.0,
            "Saved elsewhere",
            "the stored write wins"
        );
        alice.drain();
        bobs.drain();
        assert_eq!(alice.text(), "Saved elsewhere");
        assert_eq!(bobs.text(), "Saved elsewhere");

        // A restore while the room is idle reaches open editors through refresh_project.
        revision::restore(f.db.writer(), p, 1, f.owner, &SystemClock)
            .await
            .unwrap();
        hub.refresh_project(p).await.unwrap();
        alice.drain();
        assert!(
            alice.text().contains("\\documentclass"),
            "editors switch to the restored text"
        );
    }

    #[tokio::test]
    async fn a_restart_keeps_the_document_history() {
        let (f, hub, p, file_id, _) = setup().await;
        let alice = Client::connect(&hub, p, file_id, f.owner, new_doc()).await;
        alice.type_text("Line one\n").await;
        let kept = alice.doc.clone();
        alice.session.leave().await;

        // A new process: a new hub over the same state directory. The browser still holds its
        // old document and reconnects with it.
        let restarted = LiveHub::with_flush_delay(
            f.db.writer().clone(),
            f.objects.clone(),
            std::sync::Arc::new(SystemClock),
            f._dir.path().join("live"),
            Duration::from_millis(30),
        );
        let again = Client::connect(&restarted, p, file_id, f.owner, kept).await;
        assert_eq!(
            again.text(),
            "Line one\n",
            "no duplicated text after reconnecting"
        );
        again.type_text("Line one\nLine two\n").await;
        restarted.flush_project(p).await.unwrap();
        assert_eq!(stored(&f, p, file_id).await.0, "Line one\nLine two\n");
    }

    #[tokio::test]
    async fn removed_members_are_disconnected_and_deleted_files_close() {
        let (f, hub, p, file_id, bob) = setup().await;
        let alice = Client::connect(&hub, p, file_id, f.owner, new_doc()).await;
        let bobs = Client::connect(&hub, p, file_id, bob, new_doc()).await;
        hub.kick(p, bob).await;
        assert!(bobs.session.cancel.is_cancelled());
        assert!(!alice.session.cancel.is_cancelled());

        hub.close_file(file_id).await;
        assert!(alice.session.cancel.is_cancelled());
        assert!(matches!(
            alice
                .session
                .receive(&encode(vec![Message::AwarenessQuery]))
                .await,
            Err(ModelError::NotFound(_))
        ));
        assert!(
            !f._dir
                .path()
                .join("live")
                .join(format!("{file_id}.ystate"))
                .exists()
        );
    }
}

#[actix_web::test]
async fn the_live_socket_checks_access_and_syncs_members() {
    use futures_util::{SinkExt, StreamExt};
    use yrs::sync::{Message, MessageReader, SyncMessage};
    use yrs::updates::decoder::{Decode, DecoderV1};
    use yrs::updates::encoder::{Encode, Encoder, EncoderV1};
    use yrs::{GetString, ReadTxn, StateVector, Transact, Update};

    let f = fixture().await;
    let state = service_state(&f).await;
    let server = actix_test::start(move || {
        App::new()
            .app_data(state.clone())
            .configure(scriptorium::controller::configure)
    });
    // Redirects stay visible: the session cookie arrives on the 303 after registering.
    let client = awc::Client::builder().disable_redirects().finish();
    let sign_up = async |name: &str| {
        let resp = client
            .post(server.url("/register"))
            .send_form(&[
                ("username", name),
                ("display_name", ""),
                ("password", "a long password"),
                ("password_confirm", "a long password"),
            ])
            .await
            .unwrap();
        resp.cookie(scriptorium::controller::SESSION_COOKIE)
            .unwrap()
            .into_owned()
    };
    let alice = sign_up("alice").await;
    let eve = sign_up("eve").await;
    let created = client
        .post(server.url("/projects"))
        .cookie(alice.clone())
        .send_form(&[("name", "Socket")])
        .await
        .unwrap();
    let project_id: i64 = created
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .trim_start_matches("/projects/")
        .parse()
        .unwrap();
    let main = file::list(f.db.reader(), project_id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.path == "main.tex")
        .unwrap();
    let path = format!("/projects/{project_id}/files/{}/live", main.id);
    let refused = |result: Result<_, awc::error::WsClientError>, status: u16| match result {
        Err(awc::error::WsClientError::InvalidResponseStatus(got)) => {
            assert_eq!(got.as_u16(), status)
        }
        Err(other) => panic!("expected {status}, got {other}"),
        Ok(_) => panic!("expected {status}, the handshake succeeded"),
    };

    refused(
        client.ws(server.url(&path)).connect().await.map(|_| ()),
        303,
    );
    refused(
        client
            .ws(server.url(&path))
            .cookie(eve.clone())
            .connect()
            .await
            .map(|_| ()),
        404,
    );
    refused(
        client
            .ws(server.url(&path))
            .origin("https://evil.example")
            .cookie(alice.clone())
            .connect()
            .await
            .map(|_| ()),
        403,
    );

    let (_, mut socket) = client
        .ws(server.url(&path))
        .cookie(alice.clone())
        .connect()
        .await
        .unwrap();
    // The room opens with its state vector; asking with an empty one returns the whole text.
    let Some(Ok(awc::ws::Frame::Binary(greeting))) = socket.next().await else {
        panic!("no greeting");
    };
    let mut decoder = DecoderV1::from(greeting.as_ref());
    assert!(matches!(
        MessageReader::new(&mut decoder).next(),
        Some(Ok(Message::Sync(SyncMessage::SyncStep1(_))))
    ));
    let mut encoder = EncoderV1::new();
    Message::Sync(SyncMessage::SyncStep1(StateVector::default())).encode(&mut encoder);
    socket
        .send(awc::ws::Message::Binary(encoder.to_vec().into()))
        .await
        .unwrap();
    let Some(Ok(awc::ws::Frame::Binary(reply))) = socket.next().await else {
        panic!("no sync reply");
    };
    let doc = yrs::Doc::new();
    let mut decoder = DecoderV1::from(reply.as_ref());
    for message in MessageReader::new(&mut decoder) {
        if let Message::Sync(SyncMessage::SyncStep2(update)) = message.unwrap() {
            doc.transact_mut()
                .apply_update(Update::decode_v1(&update).unwrap())
                .unwrap();
        }
    }
    let text = doc
        .get_or_insert_text("content")
        .get_string(&doc.transact());
    assert_eq!(text, file::read(&f.objects, &main).await.unwrap());
    assert!(!doc.transact().state_vector().is_empty());
}
