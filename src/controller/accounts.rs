//! Sign-in, registration and sign-out.

use actix_web::{HttpRequest, HttpResponse, web};
use serde::Deserialize;

use super::{
    Failure, Reply, SESSION_COOKIE, cleared_session_cookie, html, redirect, safe_next,
    session_cookie,
};
use crate::app::AppState;
use crate::model::{ModelError, account};

#[derive(Deserialize)]
pub struct LoginQuery {
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct RegisterForm {
    username: String,
    #[serde(default)]
    display_name: String,
    password: String,
    password_confirm: String,
}

/// Already signed in? Then the sign-in and registration pages just go home.
async fn signed_in(state: &AppState, req: &HttpRequest) -> bool {
    match req.cookie(SESSION_COOKIE) {
        Some(cookie) => matches!(
            account::session_account(state.db.reader(), cookie.value(), state.clock.as_ref()).await,
            Ok(Some(_))
        ),
        None => false,
    }
}

/// Signs `account_id` in and redirects to `next`.
async fn start(state: &AppState, account_id: i64, next: &str) -> Reply {
    let token = account::start_session(state.db.writer(), account_id, state.clock.as_ref())
        .await
        .map_err(|e| Failure::from_model(state, e, false))?;
    let mut response = redirect(next);
    response
        .add_cookie(&session_cookie(token))
        .map_err(|_| Failure::from_model(state, ModelError::invalid("cookie"), false))?;
    Ok(response)
}

/// Renders a form again with the user's input and a message, keeping the status at 200 so the
/// browser shows the page.
fn form_error(state: &AppState, error: ModelError) -> Result<String, Failure> {
    match error {
        ModelError::Invalid(message) | ModelError::Conflict(message) => Ok(message),
        other => Err(Failure::from_model(state, other, false)),
    }
}

pub async fn login_form(
    state: web::Data<AppState>,
    req: HttpRequest,
    query: web::Query<LoginQuery>,
) -> Reply {
    if signed_in(&state, &req).await {
        return Ok(redirect("/"));
    }
    let next = safe_next(query.next.as_deref());
    html(&state, state.views.login(&next, "", None))
}

pub async fn login(state: web::Data<AppState>, form: web::Form<LoginForm>) -> Reply {
    let next = safe_next(form.next.as_deref());
    match account::authenticate(
        state.db.reader(),
        &state.passwords,
        &form.username,
        &form.password,
    )
    .await
    {
        Ok(account) => start(&state, account.id, &next).await,
        Err(error) => {
            let message = form_error(&state, error)?;
            html(
                &state,
                state.views.login(&next, &form.username, Some(&message)),
            )
        }
    }
}

pub async fn register_form(state: web::Data<AppState>, req: HttpRequest) -> Reply {
    if signed_in(&state, &req).await {
        return Ok(redirect("/"));
    }
    html(&state, state.views.register("", "", None))
}

pub async fn register(state: web::Data<AppState>, form: web::Form<RegisterForm>) -> Reply {
    let result = if form.password == form.password_confirm {
        account::register(
            state.db.writer(),
            &state.passwords,
            &form.username,
            &form.display_name,
            &form.password,
            state.clock.as_ref(),
        )
        .await
    } else {
        Err(ModelError::invalid("The two passwords do not match."))
    };
    match result {
        Ok(account) => start(&state, account.id, "/").await,
        Err(error) => {
            let message = form_error(&state, error)?;
            html(
                &state,
                state
                    .views
                    .register(&form.username, &form.display_name, Some(&message)),
            )
        }
    }
}

pub async fn logout(state: web::Data<AppState>, req: HttpRequest) -> Reply {
    if let Some(cookie) = req.cookie(SESSION_COOKIE)
        && let Err(error) =
            account::end_session(state.db.writer(), cookie.value(), state.clock.as_ref()).await
    {
        tracing::warn!(%error, "could not delete the session");
    }
    let mut response: HttpResponse = redirect("/login");
    response
        .add_cookie(&cleared_session_cookie())
        .map_err(|_| Failure::from_model(&state, ModelError::invalid("cookie"), false))?;
    Ok(response)
}
