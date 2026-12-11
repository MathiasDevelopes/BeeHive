//! The dashboard and its API: the only port BeeHive opens.
//!
//! Security
//! * bind it to 127.0.0.1 (the default in compose) or put a TLS proxy/VPN in front;
//! * one admin password (`auth.rs`); server-side sessions in an HttpOnly,
//!   SameSite=Strict cookie; 8 failures per 10 minutes per address locks login;
//! * state changes need a same-origin Origin and the X-Beehive header that only
//!   our own script sends, so another site cannot drive the API;
//! * CSP `script-src 'self'` on every page, with no exceptions: the macro's
//!   settings are part of the dashboard, not a page of their own.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::WatchStream;

use crate::account::{Account, Phase};
use crate::auth::{Auth, SESSION_TTL, SetupError};
use crate::cordial::{self, normalize_join_link};
use crate::history::{self, combine};
use crate::hub::{Hub, is_fresh};
use crate::macros::MacroKind;
use crate::natro::library;
use crate::util::{blocking, unix_now};

pub const SESSION_COOKIE: &str = "bh_session";

const CSP: &str = "default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; \
                   connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; \
                   form-action 'self'; object-src 'none'";

const PUBLIC: [&str; 5] = ["/", "/healthz", "/api/state", "/api/login", "/api/setup"];

/// Largest message the live screen relays (a full VNC frame update).
const SCREEN_MESSAGE_MAX: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct App {
    pub hub: Arc<Hub>,
    pub auth: Arc<Auth>,
    pub web_dir: PathBuf,
    pub cookie_secure: bool,
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/healthz", get(healthz))
        .route("/static/{*path}", get(static_file))
        .route("/api/state", get(state))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/hive", get(hive))
        .route("/api/stream", get(stream))
        .route("/api/roblox/check", post(check_roblox))
        .route("/api/accounts", post(add_account))
        .route("/api/accounts/{name}", delete(remove_account))
        .route("/api/history", get(hive_history))
        .route("/api/accounts/{name}/events", get(account_events))
        .route("/api/accounts/{name}/history", get(account_history))
        .route("/api/accounts/{name}/logs", get(account_logs))
        .route("/api/accounts/{name}/screenshot.jpg", get(account_screenshot))
        .route("/api/accounts/{name}/screen", get(account_screen))
        .route("/api/accounts/{name}/{action}", post(account_command))
        .route("/api/accounts/{name}/macro/settings", get(macro_settings))
        .route("/api/accounts/{name}/macro/logs", get(macro_logs))
        .route("/api/accounts/{name}/macro/{action}", post(macro_command))
        .route("/api/natro/library", get(natro_library))
        .route("/api/natro/library/{kind}", post(natro_upload))
        .route("/api/natro/library/{kind}/{name}", delete(natro_remove))
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(app.clone(), security))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(app)
}

// ---- guards ----

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn error(status: StatusCode, message: &str) -> Response {
    reply(status, json!({"ok": false, "error": message}))
}

fn ok() -> Response {
    reply(StatusCode::OK, json!({"ok": true}))
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true; // same-origin GETs and non-browser clients send none
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let origin = origin.to_str().unwrap_or("");
    !host.is_empty() && (origin == format!("http://{host}") || origin == format!("https://{host}"))
}

