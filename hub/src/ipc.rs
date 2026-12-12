//! The macro's side of the hub. Fuzzy talks to a 0600 Unix socket (hub.sock) in the
//! account's run directory; only Fuzzy gets the per-start token it must send. It asks
//! the hub to start, stop or move the game, passes on messages for the dashboard, and reports its
//! numbers for the statistics.
//! Natro asks the same through its bridge's output (`natro.rs`, `natro_lines`).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Weak};

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::task::AbortHandle;

use crate::account::Account;
use crate::cordial::normalize_join_link;
use crate::history::Report;
use crate::natro::Heard;
use crate::util::same_secret;

type Shared = Weak<Account>;

/// Listen on the account's hub.sock. The task ends when the returned handle is aborted.
pub fn serve(account: &Arc<Account>) -> std::io::Result<AbortHandle> {
    let path = account.macros.fuzzy.hub_socket.clone();
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let app = router(Arc::downgrade(account));
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::warn!("hub socket {}: {e}", path.display());
        }
    });
    Ok(task.abort_handle())
}

/// Act on what Natro's bridge says, as on Fuzzy's requests to hub.sock. Ends when the handle is aborted.
pub fn natro_lines(account: &Arc<Account>) -> Option<AbortHandle> {
    let mut lines = account.macros.natro.take_lines()?;
    let account = Arc::downgrade(account);
    let task = tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            let Some(account) = account.upgrade() else { return };
            match account.macros.natro.heard(&line) {
                Heard::Join(link) => match normalize_join_link(&link) {
                    Ok((link, _)) => account.join(&link, "macro").await,
                    Err(error) => account.events.add("roblox.join_refused", json!({"error": error})),
                },
                Heard::GameStopped => account.hold_game().await,
                Heard::Nothing => {}
            }
        }
    });
    Some(task.abort_handle())
}

pub fn router(account: Shared) -> Router {
    Router::new()
        .route("/local/client", get(client))
        .route("/local/client/join", post(join))
        .route("/local/client/start", post(start))
        .route("/local/client/stop", post(stop))
        .route("/local/event", post(event))
        .route("/local/stats", post(stats))
        .layer(middleware::from_fn_with_state(Weak::clone(&account), check_token))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(account)
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

async fn check_token(State(account): State<Shared>, request: Request, next: Next) -> Response {
    let Some(account) = account.upgrade() else {
        return reply(StatusCode::SERVICE_UNAVAILABLE, json!({"ok": false, "error": "the account is gone"}));
    };
    let sent = request.headers().get("X-Beehive-Local-Token").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !same_secret(sent, &account.ipc_token) {
        return reply(StatusCode::UNAUTHORIZED, json!({"ok": false, "error": "unauthorized"}));
    }
    next.run(request).await
}

/// The JSON object the macro sent, or an empty one.
fn object(body: &[u8]) -> Value {
    match serde_json::from_slice(body) {
        Ok(value @ Value::Object(_)) => value,
        _ => json!({}),
    }
}

fn text(body: &Value, key: &str, max: usize) -> String {
    let value = match &body[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    value.chars().take(max).collect()
}

/// Whether this account's game is running. The macro asks here: other accounts' clients run in the same container.
async fn client(State(account): State<Shared>) -> Response {
    let Some(account) = account.upgrade() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    reply(StatusCode::OK, json!({"ok": true, "running": account.roblox.running()}))
}

async fn join(State(account): State<Shared>, body: axum::body::Bytes) -> Response {
    let Some(account) = account.upgrade() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let body = object(&body);
    match normalize_join_link(&text(&body, "link", 2048)) {
        Ok((link, _)) => {
            account.join(&link, "macro").await;
            reply(StatusCode::OK, json!({"ok": true}))
        }
        Err(error) => {
            account.events.add("roblox.join_refused", json!({"error": error}));
            reply(StatusCode::BAD_REQUEST, json!({"ok": false, "error": error}))
        }
    }
}

async fn start(State(account): State<Shared>) -> Response {
    if let Some(account) = account.upgrade() {
        account.release_game();
    }
    reply(StatusCode::OK, json!({"ok": true}))
}

async fn stop(State(account): State<Shared>) -> Response {
    if let Some(account) = account.upgrade() {
        account.hold_game().await;
    }
    reply(StatusCode::OK, json!({"ok": true}))
}

async fn event(State(account): State<Shared>, body: axum::body::Bytes) -> Response {
    if let Some(account) = account.upgrade() {
        let body = object(&body);
        let kind = match text(&body, "kind", 64) {
            k if k.is_empty() => "macro.event".to_owned(),
            k => k,
        };
        account.events.add(&kind, json!({"title": text(&body, "title", 200), "text": text(&body, "text", 2000)}));
    }
    reply(StatusCode::OK, json!({"ok": true}))
}

/// The macro's numbers for the statistics, about once a minute: its session totals and the backpack.
async fn stats(State(account): State<Shared>, body: axum::body::Bytes) -> Response {
    if let Some(account) = account.upgrade() {
        account.macros.fuzzy.reported(Report::from_json(&object(&body)));
    }
    reply(StatusCode::OK, json!({"ok": true}))
}
