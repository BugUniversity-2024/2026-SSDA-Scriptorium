//! View layer: turns Model data into HTML.
//!
//! Each page has a presentation struct built from Model types and a MiniJinja template under
//! `templates/`. Views format values for display (dates, sizes, labels) and never access the
//! database or make business decisions.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use minijinja::{Environment, Value, context};
use serde::Serialize;

use crate::model::build::{ArtifactKind, BuildDetail, BuildStatus};
use crate::model::entity::{account, build, project, project_file, revision, revision_file};
use crate::model::membership::{Member, ReceivedInvitation, Role, SentInvitation};
use crate::model::project::ProjectSummary;
use crate::model::revision::RevisionSummary;
use crate::model::toolchain;

/// Display names by account id, for "by …" attribution.
pub type Names = HashMap<i64, String>;

/// Rendering failure (a template bug).
#[derive(Debug, thiserror::Error)]
#[error("template error: {0}")]
pub struct ViewError(#[from] minijinja::Error);

/// Static assets served under `/static/`: (path, content type, bytes). Fonts are embedded so the
/// interface looks the same without network access (SIL Open Font License, see `static/fonts/`).
pub const STATIC_ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "app.css",
        "text/css; charset=utf-8",
        include_bytes!("static/app.css"),
    ),
    (
        "app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("static/app.js"),
    ),
    (
        "editor.js",
        "text/javascript; charset=utf-8",
        include_bytes!("static/editor.js"),
    ),
    (
        "editor.js.LICENSES.txt",
        "text/plain; charset=utf-8",
        include_bytes!("static/editor.js.LICENSES.txt"),
    ),
    (
        "fonts/ibm-plex-sans.woff2",
        "font/woff2",
        include_bytes!("static/fonts/ibm-plex-sans.woff2"),
    ),
    (
        "fonts/jetbrains-mono-normal.woff2",
        "font/woff2",
        include_bytes!("static/fonts/jetbrains-mono-normal.woff2"),
    ),
];

const TEMPLATES: &[(&str, &str)] = &[
    ("layout.html", include_str!("templates/layout.html")),
    ("index.html", include_str!("templates/index.html")),
    ("workspace.html", include_str!("templates/workspace.html")),
    ("build.html", include_str!("templates/build.html")),
    ("revisions.html", include_str!("templates/revisions.html")),
    ("revision.html", include_str!("templates/revision.html")),
    ("error.html", include_str!("templates/error.html")),
    ("login.html", include_str!("templates/login.html")),
    ("register.html", include_str!("templates/register.html")),
    ("macros.html", include_str!("templates/macros.html")),
];

/// The compiled templates.
pub struct Views {
    env: Environment<'static>,
}

impl std::fmt::Debug for Views {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Views").finish_non_exhaustive()
    }
}

impl Default for Views {
    fn default() -> Self {
        Self::new()
    }
}

impl Views {
    /// Loads every template. Templates are embedded, so a syntax error fails the unit tests.
    #[must_use]
    pub fn new() -> Self {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
        for (name, source) in TEMPLATES {
            if let Err(error) = env.add_template(name, source) {
                tracing::error!(%error, template = name, "invalid template");
            }
        }
        Self { env }
    }

    fn render<S: Serialize>(&self, name: &str, context: &S) -> Result<String, ViewError> {
        Ok(self.env.get_template(name)?.render(context)?)
    }

    /// Renders a page for a signed-in account; the app bar shows who it is.
    fn render_for<S: Serialize>(
        &self,
        name: &str,
        viewer: &account::Model,
        page: &S,
    ) -> Result<String, ViewError> {
        let ctx = context! { viewer => ViewerView::from(viewer), ..Value::from_serialize(page) };
        Ok(self.env.get_template(name)?.render(ctx)?)
    }