fn is_websocket(headers: &HeaderMap) -> bool {
    headers.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

async fn security(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let headers = request.headers();
    let public = PUBLIC.contains(&path.as_str()) || path.starts_with("/static/");
    if !public && !app.auth.valid(cookie(headers, SESSION_COOKIE)) {
        return error(StatusCode::UNAUTHORIZED, "login required");
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        if !same_origin(headers) {
            return error(StatusCode::FORBIDDEN, "cross-origin request refused");
        }
        if headers.get("X-Beehive").is_none_or(|v| v != "1") {
            // only our own script sends it
            return error(StatusCode::FORBIDDEN, "missing X-Beehive header");
        }
    }
    if is_websocket(headers) && !same_origin(headers) {
        return error(StatusCode::FORBIDDEN, "cross-origin websocket refused");
    }
    let mut response = next.run(request).await;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        let h = response.headers_mut();
        h.insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
        h.insert("Referrer-Policy", HeaderValue::from_static("no-referrer"));
        h.insert("Content-Security-Policy", HeaderValue::from_static(CSP));
        h.insert("X-Frame-Options", HeaderValue::from_static("DENY"));
        if path.starts_with("/api/") {
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
    }
    response
}

/// The JSON object in a request body, or an empty one.
fn body_object(body: &[u8]) -> Value {
    match serde_json::from_slice(body) {
        Ok(value @ Value::Object(_)) => value,
        _ => json!({}),
    }
}

fn account(app: &App, name: &str) -> Result<Arc<Account>, Response> {
    app.hub.account(name).ok_or_else(|| error(StatusCode::NOT_FOUND, "no such account"))
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not found")
}

// ---- pages, first start, login ----

async fn index(State(app): State<App>) -> Response {
    serve_file(&app.web_dir.join("index.html")).await
}

async fn static_file(State(app): State<App>, UrlPath(path): UrlPath<String>) -> Response {
    let relative = Path::new(&path);
    if relative.components().any(|c| !matches!(c, Component::Normal(_))) {
        return not_found().await;
    }
    let root = app.web_dir.join("static");
    // resolve links and check the file is still under static/, as aiohttp's follow_symlinks=False did
    let (Ok(root), Ok(file)) =
        (tokio::fs::canonicalize(&root).await, tokio::fs::canonicalize(root.join(relative)).await)
    else {
        return not_found().await;
    };
    if !file.starts_with(&root) {
        return not_found().await;
    }
    serve_file(&file).await
}

async fn serve_file(path: &Path) -> Response {
    match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        _ => return not_found().await,
    }
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, mime.essence_str().to_string())], bytes).into_response()
        }
        Err(_) => not_found().await,
    }
}

async fn healthz() -> Response {
    ok()
}

async fn state(State(app): State<App>, headers: HeaderMap) -> Response {
    let signed_in = app.auth.valid(cookie(&headers, SESSION_COOKIE));
    reply(StatusCode::OK, json!({"ok": true, "password_set": app.auth.password_set(), "signed_in": signed_in}))
}

