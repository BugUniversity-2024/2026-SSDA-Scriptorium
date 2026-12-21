//! The WebSocket of a live editing room (`GET /projects/{id}/files/{file_id}/live`).
//!
//! The handler checks the session, project membership and the request's origin, joins the
//! Model's room and then only moves bytes: browser messages go to `Session::receive`, room
//! messages from other connections go back to the browser. It holds no editing logic.

use std::time::{Duration, Instant};

use actix_web::http::header;
use actix_web::{HttpRequest, HttpResponse, web};
use actix_ws::{AggregatedMessage, AggregatedMessageStream, CloseCode, CloseReason};
use tokio::sync::broadcast::error::RecvError;

use super::{Failure, Viewer, member_of, page};
use crate::app::AppState;
use crate::model::ModelError;
use crate::model::live::Session;

/// Largest accepted message; a full-document update of a 1 MiB file fits with room to spare.
const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const PING_EVERY: Duration = Duration::from_secs(20);
const DEAD_AFTER: Duration = Duration::from_secs(60);

/// Browsers send `Origin` on WebSocket handshakes; it must name this server, so a page on
/// another site cannot open a socket that carries the user's cookies. Clients without a browser
/// send no `Origin` and are judged by their session alone.
fn same_origin(req: &HttpRequest) -> bool {
    let Some(origin) = req.headers().get(header::ORIGIN) else {
        return true;
    };
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    match (origin.to_str().ok(), host) {
        (Some(origin), Some(host)) => origin
            .split_once("://")
            .is_some_and(|(_, authority)| authority == host),
        _ => false,
    }
}

pub async fn socket(
    state: web::Data<AppState>,
    viewer: Viewer,
    path: web::Path<(i64, i64)>,
    req: HttpRequest,
    body: web::Payload,
) -> Result<HttpResponse, Failure> {
    let (project_id, file_id) = path.into_inner();
    if !same_origin(&req) {
        return Err(Failure::from_model(
            &state,
            ModelError::Forbidden("Cross-site connections are not allowed.".into()),
            false,
        ));
    }
    member_of(&state, &viewer, project_id, false).await?;
    let session = page(
        &state,
        state.live.join(project_id, file_id, viewer.id()).await,
    )?;
    let (response, ws, stream) = match actix_ws::handle(&req, body) {
        Ok(parts) => parts,
        Err(error) => {
            session.leave().await;
            return Err(Failure::from_model(
                &state,
                ModelError::invalid(format!("Not a WebSocket request: {error}")),
                false,
            ));
        }
    };
    let stream = stream
        .max_frame_size(MAX_MESSAGE_BYTES)
        .aggregate_continuations()
        .max_continuation_size(MAX_MESSAGE_BYTES);
    actix_web::rt::spawn(relay(session, ws, stream));
    Ok(response)
}

fn reason(code: CloseCode, description: &str) -> Option<CloseReason> {
    Some(CloseReason {
        code,
        description: Some(description.to_owned()),
    })
}

/// Moves messages until either side ends the connection, then leaves the room.
async fn relay(
    mut session: Session,
    mut ws: actix_ws::Session,
    mut stream: AggregatedMessageStream,
) {
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut last_seen = Instant::now();
    let close = 'connection: {
        if ws
            .binary(std::mem::take(&mut session.greeting))
            .await
            .is_err()
        {
            break 'connection None;
        }
        loop {
            tokio::select! {
                message = stream.recv() => match message {
                    Some(Ok(AggregatedMessage::Binary(bytes))) => {
                        last_seen = Instant::now();
                        match session.receive(&bytes).await {
                            Ok(reply) if reply.is_empty() => {}
                            Ok(reply) => {
                                if ws.binary(reply).await.is_err() {
                                    break 'connection None;
                                }
                            }
                            Err(ModelError::NotFound(_)) => {
                                break 'connection reason(CloseCode::Normal, "file deleted");
                            }
                            Err(error) => {
                                tracing::debug!(%error, "closing a live connection");
                                break 'connection reason(CloseCode::Invalid, "malformed message");
                            }
                        }
                    }
                    Some(Ok(AggregatedMessage::Ping(bytes))) => {
                        last_seen = Instant::now();
                        if ws.pong(&bytes).await.is_err() {
                            break 'connection None;
                        }
                    }
                    Some(Ok(AggregatedMessage::Pong(_) | AggregatedMessage::Text(_))) => {
                        last_seen = Instant::now();
                    }
                    Some(Ok(AggregatedMessage::Close(_))) | None => break 'connection None,
                    Some(Err(_)) => break 'connection reason(CloseCode::Protocol, "protocol error"),
                },
                outbound = session.rx.recv() => match outbound {
                    Ok(message) if message.from == session.id => {}
                    Ok(message) => {
                        if ws.binary(message.bytes.to_vec()).await.is_err() {
                            break 'connection None;
                        }
                    }
                    // The client fell behind; it reconnects and resynchronizes from the room.
                    Err(RecvError::Lagged(_)) => break 'connection reason(CloseCode::Again, "fell behind"),
                    Err(RecvError::Closed) => break 'connection None,
                },
                () = session.cancel.cancelled() => {
                    break 'connection reason(CloseCode::Policy, "access ended");
                }
                _ = ping.tick() => {
                    if last_seen.elapsed() > DEAD_AFTER || ws.ping(b"").await.is_err() {
                        break 'connection None;
                    }
                }
            }
        }
    };
    let _ = ws.close(close).await;
    session.leave().await;
}

#[cfg(test)]
mod tests {
    use super::same_origin;
    use actix_web::test::TestRequest;

    #[test]
    fn only_same_origin_browsers_may_connect() {
        let ok = TestRequest::default()
            .insert_header(("host", "localhost:8080"))
            .insert_header(("origin", "http://localhost:8080"))
            .to_http_request();
        assert!(same_origin(&ok));
        let evil = TestRequest::default()
            .insert_header(("host", "localhost:8080"))
            .insert_header(("origin", "https://evil.example"))
            .to_http_request();
        assert!(!same_origin(&evil));
        let tool = TestRequest::default()
            .insert_header(("host", "localhost:8080"))
            .to_http_request();
        assert!(same_origin(&tool), "non-browser clients send no Origin");
    }
}