    /// The sign-in page.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn login(
        &self,
        next: &str,
        username: &str,
        error: Option<&str>,
    ) -> Result<String, ViewError> {
        self.render(
            "login.html",
            &context! { title => "Sign in", next, username, problem => error },
        )
    }

    /// The registration page.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn register(
        &self,
        username: &str,
        display_name: &str,
        error: Option<&str>,
    ) -> Result<String, ViewError> {
        self.render(
            "register.html",
            &context! { title => "Create an account", username, display_name, problem => error },
        )
    }

    /// The project list with pending invitations.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn index(
        &self,
        viewer: &account::Model,
        projects: &[ProjectSummary],
        invitations: &[ReceivedInvitation],
        error: Option<&str>,
    ) -> Result<String, ViewError> {
        let projects: Vec<ProjectRow> = projects.iter().map(ProjectRow::from).collect();
        let invitations = invitations
            .iter()
            .map(|i| InvitationRow {
                id: i.invitation.id,
                project: i.project.name.clone(),
                inviter: i.inviter.display_name.clone(),
                inviter_username: i.inviter.username.clone(),
                created: format_time(i.invitation.created_at),
            })
            .collect();
        self.render_for(
            "index.html",
            viewer,
            &IndexPage {
                title: "Projects",
                projects,
                invitations,
                error,
            },
        )
    }

    /// The editing workspace of one project.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn workspace(&self, data: &WorkspaceData<'_>) -> Result<String, ViewError> {
        let page = WorkspacePage::from_data(data);
        self.render_for("workspace.html", data.viewer, &page)
    }

    /// The detail page of one build.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn build(
        &self,
        viewer: &account::Model,
        detail: &BuildDetail,
        names: &Names,
    ) -> Result<String, ViewError> {
        let page = BuildPage::from_detail(detail, names);
        self.render_for("build.html", viewer, &page)
    }

    /// A project's revision history.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn revisions(
        &self,
        viewer: &account::Model,
        project: &project::Model,
        revisions: &[RevisionSummary],
        names: &Names,
        error: Option<&str>,
    ) -> Result<String, ViewError> {
        let page = RevisionsPage {
            title: format!("History of {}", project.name),
            project: ProjectRef::from(project),
            revisions: revisions
                .iter()
                .enumerate()
                .map(|(i, r)| RevisionRow {
                    id: r.revision.id,
                    number: r.revision.number,
                    message: r.revision.message.clone(),
                    created: format_time(r.revision.created_at),
                    file_count: r.file_count,
                    latest: i == 0,
                    author: name_of(names, r.revision.author_id),
                })
                .collect(),
            error,
        };
        self.render_for("revisions.html", viewer, &page)
    }

    /// The read-only content of one revision.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn revision(
        &self,
        viewer: &account::Model,
        project: &project::Model,
        revision: &revision::Model,
        files: &[(revision_file::Model, String)],
        names: &Names,
    ) -> Result<String, ViewError> {
        let page = RevisionPage {
            title: format!("Revision #{} of {}", revision.number, project.name),
            project: ProjectRef::from(project),
            id: revision.id,
            number: revision.number,
            message: revision.message.clone(),
            created: format_time(revision.created_at),
            author: name_of(names, revision.author_id),
            files: files
                .iter()
                .map(|(f, content)| RevisionFileView {
                    path: f.path.clone(),
                    sha256: f.sha256.clone(),
                    content: content.clone(),
                })
                .collect(),
        };
        self.render_for("revision.html", viewer, &page)
    }

    /// An error page.
    ///
    /// # Errors
    ///
    /// Returns a template error.
    pub fn error(&self, status: u16, title: &str, message: &str) -> Result<String, ViewError> {
        self.render(
            "error.html",
            &ErrorPage {
                title,
                status,
                message,
            },
        )
    }
}

/// Model data the workspace page needs, gathered by the controller.
pub struct WorkspaceData<'a> {
    /// The signed-in account.
    pub viewer: &'a account::Model,
    /// The viewer's role in the project.
    pub role: Role,
    /// Everyone in the project.
    pub members: &'a [Member],
    /// Pending invitations.
    pub invitations: &'a [SentInvitation],
    /// Names for build attribution.
    pub names: &'a Names,
    /// Open the Share dialog on load (after an invitation change).
    pub share_open: bool,
    /// The project.
    pub project: &'a project::Model,
    /// Its working-copy files.
    pub files: &'a [project_file::Model],
    /// The file open in the editor; its text arrives through the live room.
    pub current: Option<&'a project_file::Model>,
    /// Recent builds, newest first.
    pub builds: &'a [build::Model],
    /// The newest build with its details.
    pub latest: Option<&'a BuildDetail>,
    /// The newest successful build, for the preview.
    pub preview: Option<&'a BuildDetail>,
    /// A message to show (for example a rejected action).
    pub error: Option<&'a str>,
}

