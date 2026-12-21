//! Revision history, explicit snapshots, read-only revision view and restore.

use actix_web::web;
use serde::Deserialize;

use super::{Reply, Viewer, html, member_of, page, redirect, redirect_or_fail};
use crate::app::AppState;
use crate::model::{ModelError, account, membership, project as projects, revision as revisions};

#[derive(Deserialize)]
pub struct HistoryQuery {
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct SnapshotForm {
    #[serde(default)]
    message: String,
}

pub async fn index(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    query: web::Query<HistoryQuery>,
) -> Reply {
    let project_id = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    let project = page(&state, projects::get(state.db.reader(), project_id).await)?;
    let list = page(&state, revisions::list(state.db.reader(), project_id).await)?;
    let names = page(
        &state,
        account::names(state.db.reader(), list.iter().map(|r| r.revision.author_id)).await,
    )?;
    html(
        &state,
        state
            .views
            .revisions(&viewer.0, &project, &list, &names, query.error.as_deref()),
    )
}

pub async fn create(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    form: web::Form<SnapshotForm>,
) -> Reply {
    let project_id = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    page(&state, state.live.flush_project(project_id).await)?;
    match revisions::create(
        state.db.writer(),
        project_id,
        &form.message,
        viewer.id(),
        state.clock.as_ref(),
    )
    .await
    {
        Ok(_) => Ok(redirect(&format!("/projects/{project_id}/revisions"))),
        Err(error) => redirect_or_fail(&state, &format!("/projects/{project_id}"), error),
    }
}

pub async fn show(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    let revision = page(
        &state,
        revisions::get(state.db.reader(), path.into_inner()).await,
    )?;
    // Revisions of other people's projects do not exist for the viewer.
    match membership::require(state.db.reader(), revision.project_id, viewer.id()).await {
        Ok(_) => {}
        Err(ModelError::NotFound(_)) => {
            return Err(super::Failure::from_model(
                &state,
                ModelError::NotFound("revision"),
                false,
            ));
        }
        Err(other) => return Err(super::Failure::from_model(&state, other, false)),
    }
    let project = page(
        &state,
        projects::get(state.db.reader(), revision.project_id).await,
    )?;
    let files = page(
        &state,
        revisions::files_with_content(state.db.reader(), &state.objects, revision.id).await,
    )?;
    let names = page(
        &state,
        account::names(state.db.reader(), [revision.author_id]).await,
    )?;
    html(
        &state,
        state
            .views
            .revision(&viewer.0, &project, &revision, &files, &names),
    )
}

pub async fn restore(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
) -> Reply {
    let (project_id, revision_id) = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    page(&state, state.live.flush_project(project_id).await)?;
    match revisions::restore(
        state.db.writer(),
        project_id,
        revision_id,
        viewer.id(),
        state.clock.as_ref(),
    )
    .await
    {
        Ok(_) => {
            // Open editors switch to the restored text.
            page(&state, state.live.refresh_project(project_id).await)?;
            Ok(redirect(&format!("/projects/{project_id}")))
        }
        Err(error) => redirect_or_fail(&state, &format!("/projects/{project_id}/revisions"), error),
    }
}
