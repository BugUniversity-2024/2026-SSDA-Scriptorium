//! Build submission, build pages, status polling and artifact downloads.

use actix_web::http::header::{self, ContentType};
use actix_web::{HttpResponse, web};
use serde::Deserialize;

use super::{Reply, Viewer, api, html, member_of, page, redirect, redirect_or_fail};
use crate::app::AppState;
use crate::model::build::{self as builds, ArtifactKind, BuildStatus};
use crate::model::entity::build;
use crate::model::{ModelError, account, membership};

#[derive(Deserialize)]
pub struct SubmitForm {
    file: Option<i64>,
}

#[derive(Deserialize)]
pub struct PdfQuery {
    download: Option<u8>,
}

/// Loads a build the viewer may see. Builds of other people's projects do not exist for them.
async fn visible_build(
    state: &AppState,
    viewer: &Viewer,
    build_id: i64,
) -> Result<build::Model, ModelError> {
    let build = builds::get(state.db.reader(), build_id).await?;
    match membership::require(state.db.reader(), build.project_id, viewer.id()).await {
        Ok(_) => Ok(build),
        Err(ModelError::NotFound(_)) => Err(ModelError::NotFound("build")),
        Err(other) => Err(other),
    }
}

pub async fn submit(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    form: web::Form<SubmitForm>,
) -> Reply {
    let project_id = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    let back = match form.file {
        Some(file) => format!("/projects/{project_id}?file={file}"),
        None => format!("/projects/{project_id}"),
    };
    // Live edits not yet written back must be part of the frozen sources.
    page(&state, state.live.flush_project(project_id).await)?;
    match builds::submit(
        state.db.writer(),
        project_id,
        viewer.id(),
        state.clock.as_ref(),
    )
    .await
    {
        Ok(_) => {
            state.queue.notify();
            Ok(redirect(&back))
        }
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}

pub async fn show(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    let build = page(
        &state,
        visible_build(&state, &viewer, path.into_inner()).await,
    )?;
    let detail = page(&state, builds::detail(state.db.reader(), build.id).await)?;
    let names = page(
        &state,
        account::names(
            state.db.reader(),
            [detail.build.requested_by, detail.revision.author_id],
        )
        .await,
    )?;
    html(&state, state.views.build(&viewer.0, &detail, &names))
}

pub async fn status(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    let build = api(
        &state,
        visible_build(&state, &viewer, path.into_inner()).await,
    )?;
    let finished = BuildStatus::parse(&build.status).is_some_and(BuildStatus::is_finished);
    Ok(HttpResponse::Ok()
        .insert_header((header::CACHE_CONTROL, "no-store"))
        .json(serde_json::json!({ "id": build.id, "status": build.status, "finished": finished })))
}

async fn artifact_bytes(
    state: &AppState,
    build_id: i64,
    kind: ArtifactKind,
) -> Result<Vec<u8>, ModelError> {
    let artifact = builds::artifact(state.db.reader(), build_id, kind).await?;
    let path = state.artifacts.path_of(&artifact)?;
    match tokio::fs::read(&path).await {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(ModelError::NotFound("artifact file"))
        }
        Err(error) => Err(error.into()),
    }
}

pub async fn pdf(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    query: web::Query<PdfQuery>,
) -> Reply {
    let build_id = page(
        &state,
        visible_build(&state, &viewer, path.into_inner()).await,
    )?
    .id;
    let bytes = page(
        &state,
        artifact_bytes(&state, build_id, ArtifactKind::Pdf).await,
    )?;
    let disposition = if query.download.unwrap_or(0) == 1 {
        "attachment"
    } else {
        "inline"
    };
    Ok(HttpResponse::Ok()
        .insert_header((header::CONTENT_TYPE, "application/pdf"))
        .insert_header((
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename=\"scriptorium-build-{build_id}.pdf\""),
        ))
        .body(bytes))
}

pub async fn log(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    let build_id = page(
        &state,
        visible_build(&state, &viewer, path.into_inner()).await,
    )?
    .id;
    let bytes = page(
        &state,
        artifact_bytes(&state, build_id, ArtifactKind::Log).await,
    )?;
    Ok(HttpResponse::Ok()
        .content_type(ContentType::plaintext())
        .body(bytes))
}