/// Formats a timestamp for display.
#[must_use]
pub fn format_time(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn format_duration(ms: Option<i64>) -> Option<String> {
    ms.map(|ms| {
        if ms < 1000 {
            format!("{ms} ms")
        } else {
            format!("{:.1} s", ms as f64 / 1000.0)
        }
    })
}

fn format_size(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Splits `sections/intro.tex` into (`Some("sections/")`, `"intro.tex"`).
fn split_path(path: &str) -> (Option<String>, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (Some(format!("{dir}/")), name.to_owned()),
        None => (None, path.to_owned()),
    }
}

fn name_of(names: &Names, id: i64) -> Option<String> {
    names.get(&id).cloned()
}

fn initial_of(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_owned())
}

#[derive(Serialize)]
struct ViewerView {
    id: i64,
    username: String,
    display_name: String,
    initial: String,
    /// Cursor and avatar colour in the live editor, stable per account.
    color: &'static str,
}

/// Colours for people's cursors: distinct, readable on white, not the brand green.
const PEOPLE_COLORS: [&str; 8] = [
    "#2563eb", "#c2410c", "#7c3aed", "#0f766e", "#be185d", "#a16207", "#4f46e5", "#b91c1c",
];

fn color_of(account_id: i64) -> &'static str {
    let index = usize::try_from(account_id.rem_euclid(8)).unwrap_or(0);
    PEOPLE_COLORS[index]
}

impl From<&account::Model> for ViewerView {
    fn from(account: &account::Model) -> Self {
        Self {
            id: account.id,
            username: account.username.clone(),
            display_name: account.display_name.clone(),
            initial: initial_of(&account.display_name),
            color: color_of(account.id),
        }
    }
}

#[derive(Serialize)]
struct InvitationRow {
    id: i64,
    project: String,
    inviter: String,
    inviter_username: String,
    created: String,
}

#[derive(Serialize)]
struct MemberRow {
    id: i64,
    username: String,
    display_name: String,
    initial: String,
    role: &'static str,
    is_owner: bool,
    is_viewer: bool,
}

#[derive(Serialize)]
struct PendingRow {
    id: i64,
    username: String,
    display_name: String,
    initial: String,
}

fn status_label(status: &str) -> &'static str {
    match BuildStatus::parse(status) {
        Some(BuildStatus::Queued) => "Queued",
        Some(BuildStatus::Running) => "Running",
        Some(BuildStatus::Succeeded) => "Succeeded",
        Some(BuildStatus::Failed) => "Failed",
        None => "Unknown",
    }
}

fn is_finished(status: &str) -> bool {
    BuildStatus::parse(status).is_some_and(BuildStatus::is_finished)
}

#[derive(Serialize)]
struct IndexPage<'a> {
    title: &'a str,
    projects: Vec<ProjectRow>,
    invitations: Vec<InvitationRow>,
    error: Option<&'a str>,
}

#[derive(Serialize)]
struct ProjectRow {
    id: i64,
    name: String,
    main_file: String,
    file_count: u64,
    updated: String,
    last_build: Option<BuildRow>,
    is_owner: bool,
    owner: String,
    member_count: usize,
}

impl From<&ProjectSummary> for ProjectRow {
    fn from(summary: &ProjectSummary) -> Self {
        Self {
            id: summary.project.id,
            name: summary.project.name.clone(),
            main_file: summary.project.main_file.clone(),
            file_count: summary.file_count,
            updated: format_time(summary.project.updated_at),
            last_build: summary.last_build.as_ref().map(BuildRow::from),
            is_owner: summary.role == Role::Owner,
            owner: summary.owner.clone(),
            member_count: summary.member_count,
        }
    }
}

#[derive(Serialize, Clone)]
struct ProjectRef {
    id: i64,
    name: String,
    main_file: String,
}

