//! The macro's side of the hub. Fuzzy talks to a 0600 Unix socket (hub.sock) in the
//! account's run directory; only Fuzzy gets the per-start token it must send. It asks
//! the hub to start, stop or move the game, passes on messages for the dashboard, and reports its
//! numbers for the statistics.
//! Natro asks the same through its bridge's output (`natro.rs`, `natro_lines`).
//!
//! Both are turned into one `MacroRequest`, and `Account::on_macro` acts on it, so the two
//! macros' requests are handled alike.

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

use super::Account;
use crate::cordial::link::normalize_join_link;
use crate::history::Report;
use crate::natro::Heard;
use crate::util::same_secret;

/// What a macro asks of its account, from either side: hub.sock or Natro's bridge.
#[derive(Debug, Clone, PartialEq)]
pub enum MacroRequest {
    /// Move the game to this link, already checked by `normalize_join_link`.
    Join(String),
    /// The macro sent a link BeeHive does not open, and why.
    BadLink(String),
    /// The macro opens the game again; the hub may restart it.
    ReleaseGame,
    /// The macro closed the game and will ask for it again.
    HoldGame,
    /// A message for the dashboard's events.
    Event { kind: String, title: String, text: String },
    /// The macro's numbers for the statistics.
    Stats(Report),
    /// The macro missed something: keep a picture of the screen, with why.
    KeepScreen { title: String, text: String },
}

impl MacroRequest {
    /// A join link from a macro, checked once here.
    pub fn join(link: &str) -> MacroRequest {
        match normalize_join_link(link) {
            Ok((link, _)) => MacroRequest::Join(link),
            Err(error) => MacroRequest::BadLink(error),
        }
    }
}

impl Account {
    /// Do what the macro asked. The one place both macros' requests are acted on.
    pub async fn on_macro(&self, request: MacroRequest) {
        match request {
            MacroRequest::Join(link) => self.join(&link, "macro").await,
            MacroRequest::BadLink(error) => self.events.add("roblox.join_refused", json!({"error": error})),
            MacroRequest::ReleaseGame => self.release_game(),
            MacroRequest::HoldGame => self.hold_game().await,
            MacroRequest::Event { kind, title, text } => self.events.add(&kind, json!({"title": title, "text": text})),
            MacroRequest::Stats(report) => self.macros.fuzzy.reported(report),
            MacroRequest::KeepScreen { title, text } => self.keep_screen(&title, &text).await,
        }
    }
}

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
            let request = match account.macros.natro.heard(&line) {
                Heard::Join(link) => MacroRequest::join(&link),
                Heard::GameStopped => MacroRequest::HoldGame,
                Heard::Lost(lost) => {
                    MacroRequest::KeepScreen { title: "Natro missed its hive".into(), text: lost.text().into() }
                }
                Heard::Nothing => continue,
            };
            account.on_macro(request).await;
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

/// Hand one request to the account and answer the macro: a link BeeHive does not open is refused.
async fn hand_over(account: &Shared, request: MacroRequest) -> Response {
    let refused = match &request {
        MacroRequest::BadLink(error) => Some(error.clone()),
        _ => None,
    };
    if let Some(account) = account.upgrade() {
        account.on_macro(request).await;
    }
    match refused {
        Some(error) => reply(StatusCode::BAD_REQUEST, json!({"ok": false, "error": error})),
        None => reply(StatusCode::OK, json!({"ok": true})),
    }
}

async fn join(State(account): State<Shared>, body: axum::body::Bytes) -> Response {
    hand_over(&account, MacroRequest::join(&text(&object(&body), "link", 2048))).await
}

async fn start(State(account): State<Shared>) -> Response {
    hand_over(&account, MacroRequest::ReleaseGame).await
}

async fn stop(State(account): State<Shared>) -> Response {
    hand_over(&account, MacroRequest::HoldGame).await
}

async fn event(State(account): State<Shared>, body: axum::body::Bytes) -> Response {
    let body = object(&body);
    let kind = match text(&body, "kind", 64) {
        k if k.is_empty() => "macro.event".to_owned(),
        k => k,
    };
    let request = MacroRequest::Event { kind, title: text(&body, "title", 200), text: text(&body, "text", 2000) };
    hand_over(&account, request).await
}

/// The macro's numbers for the statistics, about once a minute: its session totals and the backpack.
async fn stats(State(account): State<Shared>, body: axum::body::Bytes) -> Response {
    hand_over(&account, MacroRequest::Stats(Report::from_json(&object(&body)))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_macros_join_link_is_checked_once_on_the_way_in() {
        let ok = MacroRequest::join("roblox://placeId=1537690962");
        assert!(matches!(ok, MacroRequest::Join(link) if link.contains("1537690962")));
        assert!(matches!(MacroRequest::join("https://example.com/"), MacroRequest::BadLink(_)));
    }
}
