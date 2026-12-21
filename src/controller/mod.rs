//! Controller layer: HTTP request handlers.
//!
//! A handler parses the request, calls Model functions, and either renders a View or redirects.
//! Handlers hold no SQL and no business rules; Model errors are mapped to HTTP here.

mod accounts;
mod builds;
mod files;
mod live;
mod projects;
mod revisions;
mod sharing;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use actix_web::cookie::{Cookie, SameSite};
use actix_web::http::StatusCode;
use actix_web::http::header::{self, ContentType};
use actix_web::{FromRequest, HttpRequest, HttpResponse, ResponseError, web};

use crate::app::AppState;
use crate::model::entity::account;
use crate::model::{ModelError, account as accounts_model};
use crate::view::{STATIC_ASSETS, Views};

/// Name of the session cookie. Its value is the opaque token; the database keeps only its hash.
pub const SESSION_COOKIE: &str = "scriptorium_session";

/// Registers every route.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route("/", web::get().to(projects::index))
        .route("/health", web::get().to(health))
        .route("/static/{name:.*}", web::get().to(static_asset))
        .route("/login", web::get().to(accounts::login_form))
        .route("/login", web::post().to(accounts::login))
        .route("/register", web::get().to(accounts::register_form))
        .route("/register", web::post().to(accounts::register))
        .route("/logout", web::post().to(accounts::logout))
        .route(
            "/projects/{id}/invitations",
            web::post().to(sharing::invite),
        )
        .route(
            "/projects/{id}/invitations/{invitation_id}/revoke",
            web::post().to(sharing::revoke),
        )
        .route(
            "/projects/{id}/members/{account_id}/remove",
            web::post().to(sharing::remove),
        )
        .route("/projects/{id}/leave", web::post().to(sharing::leave))
        .route("/invitations/{id}/accept", web::post().to(sharing::accept))
        .route(
            "/invitations/{id}/decline",
            web::post().to(sharing::decline),
        )
        .route("/projects", web::post().to(projects::create))
        .route("/projects/{id}", web::get().to(projects::workspace))
        .route("/projects/{id}/delete", web::post().to(projects::delete))
        .route(
            "/projects/{id}/main-file",
            web::post().to(projects::set_main_file),
        )
        .route("/projects/{id}/files", web::post().to(files::create))
        .route(
            "/projects/{id}/files/{file_id}",
            web::post().to(files::save),
        )
        .route(
            "/projects/{id}/files/{file_id}/rename",
            web::post().to(files::rename),
        )
        .route(
            "/projects/{id}/files/{file_id}/delete",
            web::post().to(files::delete),
        )
        .route(
            "/projects/{id}/files/{file_id}/live",
            web::get().to(live::socket),
        )
        .route("/projects/{id}/builds", web::post().to(builds::submit))
        .route("/builds/{id}", web::get().to(builds::show))
        .route("/builds/{id}/status", web::get().to(builds::status))
        .route("/builds/{id}/pdf", web::get().to(builds::pdf))
        .route("/builds/{id}/log", web::get().to(builds::log))
        .route("/projects/{id}/revisions", web::get().to(revisions::index))
        .route(
            "/projects/{id}/revisions",
            web::post().to(revisions::create),
        )
        .route(
            "/projects/{id}/revisions/{revision_id}/restore",
            web::post().to(revisions::restore),
        )
        .route("/revisions/{id}", web::get().to(revisions::show))
        .default_service(web::to(not_found));
}

/// An error response, rendered as an HTML page or as JSON for API-style endpoints.
#[derive(Debug)]
pub struct Failure {
    status: StatusCode,
    message: String,
    json: bool,
    views: Arc<Views>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl ResponseError for Failure {
    fn status_code(&self) -> StatusCode {
        self.status
    }

    fn error_response(&self) -> HttpResponse {
        if self.json {
            return HttpResponse::build(self.status)
                .json(serde_json::json!({ "status": "error", "message": self.message }));
        }
        let title = self.status.canonical_reason().unwrap_or("Error");
        match self.views.error(self.status.as_u16(), title, &self.message) {
            Ok(html) => HttpResponse::build(self.status)
                .content_type(ContentType::html())
                .body(html),
            Err(_) => HttpResponse::build(self.status).body(self.message.clone()),
        }
    }
}

impl Failure {
    fn from_model(state: &AppState, error: ModelError, json: bool) -> Self {
        let (status, message) = match error {
            ModelError::NotFound(what) => {
                (StatusCode::NOT_FOUND, format!("The {what} does not exist."))
            }
            ModelError::Invalid(message) => (StatusCode::UNPROCESSABLE_ENTITY, message),
            ModelError::Conflict(message) => (StatusCode::CONFLICT, message),
            ModelError::Forbidden(message) => (StatusCode::FORBIDDEN, message),
            ModelError::Database(_) | ModelError::Storage(_) => {
                tracing::error!(%error, "request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on the server. Please try again.".to_owned(),
                )
            }
        };
        Self {
            status,
            message,
            json,
            views: state.views.clone(),
        }
    }

