//! Inviting people to a project, answering invitations, and managing members.

use actix_web::web;
use serde::Deserialize;

use super::{Reply, Viewer, redirect, redirect_or_fail};
use crate::app::AppState;
use crate::model::membership;

#[derive(Deserialize)]
pub struct InviteForm {
    username: String,
}

/// The workspace with the Share dialog open again.
fn share_page(project_id: i64) -> String {
    format!("/projects/{project_id}?share=1")
}

pub async fn invite(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<i64>,
    form: web::Form<InviteForm>,
) -> Reply {
    let project_id = path.into_inner();
    let back = share_page(project_id);
    match membership::invite(
        state.db.writer(),
        project_id,
        viewer.id(),
        &form.username,
        state.clock.as_ref(),
    )
    .await
    {
        Ok(_) => Ok(redirect(&back)),
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}

pub async fn revoke(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
) -> Reply {
    let (project_id, invitation_id) = path.into_inner();
    let back = share_page(project_id);
    match membership::revoke(state.db.writer(), project_id, invitation_id, viewer.id()).await {
        Ok(()) => Ok(redirect(&back)),
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}

pub async fn remove(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
) -> Reply {
    let (project_id, account_id) = path.into_inner();
    let back = share_page(project_id);
    match membership::remove(state.db.writer(), project_id, viewer.id(), account_id).await {
        Ok(()) => {
            state.live.kick(project_id, account_id).await;
            Ok(redirect(&back))
        }
        Err(error) => redirect_or_fail(&state, &back, error),
    }
}

pub async fn leave(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    let project_id = path.into_inner();
    match membership::leave(state.db.writer(), project_id, viewer.id()).await {
        Ok(()) => {
            state.live.kick(project_id, viewer.id()).await;
            Ok(redirect("/"))
        }
        Err(error) => redirect_or_fail(&state, &share_page(project_id), error),
    }
}

pub async fn accept(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    match membership::accept(
        state.db.writer(),
        path.into_inner(),
        viewer.id(),
        state.clock.as_ref(),
    )
    .await
    {
        Ok(project_id) => Ok(redirect(&format!("/projects/{project_id}"))),
        Err(error) => redirect_or_fail(&state, "/", error),
    }
}

pub async fn decline(state: web::Data<AppState>, viewer: Viewer, path: web::Path<i64>) -> Reply {
    match membership::decline(state.db.writer(), path.into_inner(), viewer.id()).await {
        Ok(()) => Ok(redirect("/")),
        Err(error) => redirect_or_fail(&state, "/", error),
    }
}
