//! The in-process build executor: claims queued builds, runs the project's toolchain as a
//! child process, stores artifacts and records the report.
//!
//! What to run and how to read its output belongs to the toolchain (`super::toolchain`); this
//! module owns the workspace, the limits and the report. Child-process lifetime (deadline,
//! cancellation, bounded output, process-tree cleanup) is delegated to `aster_forge_process`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::build::{
    ArtifactKind, BuildReport, ClaimedBuild, NewArtifact, NewDiagnostic, claim_next, complete,
    recover_interrupted,
};
use super::entity::artifact;
use super::{ModelError, ModelResult, sha256_hex};

/// How often the executor looks for queued builds when nobody wakes it.
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Bytes of compiler console output kept per stream.
const OUTPUT_LIMIT: usize = 256 * 1024;

/// Compiler settings shared by every toolchain.
#[derive(Debug, Clone)]
pub struct CompilerConfig {
    /// Executables by name, such as `tectonic`. A name without an entry is run as is, so the
    /// operating system looks it up on `PATH`.
    pub programs: BTreeMap<String, PathBuf>,
    /// Upper bound of one compiler run.
    pub timeout: Duration,
    /// Never download resources during a build; use what is cached locally.
    pub offline: bool,
}

impl CompilerConfig {
    /// Settings with no configured programs, online, with the given time limit.
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            programs: BTreeMap::new(),
            timeout,
            offline: false,
        }
    }

    /// The executable configured for `name`, or `name` itself.
    #[must_use]
    pub fn program(&self, name: &str) -> PathBuf {
        self.programs
            .get(name)
            .cloned()
            .unwrap_or_else(|| PathBuf::from(name))
    }
}

/// Where build artifacts live on disk: `<root>/<project id>/<build id>/<file>`.
#[derive(Debug, Clone)]
pub struct ArtifactStore {
    root: PathBuf,
}

impl ArtifactStore {
    /// Creates a store rooted at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Absolute path of a stored artifact.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::Invalid`] for a stored path that tries to leave the root.
    pub fn path_of(&self, artifact: &artifact::Model) -> ModelResult<PathBuf> {
        let relative = Path::new(&artifact.storage_path);
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(ModelError::invalid("invalid artifact path"));
        }
        Ok(self.root.join(relative))
    }

    /// Removes every artifact of a deleted project.
    ///
    /// # Errors
    ///
    /// Returns an I/O error other than "not found".
    pub async fn remove_project(&self, project_id: i64) -> ModelResult<()> {
        match tokio::fs::remove_dir_all(self.root.join(project_id.to_string())).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn store(
        &self,
        project_id: i64,
        build_id: i64,
        kind: ArtifactKind,
        bytes: &[u8],
    ) -> std::io::Result<NewArtifact> {
        let name = match kind {
            ArtifactKind::Pdf => "document.pdf",
            ArtifactKind::Log => "build.log",
        };
        let storage_path = format!("{project_id}/{build_id}/{name}");
        let path = self.root.join(&storage_path);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, bytes).await?;
        Ok(NewArtifact {
            kind,
            storage_path,
            size_bytes: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
            sha256: sha256_hex(bytes),
        })
    }
}

/// Wakes the executor after a build was submitted.
#[derive(Debug, Clone, Default)]
pub struct BuildQueue {
    wake: Arc<Notify>,
}

impl BuildQueue {
    /// Tells the executor that work may be waiting.
    pub fn notify(&self) {
        self.wake.notify_one();
    }
}

/// Executes queued builds one at a time.
pub struct BuildExecutor {
    db: sea_orm::DatabaseConnection,
    store: ArtifactStore,
    config: CompilerConfig,
    queue: BuildQueue,
    clock: std::sync::Arc<dyn super::Clock>,
    objects: super::objects::ObjectStore,
}

impl BuildExecutor {
    /// Creates an executor writing through `db` (the writer connection), stamping times from
    /// `clock` and reading sources from `objects`.
    #[must_use]
    pub fn new(
        db: sea_orm::DatabaseConnection,
        store: ArtifactStore,
        config: CompilerConfig,
        queue: BuildQueue,
        clock: std::sync::Arc<dyn super::Clock>,
        objects: super::objects::ObjectStore,
    ) -> Self {
        Self {
            db,
            store,
            config,
            queue,
            clock,
            objects,
        }
    }