fn signed_in_response(app: &App) -> Response {
    let mut cookie = format!(
        "{SESSION_COOKIE}={}; HttpOnly; Max-Age={}; Path=/; SameSite=Strict",
        app.auth.new_session(),
        SESSION_TTL.as_secs()
    );
    if app.cookie_secure {
        cookie += "; Secure";
    }
    let mut response = ok();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

const TOO_MANY: &str = "Too many attempts. Wait a few minutes.";

/// First start: the setup code from the log, and the password to keep.
async fn setup(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, body: Bytes) -> Response {
    let address = peer.ip().to_string();
    if app.auth.throttled(&address) {
        return error(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    }
    let body = body_object(&body);
    let code = body["code"].as_str().unwrap_or("").to_string();
    let password = body["password"].as_str().unwrap_or("").to_string();
    let auth = app.auth.clone();
    match blocking(move || auth.set_password(&code, &password)).await {
        Ok(()) => {
            app.auth.succeeded(&address);
            signed_in_response(&app)
        }
        Err(SetupError::Refused(message)) => {
            app.auth.failed(&address);
            tokio::time::sleep(Duration::from_secs(1)).await;
            error(StatusCode::FORBIDDEN, &message)
        }
        Err(SetupError::Invalid(message)) => error(StatusCode::BAD_REQUEST, &message),
    }
}

async fn login(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, body: Bytes) -> Response {
    let address = peer.ip().to_string();
    if app.auth.throttled(&address) {
        return error(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    }
    let password = body_object(&body)["password"].as_str().unwrap_or("").to_string();
    let auth = app.auth.clone();
    if !blocking(move || auth.check_password(&password)).await {
        app.auth.failed(&address);
        tokio::time::sleep(Duration::from_secs(1)).await;
        return error(StatusCode::UNAUTHORIZED, "Wrong password.");
    }
    app.auth.succeeded(&address);
    signed_in_response(&app)
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> Response {
    app.auth.end(cookie(&headers, SESSION_COOKIE));
    let mut response = ok();
    let expired = format!("{SESSION_COOKIE}=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/");
    if let Ok(value) = HeaderValue::from_str(&expired) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

// ---- the hive ----

async fn hive(State(app): State<App>) -> Response {
    let snapshot = app.hub.fresh().unwrap_or_else(|| app.hub.snapshot());
    Json(snapshot.as_ref().clone()).into_response()
}

/// Server-Sent Events: a snapshot every couple of seconds, and right after commands.
async fn stream(State(app): State<App>) -> Response {
    let snapshots = WatchStream::new(app.hub.subscribe()).filter_map(|snapshot| {
        let snapshot = snapshot.filter(|s| is_fresh(s))?;
        Some(Ok::<_, Infallible>(Event::default().event("hive").data(snapshot.to_string())))
    });
    let keep_alive = KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive");
    ([("X-Accel-Buffering", "no")], Sse::new(snapshots).keep_alive(keep_alive)).into_response()
}

async fn check_roblox(State(app): State<App>) -> Response {
    app.hub.builds.check_now();
    ok()
}

async fn add_account(State(app): State<App>, body: Bytes) -> Response {
    let body = body_object(&body);
    match app.hub.add_account(body["name"].as_str().unwrap_or("")).await {
        Ok(account) => reply(StatusCode::OK, json!({"ok": true, "name": account.name})),
        Err(message) => error(StatusCode::BAD_REQUEST, &message),
    }
}

// ---- one account ----

async fn remove_account(State(app): State<App>, UrlPath(name): UrlPath<String>) -> Response {
    if let Err(response) = account(&app, &name) {
        return response;
    }
    app.hub.remove_account(&name).await;
    ok()
}

async fn account_events(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let after = query.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    reply(StatusCode::OK, json!({"ok": true, "events": account.events.since(after, 200)}))
}

/// The window a statistics request asks for (`?range=1h|24h|7d|30d`), 24 hours by default.
fn stats_window(query: &HashMap<String, String>) -> Result<(u64, u64, u64), Response> {
    let range = query.get("range").map_or("24h", String::as_str);
    history::window(range, unix_now() as u64)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "range is 1h, 24h, 7d or 30d"))
}

/// An account's statistics over a window: its charts, its totals, and the totals of the window before.
async fn account_history(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (account, (from, to, step)) = match (account(&app, &name), stats_window(&query)) {
        (Ok(account), Ok(window)) => (account, window),
        (Err(response), _) | (_, Err(response)) => return response,
    };
    let (summary, before) = account.history.report(from, to, step).await;
    reply(StatusCode::OK, json!({"ok": true, "summary": summary, "before": before, "now": account.game_now()}))
}

/// The whole hive over a window: every account's totals, and their charts added up.
async fn hive_history(State(app): State<App>, Query(query): Query<HashMap<String, String>>) -> Response {
    let (from, to, step) = match stats_window(&query) {
        Ok(window) => window,
        Err(response) => return response,
    };
    let (mut summaries, mut befores, mut names, mut nows) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for account in app.hub.accounts() {
        let (summary, before) = account.history.report(from, to, step).await;
        summaries.push(summary);
        befores.push(before);
        names.push(account.name.clone());
        nows.push(account.game_now());
    }
    let accounts: Vec<Value> = names
        .iter()
        .zip(&summaries)
        .zip(nows)
        .map(|((name, s), now)| {
            let spark: Vec<u64> = s.points.iter().map(|p| p.gained).collect();
            json!({"name": name, "totals": s.totals, "spark": spark, "now": now})
        })
        .collect();
    let before = combine(
        &befores.into_iter().map(|totals| history::Summary { totals, ..Default::default() }).collect::<Vec<_>>(),
    )
    .totals;
    reply(StatusCode::OK, json!({"ok": true, "summary": combine(&summaries), "before": before, "accounts": accounts}))
}

async fn account_logs(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let source = query.get("source").map_or("roblox", String::as_str).to_string();
    let limit = query.get("limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(200).clamp(1, 400);
    if source == "game" {
        // the game engine's own log file, which says what a stuck loading screen waits on
        let profile = account.profile_dir.clone();
        let lines = blocking(move || cordial::game_log_tail(&profile, limit)).await;
        return reply(StatusCode::OK, json!({"ok": true, "source": source, "lines": lines}));
    }
    match account.process(&source) {
        Some(proc) => reply(StatusCode::OK, json!({"ok": true, "source": source, "lines": proc.last_lines(limit)})),
        None => {
            let mut sources: Vec<&str> = account.processes().iter().map(|(n, _)| *n).collect();
            sources.sort_unstable();
            sources.push("game");
            error(StatusCode::BAD_REQUEST, &format!("source is one of {}", sources.join(", ")))
        }
    }
}

async fn account_screenshot(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let width = query.get("w").and_then(|v| v.parse::<u32>().ok()).unwrap_or(480).clamp(120, 1280);
    match account.screenshot(width).await {
        Some(jpeg) => {
            ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], jpeg).into_response()
        }
        None => error(StatusCode::CONFLICT, "no picture right now"),
    }
}

async fn account_command(
    State(app): State<App>,
    UrlPath((name, action)): UrlPath<(String, String)>,
    body: Bytes,
) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let body = body_object(&body);
    match action.as_str() {
        "start" => account.set_enabled(true),
        "stop" => account.set_enabled(false),
        "restart" => account.restart_roblox().await,
        "sign-in" => account.request_sign_in(body["open"].as_bool().unwrap_or(true)),
        "join" => {
            let link = match body["link"].as_str().filter(|l| !l.is_empty()) {
                Some(link) => link.to_string(),
                None => format!("roblox://placeId={}", body["place_id"].as_u64().unwrap_or(0)),
            };
            match normalize_join_link(&link) {
                Ok((link, _)) => account.join(&link, "dashboard").await,
                Err(message) => return error(StatusCode::BAD_REQUEST, &message),
            }
        }
        _ => return error(StatusCode::NOT_FOUND, "no such command"),
    }
    app.hub.poke();
    ok()
}

async fn macro_command(
    State(app): State<App>,
    UrlPath((name, action)): UrlPath<(String, String)>,
    body: Bytes,
) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let body = body_object(&body);
    let timeout = Duration::from_secs(10);
    let (result, refused) = match action.as_str() {
        "start" | "stop" => {
            if action == "start" && !matches!(account.phase(), Phase::Ready | Phase::Playing) {
                return error(StatusCode::CONFLICT, "Sign in to Roblox first.");
            }
            account.set_macro(action == "start");
            (json!({"ok": true}), StatusCode::OK)
        }
        "pause" | "resume" => (account.macro_command(&action).await, StatusCode::OK),
        // which macro plays this account, and starting one over: both only while the macro is off
        "use" => {
            let Some(kind) = body["macro"].as_str().and_then(MacroKind::parse) else {
                return error(StatusCode::BAD_REQUEST, "macro is fuzzy or natro");
            };
            (done(account.use_macro(kind).await), StatusCode::CONFLICT)
        }
        "reset" => (done(account.reset_macro().await), StatusCode::CONFLICT),
        // Natro's settings are a file it reads when it starts
        "setting" if account.macro_kind() == MacroKind::Natro => {
            if account.natro.proc.want() {
                return error(
                    StatusCode::CONFLICT,
                    "Stop the macro to change Natro's settings: it reads them when it starts.",
                );
            }
            let (key, value) = (body["key"].as_str().unwrap_or("").to_string(), body["value"].clone());
            let natro = account.clone();
            (done(blocking(move || natro.natro.set(&key, &value)).await), StatusCode::BAD_REQUEST)
        }
        // one change from the Macro tab, checked by the macro's own settings store
        "setting" => {
            let args = json!({"scope": body["scope"], "key": body["key"], "value": body["value"]});
            (account.fuzzy.call("set", args, timeout).await, StatusCode::BAD_REQUEST)
        }
        "field" | "profile" if account.macro_kind() == MacroKind::Natro => {
            return error(
                StatusCode::BAD_REQUEST,
                "Natro keeps its settings in one place: change them on the Macro tab.",
            );
        }
        "field" => {
            let args = json!({"field": body["field"], "settings": body["settings"]});
            (account.fuzzy.call("set_field", args, timeout).await, StatusCode::BAD_REQUEST)
        }
        "profile" => {
            let args = json!({"name": body["name"]});
            (account.fuzzy.call("switch_profile", args, timeout).await, StatusCode::BAD_REQUEST)
        }
        _ => return error(StatusCode::NOT_FOUND, "no such command"),
    };
    app.hub.poke();
    let status = if result["ok"] == true { StatusCode::OK } else { refused };
    reply(status, result)
}