    fn view(state: &AppState, error: crate::view::ViewError) -> Self {
        tracing::error!(%error, "rendering failed");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "The page could not be rendered.".to_owned(),
            json: false,
            views: state.views.clone(),
        }
    }
}

/// Handler result.
type Reply = Result<HttpResponse, Failure>;

/// Maps a Model result for an HTML page.
fn page<T>(state: &AppState, result: Result<T, ModelError>) -> Result<T, Failure> {
    result.map_err(|e| Failure::from_model(state, e, false))
}

/// Maps a Model result for a JSON endpoint.
fn api<T>(state: &AppState, result: Result<T, ModelError>) -> Result<T, Failure> {
    result.map_err(|e| Failure::from_model(state, e, true))
}

/// Sends rendered HTML.
fn html(state: &AppState, rendered: Result<String, crate::view::ViewError>) -> Reply {
    rendered
        .map(|body| {
            HttpResponse::Ok()
                .content_type(ContentType::html())
                .body(body)
        })
        .map_err(|e| Failure::view(state, e))
}

/// Post/Redirect/Get.
fn redirect(location: &str) -> HttpResponse {
    HttpResponse::SeeOther()
        .insert_header((header::LOCATION, location))
        .finish()
}

/// Redirects back with a message shown at the top of the page. Only user-safe messages
/// (invalid input, conflicts) are carried; other failures render an error page.
fn redirect_or_fail(state: &AppState, location: &str, error: ModelError) -> Reply {
    match error {
        ModelError::Invalid(message)
        | ModelError::Conflict(message)
        | ModelError::Forbidden(message) => {
            let separator = if location.contains('?') { '&' } else { '?' };
            Ok(redirect(&format!(
                "{location}{separator}error={}",
                percent_encode(&message)
            )))
        }
        other => Err(Failure::from_model(state, other, false)),
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The signed-in account, resolved from the session cookie before the handler runs. A handler
/// that takes a `Viewer` is reachable only when signed in: page requests without a valid session
/// are redirected to the sign-in page, JSON requests get `401`.
#[derive(Debug, Clone)]
pub struct Viewer(pub account::Model);

impl Viewer {
    /// The account id.
    #[must_use]
    pub fn id(&self) -> i64 {
        self.0.id
    }
}

/// The response for a request that needs a session.
#[derive(Debug)]
pub struct SignInRequired {
    json: bool,
    next: String,
}

impl std::fmt::Display for SignInRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sign in required")
    }
}

impl ResponseError for SignInRequired {
    fn status_code(&self) -> StatusCode {
        if self.json {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::SEE_OTHER
        }
    }

    fn error_response(&self) -> HttpResponse {
        if self.json {
            return HttpResponse::Unauthorized().json(serde_json::json!({
                "status": "signed_out",
                "message": "You are signed out. Sign in again in another tab, then retry.",
            }));
        }
        let location = if self.next == "/" {
            "/login".to_owned()
        } else {
            format!("/login?next={}", percent_encode(&self.next))
        };
        redirect(&location)
    }
}

fn wants_json(req: &HttpRequest) -> bool {
    [header::ACCEPT, header::CONTENT_TYPE].iter().any(|name| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"))
    })
}

impl FromRequest for Viewer {
    type Error = actix_web::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self, Self::Error>>>>;