impl From<&project::Model> for ProjectRef {
    fn from(project: &project::Model) -> Self {
        Self {
            id: project.id,
            name: project.name.clone(),
            main_file: project.main_file.clone(),
        }
    }
}

#[derive(Serialize)]
struct BuildRow {
    id: i64,
    status: String,
    status_label: &'static str,
    finished: bool,
    queued: String,
    duration: Option<String>,
    summary: Option<String>,
    requested_by: Option<String>,
}

impl BuildRow {
    fn named(build: &build::Model, names: &Names) -> Self {
        Self {
            requested_by: name_of(names, build.requested_by),
            ..Self::from(build)
        }
    }
}

impl From<&build::Model> for BuildRow {
    fn from(build: &build::Model) -> Self {
        Self {
            id: build.id,
            status: build.status.clone(),
            status_label: status_label(&build.status),
            finished: is_finished(&build.status),
            queued: format_time(build.queued_at),
            duration: format_duration(build.duration_ms),
            summary: build.summary.clone(),
            requested_by: None,
        }
    }
}

#[derive(Serialize)]
struct FileRow {
    id: i64,
    path: String,
    dir: Option<String>,
    name: String,
    is_main: bool,
    /// A toolchain can build this file, so it may become the main document.
    buildable: bool,
    selected: bool,
}

#[derive(Serialize)]
struct EditorFile {
    id: i64,
    path: String,
    dir: Option<String>,
    name: String,
    version: i64,
    is_main: bool,
    /// Format name for the status bar, such as `LaTeX`.
    language: &'static str,
    /// Syntax mode of the browser editor.
    mode: &'static str,
}

#[derive(Serialize)]
struct DiagnosticView {
    severity: String,
    location: Option<String>,
    file_id: Option<i64>,
    line: Option<i64>,
    message: String,
    hint: Option<String>,
}

#[derive(Serialize)]
struct BuildPanel {
    build: BuildRow,
    revision_number: i64,
    diagnostics: Vec<DiagnosticView>,
    has_pdf: bool,
    has_log: bool,
}

#[derive(Serialize)]
struct WorkspacePage<'a> {
    title: String,
    project: ProjectRef,
    files: Vec<FileRow>,
    main_candidates: Vec<String>,
    allowed_types: String,
    current: Option<EditorFile>,
    builds: Vec<BuildRow>,
    latest: Option<BuildPanel>,
    preview: Option<BuildPanel>,
    preview_is_latest: bool,
    error: Option<&'a str>,
    is_owner: bool,
    members: Vec<MemberRow>,
    pending: Vec<PendingRow>,
    share_open: bool,
}

fn diagnostics_view(detail: &BuildDetail, files: &[project_file::Model]) -> Vec<DiagnosticView> {
    detail
        .diagnostics
        .iter()
        .map(|d| DiagnosticView {
            severity: d.severity.clone(),
            location: d.file.as_ref().map(|file| match d.line {
                Some(line) => format!("{file}:{line}"),
                None => file.clone(),
            }),
            file_id: d
                .file
                .as_ref()
                .and_then(|file| files.iter().find(|f| &f.path == file).map(|f| f.id)),
            line: d.line,
            message: d.message.clone(),
            hint: d.hint.clone(),
        })
        .collect()
}

fn build_panel(detail: &BuildDetail, files: &[project_file::Model]) -> BuildPanel {
    BuildPanel {
        build: BuildRow::from(&detail.build),
        revision_number: detail.revision.number,
        diagnostics: diagnostics_view(detail, files),
        has_pdf: detail.artifact(ArtifactKind::Pdf).is_some(),
        has_log: detail.artifact(ArtifactKind::Log).is_some(),
    }
}

