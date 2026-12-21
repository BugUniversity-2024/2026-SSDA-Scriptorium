//! Process assembly: configuration, database, build executor and HTTP server, registered as
//! components of the runtime so shutdown runs in dependency order
//! (HTTP server -> build executor -> database).

use std::sync::Arc;

use actix_web::{App, HttpServer, web};
use aster_forge_runtime::{RuntimeComponentKind, RuntimeServiceComponent};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::model::compiler::{ArtifactStore, BuildExecutor, BuildQueue};

/// Name of the build executor runtime component.
pub const BUILD_EXECUTOR_COMPONENT: &str = "build_executor";
/// Name of the object garbage collector runtime component.
pub const OBJECT_GC_COMPONENT: &str = "object_gc";
/// How often unreferenced file contents are removed.
const OBJECT_GC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
/// Objects younger than this are kept: a save writes its object before the row that refers to it.
const OBJECT_GC_GRACE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Removes unreferenced objects on start and then every [`OBJECT_GC_INTERVAL`] until `shutdown`.
async fn collect_objects(
    db: sea_orm::DatabaseConnection,
    objects: crate::model::objects::ObjectStore,
    live: crate::model::live::LiveHub,
    shutdown: CancellationToken,
) {
    loop {
        match crate::model::file::all_ids(&db).await {
            Ok(ids) => {
                if let Err(error) = live.remove_orphaned_state(&ids).await {
                    tracing::warn!(%error, "could not remove live state of deleted files");
                }
            }
            Err(error) => tracing::warn!(%error, "could not list files"),
        }
        match crate::model::objects::collect_garbage(&db, &objects, OBJECT_GC_GRACE).await {
            Ok(report) if report.removed > 0 => {
                tracing::info!(
                    removed = report.removed,
                    kept = report.kept,
                    "removed unreferenced file contents"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "object garbage collection failed"),
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(OBJECT_GC_INTERVAL) => {}
        }
    }
}
const HTTP_SHUTDOWN_TIMEOUT_SECS: u64 = 8;

/// Shared state handed to controllers.
#[derive(Clone)]
pub struct AppState {
    /// Database reader/writer handles.
    pub db: aster_forge_db::DbHandles,
    /// Wakes the build executor.
    pub queue: BuildQueue,
    /// Stored build artifacts.
    pub artifacts: ArtifactStore,
    /// The View layer.
    pub views: Arc<crate::view::Views>,
    /// Password hashing for sign-in and registration.
    pub passwords: crate::model::account::Passwords,
    /// The wall clock every stored timestamp comes from.
    pub clock: Arc<dyn crate::model::Clock>,
    /// File contents.
    pub objects: crate::model::objects::ObjectStore,
    /// Live editing rooms.
    pub live: crate::model::live::LiveHub,
}

/// Opens the database (SQLite, PostgreSQL or MySQL, by URL scheme) and applies migrations.
///
/// # Errors
///
/// Returns a readable message when the database cannot be opened or migrated.
pub async fn open_database(
    database: &aster_forge_db::DatabaseConfig,
) -> Result<aster_forge_db::DbHandles, String> {
    let mut handles = aster_forge_db::Database::connect(database)
        .open()
        .await
        .map_err(|e| format!("database: {e}"))?;
    crate::model::migration::run(handles.writer())
        .await
        .map_err(|e| format!("migrations: {e}"))?;
    handles
        .attach_reader()
        .await
        .map_err(|e| format!("database reader: {e}"))?;
    Ok(handles)
}

/// Builds the state used by controllers.
#[must_use]
pub fn app_state(
    db: aster_forge_db::DbHandles,
    artifacts: ArtifactStore,
    queue: BuildQueue,
    passwords: crate::model::account::Passwords,
    clock: Arc<dyn crate::model::Clock>,
    objects: crate::model::objects::ObjectStore,
    live: crate::model::live::LiveHub,
) -> AppState {
    AppState {
        db,
        queue,
        artifacts,
        views: Arc::new(crate::view::Views::new()),
        passwords,
        clock,
        objects,
        live,
    }
}

/// Runs the service until SIGINT/SIGTERM.
///
/// # Errors
///
/// Returns an I/O error for invalid configuration, startup failures or failed shutdown.
pub async fn run() -> std::io::Result<()> {
    aster_forge_panic::install_panic_hook(aster_forge_panic::PanicHookConfig::new(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        "",
    ));
    let loaded =
        crate::config::load(&crate::config::default_path()).map_err(std::io::Error::other)?;
    let config = loaded.config;
    let _logging_guard = aster_forge_logging::Logging::from_config(&config.logging)
        .init()
        .map_err(std::io::Error::other)?;
    if loaded.created {
        tracing::info!(path = %loaded.path.display(), "wrote a default configuration file; review it");
    }
    tracing::info!(path = %loaded.path.display(), "configuration loaded");
    std::fs::create_dir_all(config.artifact_root())?;
    let compiler = config.compiler();
    for (name, program) in &compiler.programs {
        if !program.is_file() {
            tracing::warn!(
                program = %program.display(),
                "{name} was not found; builds that need it will fail until [compiler] points to it"
            );
        }
    }

    let database = config.database().map_err(std::io::Error::other)?;
    let objects = crate::model::objects::ObjectStore::new(config.objects_root());
    let db = open_database(&database)
        .await
        .map_err(std::io::Error::other)?;
    let artifacts = ArtifactStore::new(config.artifact_root());
    let queue = BuildQueue::default();

    let executor_shutdown = CancellationToken::new();
    let clock: Arc<dyn crate::model::Clock> = Arc::new(crate::model::SystemClock);
    let executor = BuildExecutor::new(
        db.writer().clone(),
        artifacts.clone(),
        compiler,
        queue.clone(),
        clock.clone(),
        objects.clone(),
    );
    let executor_task = tokio::spawn(executor.run(executor_shutdown.clone()));
    let live = crate::model::live::LiveHub::new(
        db.writer().clone(),
        objects.clone(),
        clock.clone(),
        config.live_root(),
    );
    let gc_shutdown = CancellationToken::new();
    let gc_task = tokio::spawn(collect_objects(
        db.writer().clone(),
        objects.clone(),
        live.clone(),
        gc_shutdown.clone(),
    ));

    let passwords =
        crate::model::account::Passwords::new(config.auth.password_hash_max_concurrency)
            .await
            .map_err(std::io::Error::other)?;
    let state = web::Data::new(app_state(
        db.clone(),
        artifacts,
        queue,
        passwords,
        clock,
        objects,
        live,
    ));
    tracing::info!(host = %config.server.host, port = config.server.port, "Scriptorium listening on http://{}:{}", config.server.host, config.server.port);

    aster_forge_runtime::AsterRuntime::builder()
        .component(aster_forge_runtime::try_runtime_component_with_shutdown(
            move |shutdown_token| http_service(&config, state, shutdown_token),
        ))?
        .component(aster_forge_runtime::shutdown_resource_component_after(
            BUILD_EXECUTOR_COMPONENT,
            RuntimeComponentKind::Tasks,
            "build_executor_stop",
            &[],
            (executor_shutdown, executor_task),
            |(token, task)| async move {
                token.cancel();
                task.await.map_err(Into::into)
            },
        ))
        .component(aster_forge_runtime::shutdown_resource_component_after(
            OBJECT_GC_COMPONENT,
            RuntimeComponentKind::Tasks,
            "object_gc_stop",
            &[],
            (gc_shutdown, gc_task),
            |(token, task)| async move {
                token.cancel();
                task.await.map_err(Into::into)
            },
        ))
        .component(aster_forge_runtime::database_component_after(
            db,
            &[BUILD_EXECUTOR_COMPONENT, OBJECT_GC_COMPONENT],
        ))
        .run()
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))
        .and_then(std::convert::identity)
}

fn http_service(
    config: &Config,
    state: web::Data<AppState>,
    shutdown_token: CancellationToken,
) -> std::io::Result<RuntimeServiceComponent<actix_web::dev::Server>> {
    let server = HttpServer::new(move || {
        App::new()
            .app_data(state.clone())
            .wrap(actix_web::middleware::Logger::new("%r %s %Dms"))
            .configure(crate::controller::configure)
    })
    .bind((config.server.host.as_str(), config.server.port))?
    .shutdown_timeout(HTTP_SHUTDOWN_TIMEOUT_SECS)
    .disable_signals()
    .run();
    let handle = server.handle();
    Ok(RuntimeServiceComponent::new(
        "http",
        RuntimeComponentKind::Core,
        server,
        shutdown_token,
        move || async move {
            handle.stop(true).await;
        },
    ))
}
