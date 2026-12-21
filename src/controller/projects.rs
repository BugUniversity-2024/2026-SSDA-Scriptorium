//! Project list, creation, workspace page, main-file choice and deletion.

use actix_web::web;
use serde::Deserialize;

use std::collections::HashMap;

use super::{Reply, Viewer, html, page, redirect, redirect_or_fail};
use crate::app::AppState;
use crate::model::build::{BuildDetail, BuildStatus};
use crate::model::entity::{build, project, project_file};
use crate::model::membership::{self, Member, Role, SentInvitation};
use crate::model::{ModelError, account, build as builds, file, project as projects};
use crate::view::WorkspaceData;

const RECENT_BUILDS: u64 = 8;

#[derive(Deserialize)]
pub struct ErrorQuery {
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct NameForm {
    name: String,
}

#[derive(Deserialize)]
pub struct WorkspaceQuery {
    file: Option<i64>,
    error: Option<String>,
    share: Option<u8>,
}

#[derive(Deserialize)]
pub struct PathForm {
    path: String,
}

pub async fn index(
    state: web::Data<AppState>,
    viewer: Viewer,
    query: web::Query<ErrorQuery>,
) -> Reply {
    let (list, invitations) = page(
        &state,
        aster_forge_db::transaction::with_read_snapshot(state.db.reader(), async |snapshot| {
            let list = projects::list(snapshot, viewer.id()).await?;
            let invitations = membership::received_invitations(snapshot, viewer.id()).await?;
            Ok::<_, ModelError>((list, invitations))
        })
        .await,
    )?;
    html(
        &state,
        state
            .views
            .index(&viewer.0, &list, &invitations, query.error.as_deref()),
    )
}

pub async fn create(
    state: web::Data<AppState>,
    viewer: Viewer,
    form: web::Form<NameForm>,
) -> Reply {
    match projects::create(
        state.db.writer(),
        &state.objects,
        &form.name,
        viewer.id(),
        state.clock.as_ref(),
    )
    .await
    {
        Ok(project) => Ok(redirect(&format!("/projects/{}", project.id))),
        Err(error) => redirect_or_fail(&state, "/", error),
    }
}

/// Everything the workspace shows, read from one consistent snapshot.
struct Workspace {
    role: Role,
    project: project::Model,
    files: Vec<project_file::Model>,
    builds: Vec<build::Model>,
    latest: Option<BuildDetail>,
    preview: Option<BuildDetail>,
    members: Vec<Member>,
    invitations: Vec<SentInvitation>,
    names: HashMap<i64, String>,
}

async fn load_workspace(
    state: &AppState,
    project_id: i64,
    viewer_id: i64,
) -> Result<Workspace, ModelError> {
    aster_forge_db::transaction::with_read_snapshot(state.db.reader(), async |snapshot| {
        let role = membership::require(snapshot, project_id, viewer_id).await?;
        let project = projects::get(snapshot, project_id).await?;
        let files = file::list(snapshot, project_id).await?;
        let builds = builds::list_for_project(snapshot, project_id, RECENT_BUILDS).await?;
        let latest = match builds.first() {
            Some(b) => Some(builds::detail(snapshot, b.id).await?),
            None => None,
        };
        let succeeded = builds
            .iter()
            .find(|b| BuildStatus::parse(&b.status) == Some(BuildStatus::Succeeded));
        let preview = match (succeeded, &latest) {
            (Some(b), Some(l)) if l.build.id == b.id => Some(l.clone()),
            (Some(b), _) => Some(builds::detail(snapshot, b.id).await?),
            (None, _) => None,
        };
        let members = membership::members(snapshot, project_id).await?;
        let invitations = membership::sent_invitations(snapshot, project_id).await?;
        let names = account::names(snapshot, builds.iter().map(|b| b.requested_by)).await?;
        Ok::<_, ModelError>(Workspace {
            role,
            project,
            files,
            builds,
            latest,
            preview,
            members,
            invitations,
            names,
        })
    })
    .await
}

pub async fn workspace(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    query: web::Query<WorkspaceQuery>,
) -> Reply {
    let data = page(
        &state,
        load_workspace(&state, path.into_inner(), viewer.id()).await,
    )?;
    let current = query
        .file
        .and_then(|id| data.files.iter().find(|f| f.id == id))
        .or_else(|| data.files.iter().find(|f| f.path == data.project.main_file))
        .or_else(|| data.files.first());
    html(
        &state,
        state.views.workspace(&WorkspaceData {
            viewer: &viewer.0,
            role: data.role,
            members: &data.members,
            invitations: &data.invitations,
            names: &data.names,
            share_open: query.share == Some(1),
            project: &data.project,
            files: &data.files,
            current,
            builds: &data.builds,
            latest: data.latest.as_ref(),
            preview: data.preview.as_ref(),
            error: query.error.as_deref(),
        }),
    )
}

pub async fn set_main_file(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    form: web::Form<PathForm>,
) -> Reply {
    let project_id = path.into_inner();
    let back = format!("/projects/{project_id}");
    page(
        &state,
        membership::require(state.db.reader(), project_id, viewer.id()).await,
    )?;
    match projects::set_main_file(
        state.db.writer(),
        project_id,
        &form.path,
        state.clock.as_ref(),
    )
    .await
    {
        Ok(_) => Ok(redirect(&back)),
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}

pub async fn delete(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    let project_id = path.into_inner();
    let back = format!("/projects/{project_id}");
    if let Err(error) = membership::require_owner(
        state.db.reader(),
        project_id,
        viewer.id(),
        "delete the project",
    )
    .await
    {
        return redirect_or_fail(&state, &back, error);
    }
    let file_ids: Vec<i64> = page(&state, file::list(state.db.reader(), project_id).await)?
        .iter()
        .map(|f| f.id)
        .collect();
    match projects::delete(state.db.writer(), project_id).await {
        Ok(_) => {
            state.live.close_project(project_id, &file_ids).await;
            if let Err(error) = state.artifacts.remove_project(project_id).await {
                tracing::warn!(%error, project_id, "could not remove artifact files");
            }
            Ok(redirect("/"))
        }
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}