impl<'a> WorkspacePage<'a> {
    fn from_data(data: &WorkspaceData<'a>) -> Self {
        let main = &data.project.main_file;
        Self {
            title: data.project.name.clone(),
            project: ProjectRef::from(data.project),
            files: data
                .files
                .iter()
                .map(|f| FileRow {
                    id: f.id,
                    path: f.path.clone(),
                    dir: split_path(&f.path).0,
                    name: split_path(&f.path).1,
                    is_main: &f.path == main,
                    buildable: toolchain::for_main(&f.path).is_some(),
                    selected: data.current.is_some_and(|c| c.id == f.id),
                })
                .collect(),
            main_candidates: data
                .files
                .iter()
                .filter(|f| toolchain::for_main(&f.path).is_some())
                .map(|f| f.path.clone())
                .collect(),
            allowed_types: toolchain::allowed_extensions()
                .map(|e| format!(".{e}"))
                .collect::<Vec<_>>()
                .join(", "),
            current: data.current.map(|f| EditorFile {
                id: f.id,
                path: f.path.clone(),
                dir: split_path(&f.path).0,
                name: split_path(&f.path).1,
                version: f.version,
                is_main: &f.path == main,
                language: toolchain::for_source(&f.path).map_or("Plain text", |t| t.name()),
                mode: toolchain::for_source(&f.path).map_or("plain", |t| t.editor_mode()),
            }),
            builds: data
                .builds
                .iter()
                .map(|b| BuildRow::named(b, data.names))
                .collect(),
            latest: data.latest.map(|d| build_panel(d, data.files)),
            preview: data.preview.map(|d| build_panel(d, data.files)),
            preview_is_latest: matches!(
                (data.latest, data.preview),
                (Some(l), Some(p)) if l.build.id == p.build.id
            ),
            error: data.error,
            is_owner: data.role == Role::Owner,
            members: data
                .members
                .iter()
                .map(|m| MemberRow {
                    id: m.account.id,
                    username: m.account.username.clone(),
                    display_name: m.account.display_name.clone(),
                    initial: initial_of(&m.account.display_name),
                    role: match m.role {
                        Role::Owner => "Owner",
                        Role::Editor => "Editor",
                    },
                    is_owner: m.role == Role::Owner,
                    is_viewer: m.account.id == data.viewer.id,
                })
                .collect(),
            pending: data
                .invitations
                .iter()
                .map(|i| PendingRow {
                    id: i.invitation.id,
                    username: i.invitee.username.clone(),
                    display_name: i.invitee.display_name.clone(),
                    initial: initial_of(&i.invitee.display_name),
                })
                .collect(),
            share_open: data.share_open,
        }
    }
}

#[derive(Serialize)]
struct ArtifactView {
    kind: String,
    size: String,
    sha256: String,
}

#[derive(Serialize)]
struct BuildPage {
    title: String,
    project: ProjectRef,
    build: BuildRow,
    main_file: String,
    revision_id: i64,
    revision_number: i64,
    revision_message: String,
    revision_author: Option<String>,
    started: Option<String>,
    finished_at: Option<String>,
    artifacts: Vec<ArtifactView>,
    diagnostics: Vec<DiagnosticView>,
    has_pdf: bool,
    has_log: bool,
}

impl BuildPage {
    fn from_detail(detail: &BuildDetail, names: &Names) -> Self {
        Self {
            title: format!("Build #{}", detail.build.id),
            project: ProjectRef::from(&detail.project),
            build: BuildRow::named(&detail.build, names),
            main_file: detail.build.main_file.clone(),
            revision_id: detail.revision.id,
            revision_number: detail.revision.number,
            revision_message: detail.revision.message.clone(),
            revision_author: name_of(names, detail.revision.author_id),
            started: detail.build.started_at.map(format_time),
            finished_at: detail.build.finished_at.map(format_time),
            artifacts: detail
                .artifacts
                .iter()
                .map(|a| ArtifactView {
                    kind: a.kind.clone(),
                    size: format_size(a.size_bytes),
                    sha256: a.sha256.clone(),
                })
                .collect(),
            diagnostics: diagnostics_view(detail, &[]),
            has_pdf: detail.artifact(ArtifactKind::Pdf).is_some(),
            has_log: detail.artifact(ArtifactKind::Log).is_some(),
        }
    }
}

#[derive(Serialize)]
struct RevisionsPage<'a> {
    title: String,
    project: ProjectRef,
    revisions: Vec<RevisionRow>,
    error: Option<&'a str>,
}

#[derive(Serialize)]
struct RevisionRow {
    id: i64,
    number: i64,
    message: String,
    created: String,
    file_count: u64,
    latest: bool,
    author: Option<String>,
}