    /// Runs until `shutdown` is cancelled. A build interrupted by shutdown stays `running` and is
    /// returned to the queue by [`recover_interrupted`] on the next start.
    pub async fn run(self, shutdown: CancellationToken) {
        match recover_interrupted(&self.db).await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "re-queued builds interrupted by a restart"),
            Err(error) => tracing::error!(%error, "could not recover interrupted builds"),
        }
        loop {
            if shutdown.is_cancelled() {
                break;
            }
            match self.run_next(&shutdown).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => tracing::error!(%error, "build executor step failed"),
            }
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = self.queue.wake.notified() => {}
                () = tokio::time::sleep(POLL_INTERVAL) => {}
            }
        }
        tracing::info!("build executor stopped");
    }

    /// Claims and executes one queued build. Returns whether a build was claimed.
    ///
    /// # Errors
    ///
    /// Returns a database error from claiming or completing.
    pub async fn run_next(&self, shutdown: &CancellationToken) -> ModelResult<bool> {
        let Some(claimed) = claim_next(&self.db, self.clock.as_ref()).await? else {
            return Ok(false);
        };
        let build_id = claimed.build.id;
        tracing::info!(
            build_id,
            project_id = claimed.build.project_id,
            "build started"
        );
        let Some(report) = self.execute(&claimed, shutdown).await else {
            tracing::info!(build_id, "build interrupted by shutdown");
            return Ok(true);
        };
        let succeeded = report.succeeded;
        let recorded = complete(&self.db, build_id, report, self.clock.as_ref()).await?;
        tracing::info!(build_id, succeeded, recorded, "build finished");
        Ok(true)
    }

    /// Compiles one claimed build. Returns `None` when shutdown interrupted it.
    async fn execute(
        &self,
        claimed: &ClaimedBuild,
        shutdown: &CancellationToken,
    ) -> Option<BuildReport> {
        let started = Instant::now();
        let outcome = self.compile(claimed, shutdown).await;
        let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let compiled = match outcome {
            CompileResult::Interrupted => return None,
            CompileResult::Done(compiled) => compiled,
        };
        let build = &claimed.build;
        let mut artifacts = Vec::new();
        let mut summary = compiled.summary;
        let mut succeeded = compiled.pdf.is_some();
        match self
            .store
            .store(
                build.project_id,
                build.id,
                ArtifactKind::Log,
                compiled.log.as_bytes(),
            )
            .await
        {
            Ok(artifact) => artifacts.push(artifact),
            Err(error) => tracing::warn!(build_id = build.id, %error, "could not store build log"),
        }
        if let Some(pdf) = compiled.pdf {
            match self
                .store
                .store(build.project_id, build.id, ArtifactKind::Pdf, &pdf)
                .await
            {
                Ok(artifact) => artifacts.push(artifact),
                Err(error) => {
                    succeeded = false;
                    summary = format!("The PDF could not be stored: {error}");
                }
            }
        }
        let mut diagnostics = compiled.diagnostics;
        if !succeeded && !diagnostics.iter().any(|d| d.severity == "error") {
            diagnostics.insert(
                0,
                NewDiagnostic {
                    severity: "error",
                    file: None,
                    line: None,
                    message: summary.clone(),
                    hint: None,
                },
            );
        }
        Some(BuildReport {
            succeeded,
            summary,
            duration_ms,
            artifacts,
            diagnostics,
        })
    }

    async fn compile(&self, claimed: &ClaimedBuild, shutdown: &CancellationToken) -> CompileResult {
        let Some(toolchain) = super::toolchain::for_main(&claimed.build.main_file) else {
            return CompileResult::Done(Compiled::failed(format!(
                "No toolchain builds `{}`. The main document must end in {}.",
                claimed.build.main_file,
                super::toolchain::main_extensions_label()
            )));
        };
        let workspace = match prepare_workspace(&self.objects, claimed).await {
            Ok(workspace) => workspace,
            Err(error) => {
                return CompileResult::Done(Compiled::failed(format!(
                    "The sources could not be prepared: {error}"
                )));
            }
        };
        let main = workspace.path().join("src").join(&claimed.build.main_file);
        let out_dir = workspace.path().join("out");
        let job = super::toolchain::Job {
            main: &main,
            out_dir: &out_dir,
            config: &self.config,
        };
        let invocation = toolchain.invocation(&job);
        let program = invocation.program.clone();
        let mut spec =
            aster_forge_process::ProcessSpec::new(invocation.program, self.config.timeout);
        spec.args = invocation.args;
        spec.stdout_limit = OUTPUT_LIMIT;
        spec.stderr_limit = OUTPUT_LIMIT;

        let cancel = shutdown.child_token();
        let outcome = aster_forge_process::run(spec, &cancel, |_stream, _bytes| {}).await;
        let mut console = String::from_utf8_lossy(&outcome.stdout.bytes).into_owned();
        console.push_str(&String::from_utf8_lossy(&outcome.stderr.bytes));
        if outcome.stdout.truncated || outcome.stderr.truncated {
            console.push_str("\n[compiler output truncated]\n");
        }

        let mut log = console.clone();
        if let Some((heading, path)) = toolchain.log_file(&job) {
            let own_log = tokio::fs::read_to_string(path).await.unwrap_or_default();
            if !own_log.is_empty() {
                log.push_str(&format!("\n===== {heading} =====\n"));
                log.push_str(&own_log);
            }
        }
        let sources = read_sources(workspace.path(), claimed, toolchain).await;
        let diagnostics = toolchain.diagnostics(&console, &sources);

        use aster_forge_process::ProcessFailure;
        let failure = match &outcome.status {
            Err(ProcessFailure::Cancelled | ProcessFailure::CancelledBeforeStart) => {
                return CompileResult::Interrupted;
            }
            Err(ProcessFailure::TimedOut) => Some(format!(
                "The build exceeded the {} second time limit and was stopped.",
                self.config.timeout.as_secs()
            )),
            Err(ProcessFailure::Spawn(error)) => Some(format!(
                "The compiler `{}` could not be started: {error}",
                program.display()
            )),
            Err(ProcessFailure::Wait(error)) => {
                Some(format!("The compiler could not be observed: {error}"))
            }
            Ok(status) if !status.success() => Some(
                diagnostics
                    .iter()
                    .find(|d| d.severity == "error")
                    .map_or_else(
                        || format!("The compiler failed ({status})."),
                        |d| d.message.clone(),
                    ),
            ),
            Ok(_) => None,
        };
        let failure = failure.or_else(|| {
            outcome
                .cleanup_error
                .as_ref()
                .map(|error| format!("The compiler's processes could not be cleaned up: {error}"))
        });
        if let Some(summary) = failure {
            return CompileResult::Done(Compiled {
                pdf: None,
                log,
                summary,
                diagnostics,
            });
        }
        match tokio::fs::read(toolchain.output(&job)).await {
            Ok(pdf) => {
                let summary = format!(
                    "PDF produced ({:.1} KiB){}",
                    pdf.len() as f64 / 1024.0,
                    match diagnostics
                        .iter()
                        .filter(|d| d.severity == "warning")
                        .count()
                    {
                        0 => String::new(),
                        n => format!(", {n} warning(s)"),
                    }
                );
                CompileResult::Done(Compiled {
                    pdf: Some(pdf),
                    log,
                    summary,
                    diagnostics,
                })
            }
            Err(error) => CompileResult::Done(Compiled {
                pdf: None,
                log,
                summary: format!("The compiler finished but produced no PDF: {error}"),
                diagnostics,
            }),
        }
    }
}

