//! File creation, saving with optimistic concurrency, and deletion.

use actix_web::{HttpResponse, web};
use serde::Deserialize;

use super::{Reply, Viewer, api, member_of, redirect, redirect_or_fail};
use crate::app::AppState;
use crate::model::file::{self, SaveOutcome};

#[derive(Deserialize)]
pub struct NewFileForm {
    path: String,
}

#[derive(Deserialize)]
pub struct SaveRequest {
    version: i64,
    content: String,
}

pub async fn create(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    form: web::Form<NewFileForm>,
) -> Reply {
    let project_id = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    let initial =
        crate::model::toolchain::for_source(form.path.trim()).map_or("", |t| t.new_file_text());
    match file::create(
        state.db.writer(),
        &state.objects,
        project_id,
        &form.path,
        initial,
        state.clock.as_ref(),
    )
    .await
    {
        Ok(created) => Ok(redirect(&format!(
            "/projects/{project_id}?file={}",
            created.id
        ))),
        Err(error) => redirect_or_fail(&state, &format!("/projects/{project_id}"), error),
    }
}

/// JSON endpoint used by the editor: `{"version": n, "content": "..."}`.
pub async fn save(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
    body: web::Json<SaveRequest>,
) -> Reply {
    let (project_id, file_id) = path.into_inner();
    member_of(&state, &viewer, project_id, true).await?;
    let outcome = api(
        &state,
        file::save(
            state.db.writer(),
            &state.objects,
            project_id,
            file_id,
            body.version,
            &body.content,
            state.clock.as_ref(),
        )
        .await,
    )?;
    Ok(match outcome {
        SaveOutcome::Saved { version } => {
            // Live rooms of the file adopt what this writer stored.
            api(&state, state.live.refresh_project(project_id).await)?;
            HttpResponse::Ok().json(serde_json::json!({ "status": "saved", "version": version }))
        }
        SaveOutcome::Conflict {
            current_version,
            current_content,
        } => HttpResponse::Conflict().json(serde_json::json!({
            "status": "conflict",
            "current_version": current_version,
            "current_content": current_content,
        })),
    })
}

pub async fn rename(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
    form: web::Form<NewFileForm>,
) -> Reply {
    let (project_id, file_id) = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    let back = format!("/projects/{project_id}?file={file_id}");
    match file::rename(
        state.db.writer(),
        project_id,
        file_id,
        &form.path,
        state.clock.as_ref(),
    )
    .await
    {
        Ok(_) => Ok(redirect(&back)),
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}

pub async fn delete(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
) -> Reply {
    let (project_id, file_id) = path.into_inner();
    member_of(&state, &viewer, project_id, false).await?;
    match file::delete(state.db.writer(), project_id, file_id, state.clock.as_ref()).await {
        Ok(_) => {
            state.live.close_file(file_id).await;
            Ok(redirect(&format!("/projects/{project_id}")))
        }
        Err(error) => redirect_or_fail(
            &state,
            &format!("/projects/{project_id}?file={file_id}"),
            error,
        ),
    }
}