/// `{"ok": true}`, or the error the user reads.
fn done(result: Result<(), String>) -> Value {
    match result {
        Ok(()) => json!({"ok": true}),
        Err(error) => json!({"ok": false, "error": error}),
    }
}

/// Everything the Macro tab shows. Fuzzy: the profile's settings, their defaults, fields and patterns.
/// Natro: every setting in its file, and whether they can be changed now.
async fn macro_settings(State(app): State<App>, UrlPath(name): UrlPath<String>) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    if account.macro_kind() == MacroKind::Natro {
        let locked = account.natro.proc.want();
        let natro = account.clone();
        let (settings, patterns) = blocking(move || {
            let library = library::list(&natro.natro.paths.library, &natro.natro.paths.image.join("app"));
            (natro.natro.settings(), library["patterns"].clone())
        })
        .await;
        // the patterns the user uploaded, which the pattern lists offer beside Natro's own
        let body = json!({"ok": true, "macro": "natro", "settings": settings, "locked": locked, "patterns": patterns});
        return reply(StatusCode::OK, body);
    }
    macro_ask(&app, &name, "settings", Value::Null).await
}

async fn macro_logs(State(app): State<App>, UrlPath(name): UrlPath<String>) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    if account.macro_kind() == MacroKind::Natro {
        let natro = account.clone();
        let logs = blocking(move || natro.natro.log(200)).await;
        return reply(StatusCode::OK, json!({"ok": true, "logs": logs}));
    }
    macro_ask(&app, &name, "logs", json!({"limit": 200})).await
}