#[derive(Serialize)]
struct RevisionPage {
    title: String,
    project: ProjectRef,
    id: i64,
    number: i64,
    message: String,
    created: String,
    author: Option<String>,
    files: Vec<RevisionFileView>,
}

#[derive(Serialize)]
struct RevisionFileView {
    path: String,
    sha256: String,
    content: String,
}

#[derive(Serialize)]
struct ErrorPage<'a> {
    title: &'a str,
    status: u16,
    message: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_compiles() {
        let mut env = Environment::new();
        for (name, source) in TEMPLATES {
            env.add_template(name, source)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    #[test]
    fn error_page_escapes_html() {
        let html = Views::new()
            .error(404, "Not found", "<script>x</script>")
            .unwrap();
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>x"));
    }

    fn person(id: i64, username: &str, display_name: &str) -> account::Model {
        account::Model {
            id,
            username: username.into(),
            display_name: display_name.into(),
            password_hash: "x".into(),
            created_at: fixed_time(),
        }
    }

    fn fixed_time() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_098_000, 0).unwrap()
    }

    fn sample_detail() -> BuildDetail {
        use crate::model::entity::{diagnostic, revision};
        let now = fixed_time();
        BuildDetail {
            build: build::Model {
                id: 7,
                project_id: 1,
                revision_id: 3,
                main_file: "main.tex".into(),
                status: "failed".into(),
                queued_at: now,
                started_at: Some(now),
                finished_at: Some(now),
                duration_ms: Some(120),
                summary: Some("LaTeX Error: File `x.sty' not found.".into()),
                requested_by: 2,
            },
            project: project::Model {
                id: 1,
                name: "Demo".into(),
                main_file: "main.tex".into(),
                created_at: now,
                updated_at: now,
            },
            revision: revision::Model {
                id: 3,
                project_id: 1,
                number: 2,
                message: "Build snapshot".into(),
                created_at: now,
                author_id: 2,
            },
            artifacts: vec![],
            diagnostics: vec![diagnostic::Model {
                id: 1,
                build_id: 7,
                severity: "error".into(),
                file: Some("sections/intro.tex".into()),
                line: Some(4),
                message: "Undefined control sequence".into(),
                hint: Some("A command is misspelled.".into()),
            }],
        }
    }

    #[test]
    fn build_page_renders_diagnostics() {
        let names = Names::from([(2, "Bob Chen".to_owned())]);
        let html = Views::new()
            .build(&person(1, "alice", "Alice"), &sample_detail(), &names)
            .unwrap();
        assert!(html.contains("Undefined control sequence"));
        assert!(html.contains("Requested by</dt><dd>Bob Chen"));
        assert!(html.contains("title=\"Signed in as alice\""));
        assert!(html.contains("intro.tex:4"), "location is rendered");
        assert!(html.contains("A command is misspelled."));
        assert!(html.contains("diag-error"));
    }

    #[test]
    fn workspace_links_diagnostics_to_the_editor_line() {
        let detail = sample_detail();
        let now = fixed_time();
        let files = vec![project_file::Model {
            id: 42,
            project_id: 1,
            path: "sections/intro.tex".into(),
            sha256: "0".repeat(64),
            version: 1,
            updated_at: now,
        }];
        let alice = person(1, "alice", "Alice");
        let members = vec![
            Member {
                account: alice.clone(),
                role: Role::Owner,
            },
            Member {
                account: person(2, "bob", "Bob Chen"),
                role: Role::Editor,
            },
        ];
        let invitations = vec![SentInvitation {
            invitation: crate::model::entity::invitation::Model {
                id: 9,
                project_id: 1,
                invitee_id: 3,
                inviter_id: 1,
                created_at: now,
            },
            invitee: person(3, "carol", "Carol"),
        }];
        let names = Names::from([(2, "Bob Chen".to_owned())]);
        let html = Views::new()
            .workspace(&WorkspaceData {
                viewer: &alice,
                role: Role::Owner,
                members: &members,
                invitations: &invitations,
                names: &names,
                share_open: true,
                project: &detail.project,
                files: &files,
                current: files.first(),
                builds: std::slice::from_ref(&detail.build),
                latest: Some(&detail),
                preview: None,
                error: None,
            })
            .unwrap();
        assert!(html.contains("Undefined control sequence"));
        assert!(
            html.contains("/projects/1?file=42&line=4"),
            "diagnostic links to the editor line"
        );
        assert!(html.contains("id=\"editor\""));
        assert!(html.contains("<span class=\"dir\">sections&#x2f;</span>intro.tex"));
        // New file and rename happen in dialogs; files carry what the context menu needs.
        assert!(html.contains("id=\"new-file-dialog\""));
        assert!(html.contains("id=\"rename-dialog\""));
        assert!(html.contains("id=\"file-menu\""));
        assert!(html.contains("data-file-id=\"42\""));
        assert!(html.contains("data-action=\"rename\""));
        assert!(html.contains("id=\"confirm-dialog\""));
        // Build history is a button in the app bar that opens a dialog, not a list in the output pane.
        assert!(html.contains("data-open-dialog=\"builds-dialog\""));
        assert!(html.contains("id=\"builds-dialog\""));
        assert!(html.contains("<a class=\"id\" href=\"/builds/7\">#7</a>"));
        assert!(!html.contains("Recent builds"));
        // Sharing: the owner sees the invite form, can remove editors and withdraw invitations.
        assert!(html.contains("id=\"share-dialog\""));
        assert!(
            html.contains("data-open-on-load"),
            "reopens after an invitation change"
        );
        assert!(html.contains("name=\"username\""));
        assert!(html.contains("members&#x2f;2&#x2f;remove") || html.contains("members/2/remove"));
        assert!(html.contains("invitations/9/revoke"));
        assert!(html.contains("@carol"));
        assert!(html.contains("Delete project"));
        assert!(html.contains("<span class=\"muted by\">Bob Chen</span>"));
        assert!(
            html.contains("<body class=\"workspace-body\">"),
            "no markup leaks into the body class"
        );
        assert!(
            html.find("id=\"new-file-dialog\"") > html.find("id=\"editor\""),
            "dialogs render inside the page content"
        );
    }

    #[test]
    fn project_list_creates_projects_in_a_dialog() {
        let html = Views::new()
            .index(&person(1, "alice", "Alice"), &[], &[], None)
            .unwrap();
        assert!(html.contains("id=\"new-project-dialog\""));
        assert!(html.contains("data-open-dialog=\"new-project-dialog\""));
        assert!(html.contains("name=\"name\""));
        assert!(
            html.contains("action=\"&#x2f;projects\"") || html.contains("action=\"/projects\"")
        );
    }

    #[test]
    fn editors_see_leave_instead_of_delete_and_no_invite_form() {
        let detail = sample_detail();
        let bob = person(2, "bob", "Bob");
        let members = vec![Member {
            account: bob.clone(),
            role: Role::Editor,
        }];
        let html = Views::new()
            .workspace(&WorkspaceData {
                viewer: &bob,
                role: Role::Editor,
                members: &members,
                invitations: &[],
                names: &Names::new(),
                share_open: false,
                project: &detail.project,
                files: &[],
                current: None,
                builds: &[],
                latest: None,
                preview: None,
                error: None,
            })
            .unwrap();
        assert!(html.contains("Leave project"));
        assert!(!html.contains("Delete project"));
        assert!(!html.contains("id=\"invite-username\""));
        assert!(!html.contains("data-open-on-load"));
    }

    #[test]
    fn auth_pages_render_their_forms_and_messages() {
        let views = Views::new();
        let login = views
            .login("/projects/3", "alice", Some("Wrong username or password."))
            .unwrap();
        assert!(login.contains("name=\"password\""));
        assert!(login.contains("Wrong username or password."));
        assert!(login.contains("value=\"&#x2f;projects&#x2f;3\""));
        assert!(
            !login.contains("Sign out"),
            "no account bar before signing in"
        );
        let register = views.register("bob", "", None).unwrap();
        assert!(register.contains("name=\"password_confirm\""));
        assert!(register.contains("value=\"bob\""));
    }

    #[test]
    fn formats_sizes_and_durations() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KiB");
        assert_eq!(format_duration(Some(250)).as_deref(), Some("250 ms"));
        assert_eq!(format_duration(Some(1500)).as_deref(), Some("1.5 s"));
    }
}