enum CompileResult {
    Interrupted,
    Done(Compiled),
}

struct Compiled {
    pdf: Option<Vec<u8>>,
    log: String,
    summary: String,
    diagnostics: Vec<NewDiagnostic>,
}

impl Compiled {
    fn failed(summary: String) -> Self {
        Self {
            pdf: None,
            log: summary.clone(),
            summary,
            diagnostics: Vec::new(),
        }
    }
}

/// The text of the frozen sources of the toolchain's format, read back from the workspace, for
/// locating diagnostics.
async fn read_sources(
    workspace: &std::path::Path,
    claimed: &ClaimedBuild,
    toolchain: &dyn super::toolchain::Toolchain,
) -> Vec<(String, String)> {
    let mut sources = Vec::new();
    for file in &claimed.files {
        if !super::toolchain::for_source(&file.path).is_some_and(|t| t.name() == toolchain.name()) {
            continue;
        }
        if let Ok(text) = tokio::fs::read_to_string(workspace.join("src").join(&file.path)).await {
            sources.push((file.path.clone(), text));
        }
    }
    sources
}

/// Writes the frozen revision into a fresh temporary directory (`src/`, `out/`).
async fn prepare_workspace(
    objects: &super::objects::ObjectStore,
    claimed: &ClaimedBuild,
) -> std::io::Result<tempfile::TempDir> {
    let workspace = tempfile::Builder::new()
        .prefix("scriptorium-build-")
        .tempdir()?;
    let src = workspace.path().join("src");
    tokio::fs::create_dir_all(&src).await?;
    tokio::fs::create_dir_all(workspace.path().join("out")).await?;
    for file in &claimed.files {
        // Paths were validated when written; re-check before touching the filesystem.
        let path = super::file::normalize_path(&file.path).map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string())
        })?;
        let target = src.join(path);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        objects
            .copy_to(&file.sha256, &target)
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?;
    }
    Ok(workspace)
}