// ---- Natro's patterns and paths, for every account ----

/// Where uploads live, and Natro as the image carries it (for its own file names).
fn natro_dirs(app: &App) -> (PathBuf, PathBuf) {
    (app.hub.cfg.data.join("natro"), app.hub.cfg.natro_dir.join("app"))
}

async fn natro_library(State(app): State<App>) -> Response {
    let (dir, image) = natro_dirs(&app);
    let list = blocking(move || library::list(&dir, &image)).await;
    reply(StatusCode::OK, json!({"ok": true, "library": list}))
}

/// One `.ahk` file as `{"name": "MyPattern.ahk", "text": "..."}`; Natro takes it in when it next starts.
async fn natro_upload(State(app): State<App>, UrlPath(kind): UrlPath<String>, body: Bytes) -> Response {
    let Some(kind) = library::kind(&kind) else {
        return error(StatusCode::NOT_FOUND, "no such kind");
    };
    let body = body_object(&body);
    let (name, text) =
        (body["name"].as_str().unwrap_or("").to_string(), body["text"].as_str().unwrap_or("").to_string());
    let (dir, image) = natro_dirs(&app);
    match blocking(move || library::add(&dir, &image, kind, &name, &text)).await {
        Ok(name) => reply(StatusCode::OK, json!({"ok": true, "name": name})),
        Err(message) => error(StatusCode::BAD_REQUEST, &message),
    }
}

async fn natro_remove(State(app): State<App>, UrlPath((kind, name)): UrlPath<(String, String)>) -> Response {
    let Some(kind) = library::kind(&kind) else {
        return error(StatusCode::NOT_FOUND, "no such kind");
    };
    let (dir, _) = natro_dirs(&app);
    match blocking(move || library::remove(&dir, kind, &name)).await {
        Ok(()) => ok(),
        Err(message) => error(StatusCode::NOT_FOUND, &message),
    }
}

async fn macro_ask(app: &App, name: &str, cmd: &str, args: Value) -> Response {
    let account = match account(app, name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let result = account.fuzzy.call(cmd, args, Duration::from_secs(10)).await;
    let status = if result["ok"] == true { StatusCode::OK } else { StatusCode::CONFLICT };
    reply(status, result)
}

// ---- the live screen ----

/// noVNC in the browser, relayed to this account's VNC server on loopback.
///
/// Nothing from the browser is passed on but the VNC bytes themselves: cookies,
/// Authorization, Origin and Referer stop at the hub that checked them.
async fn account_screen(State(app): State<App>, UrlPath(name): UrlPath<String>, ws: WebSocketUpgrade) -> Response {
    let account = match account(&app, &name) {
        Ok(account) => account,
        Err(response) => return response,
    };
    account.vnc_attach().await;
    let failed = account.clone();
    ws.protocols(["binary"])
        .max_message_size(SCREEN_MESSAGE_MAX)
        .on_failed_upgrade(move |_| failed.vnc_detach())
        .on_upgrade(move |socket| async move {
            relay(socket, account.vnc_port).await;
            account.vnc_detach();
        })
}

async fn relay(mut socket: WebSocket, port: u16) {
    let mut vnc = match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(stream) => stream,
        Err(e) => {
            let reason = format!("unavailable: {e}").chars().take(120).collect::<String>();
            let frame = axum::extract::ws::CloseFrame { code: 1011, reason: reason.into() };
            let _ = socket.send(Message::Close(Some(frame))).await;
            return;
        }
    };
    let mut buf = vec![0u8; 64 * 1024];
    let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            from_browser = socket.recv() => match from_browser {
                Some(Ok(Message::Binary(data))) => {
                    if vnc.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break, // closed, an error, or text: noVNC only sends binary
            },
            from_vnc = vnc.read(&mut buf) => match from_vnc {
                Ok(n) if n > 0 => {
                    if socket.send(Message::Binary(Bytes::copy_from_slice(&buf[..n]))).await.is_err() {
                        break;
                    }
                }
                _ => break,
            },
            _ = heartbeat.tick() => {
                if socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

#[cfg(test)]
mod tests;