    fn from_request(req: &HttpRequest, _: &mut actix_web::dev::Payload) -> Self::Future {
        let state = req.app_data::<web::Data<AppState>>().cloned();
        let token = req.cookie(SESSION_COOKIE).map(|c| c.value().to_owned());
        let required = SignInRequired {
            json: wants_json(req),
            // After signing in, return to the page that was asked for; form posts go home.
            next: if req.method() == actix_web::http::Method::GET {
                req.uri()
                    .path_and_query()
                    .map_or("/", |p| p.as_str())
                    .to_owned()
            } else {
                "/".to_owned()
            },
        };
        Box::pin(async move {
            let (Some(state), Some(token)) = (state, token) else {
                return Err(required.into());
            };
            match accounts_model::session_account(state.db.reader(), &token, state.clock.as_ref())
                .await
            {
                Ok(Some(account)) => Ok(Viewer(account)),
                Ok(None) => Err(required.into()),
                Err(error) => Err(Failure::from_model(&state, error, required.json).into()),
            }
        })
    }
}

/// The session cookie: HttpOnly, SameSite=Lax (not sent on cross-site form posts), whole site.
fn session_cookie(token: String) -> Cookie<'static> {
    Cookie::build(SESSION_COOKIE, token)
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(actix_web::cookie::time::Duration::days(
            accounts_model::SESSION_DAYS,
        ))
        .finish()
}

/// A cookie that removes the session cookie.
fn cleared_session_cookie() -> Cookie<'static> {
    let mut cookie = session_cookie(String::new());
    cookie.make_removal();
    cookie
}

/// Fails with "not found" unless the viewer is a member of the project.
async fn member_of(
    state: &AppState,
    viewer: &Viewer,
    project_id: i64,
    json: bool,
) -> Result<crate::model::membership::Role, Failure> {
    crate::model::membership::require(state.db.reader(), project_id, viewer.id())
        .await
        .map_err(|e| Failure::from_model(state, e, json))
}

/// Only same-site paths are accepted as a post-sign-in destination.
fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(path) if path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') => {
            path.to_owned()
        }
        _ => "/".to_owned(),
    }
}

/// Entity tags of the embedded assets, computed once: browsers revalidate with `If-None-Match`
/// and get `304` until the binary changes.
fn asset_etags() -> &'static [String] {
    static TAGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    TAGS.get_or_init(|| {
        STATIC_ASSETS
            .iter()
            .map(|(_, _, body)| format!("\"{}\"", &crate::model::sha256_hex(body)[..20]))
            .collect()
    })
}

async fn static_asset(req: HttpRequest, name: web::Path<String>) -> HttpResponse {
    let Some(index) = STATIC_ASSETS
        .iter()
        .position(|(file, _, _)| *file == name.as_str())
    else {
        return HttpResponse::NotFound().finish();
    };
    let (_, content_type, body) = STATIC_ASSETS[index];
    let etag = &asset_etags()[index];
    let cache = if name.starts_with("fonts/") {
        "public, max-age=604800"
    } else {
        "no-cache"
    };
    let fresh = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|tag| tag.trim() == etag));
    if fresh {
        return HttpResponse::NotModified()
            .insert_header((header::ETAG, etag.as_str()))
            .insert_header((header::CACHE_CONTROL, cache))
            .finish();
    }
    HttpResponse::Ok()
        .insert_header((header::CONTENT_TYPE, content_type))
        .insert_header((header::ETAG, etag.as_str()))
        .insert_header((header::CACHE_CONTROL, cache))
        .body(body)
}

async fn health(state: web::Data<AppState>) -> HttpResponse {
    match state.db.reader().ping().await {
        Ok(()) => HttpResponse::Ok().json(serde_json::json!({ "status": "ok" })),
        Err(error) => {
            tracing::warn!(%error, "health check failed");
            HttpResponse::ServiceUnavailable().json(serde_json::json!({ "status": "unavailable" }))
        }
    }
}

async fn not_found(state: web::Data<AppState>) -> Reply {
    Err(Failure::from_model(
        &state,
        ModelError::NotFound("page"),
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::{percent_encode, safe_next};

    #[test]
    fn only_local_paths_are_followed_after_sign_in() {
        assert_eq!(safe_next(Some("/projects/3?file=2")), "/projects/3?file=2");
        assert_eq!(safe_next(Some("//evil.example")), "/");
        assert_eq!(safe_next(Some("https://evil.example")), "/");
        assert_eq!(safe_next(Some("/\\evil.example")), "/");
        assert_eq!(safe_next(None), "/");
    }

    #[test]
    fn percent_encodes_messages() {
        assert_eq!(percent_encode("a b/`x`"), "a%20b%2F%60x%60");
    }
}
