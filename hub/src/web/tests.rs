//! The dashboard's auth, request guards and headers, over a real socket.

use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::config::Config;
use crate::testing::fake_socket;

const PASSWORD: &str = "correct horse battery staple";

struct Dashboard {
    addr: SocketAddr,
    app: App,
    cookie: Option<String>,
    _tmp: tempfile::TempDir,
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

impl Dashboard {
    /// A hub with one account, "main", that is not started, and its macro played by a stand-in.
    async fn new() -> Dashboard {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = Arc::new(Config::for_tests(tmp.path()));
        let hub = Hub::new(Arc::clone(&cfg));
        let main = hub.add_record("main").unwrap();
        fake_socket(&main.macros.fuzzy.socket, |line| {
            let call: Value = serde_json::from_str(line).unwrap();
            if call["cmd"] == "set" && call["args"]["key"] == "nonsense" {
                json!({"ok": false, "error": {"setting": "nonsense", "reason": "unknown setting"}}).to_string()
            } else {
                json!({"ok": true, "echo": call}).to_string()
            }
        });
        let auth = Arc::new(Auth::new(tmp.path().join("admin.hash")));
        let app = App { hub, auth, web_dir: cfg.web.clone(), cookie_secure: false };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let service = router(app.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, service).await });
        Dashboard { addr, app, cookie: None, _tmp: tmp }
    }

    fn main(&self) -> Arc<Account> {
        self.app.hub.account("main").unwrap()
    }

    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> Reply {
        let mut stream = TcpStream::connect(self.addr).await.unwrap();
        let body = body.map_or_default(|b| b.to_string());
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n", self.addr);
        if let Some(cookie) = &self.cookie {
            let _ = write!(request, "Cookie: {cookie}\r\n");
        }
        for (k, v) in headers {
            let _ = write!(request, "{k}: {v}\r\n");
        }
        let _ = write!(request, "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let raw = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        Reply { status, head: head.to_owned(), body: body.to_owned() }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], None).await
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.send("POST", path, &[("X-Beehive", "1")], Some(body)).await
    }

    async fn first_start(&mut self) {
        let code = self.app.auth.setup_code().unwrap();
        let reply = self.post("/api/setup", json!({"code": code, "password": PASSWORD})).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let cookie = reply.header("Set-Cookie").unwrap();
        self.cookie = Some(cookie.split(';').next().unwrap().to_owned());
    }
}

#[tokio::test]
async fn first_start_then_login() {
    let mut d = Dashboard::new().await;
    let state = d.get("/api/state").await.json();
    assert_eq!((state["password_set"].as_bool(), state["signed_in"].as_bool()), (Some(false), Some(false)));
    assert_eq!(d.post("/api/setup", json!({"code": "nope", "password": PASSWORD})).await.status, 403);
    d.first_start().await;
    let state = d.get("/api/state").await.json();
    assert_eq!((state["password_set"].as_bool(), state["signed_in"].as_bool()), (Some(true), Some(true)));
    assert_eq!(d.post("/api/setup", json!({"code": "x", "password": PASSWORD})).await.status, 403); // only once
    assert_eq!(d.post("/api/login", json!({"password": "wrong"})).await.status, 401);
    let reply = d.post("/api/login", json!({"password": PASSWORD})).await;
    assert_eq!(reply.status, 200);
    let cookie = reply.header("Set-Cookie").unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"), "{cookie}");
    assert!(!cookie.contains("Secure"));
    let reply = d.post("/api/logout", json!({})).await;
    assert!(reply.header("Set-Cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(d.get("/api/hive").await.status, 401); // the session is gone
}

#[tokio::test]
async fn api_needs_login() {
    let d = Dashboard::new().await;
    for path in ["/api/hive", "/api/stream", "/api/accounts/main/events", "/api/accounts/main/macro/settings"] {
        assert_eq!(d.get(path).await.status, 401, "{path}");
    }
}

#[tokio::test]
async fn state_change_needs_header_and_same_origin() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    d.main().state().phase = Phase::Ready;
    let path = "/api/accounts/main/macro/start";
    assert_eq!(d.send("POST", path, &[], Some(json!({}))).await.status, 403);
    let evil = [("X-Beehive", "1"), ("Origin", "https://evil.example")];
    assert_eq!(d.send("POST", path, &evil, Some(json!({}))).await.status, 403);
    let origin = format!("http://{}", d.addr);
    let same = [("X-Beehive", "1"), ("Origin", origin.as_str())];
    assert_eq!(d.send("POST", path, &same, Some(json!({}))).await.status, 200);
    assert!(d.main().macro_on()); // the hub opens the game, then starts the macro
}

#[tokio::test]
async fn the_macro_starts_only_once_signed_in() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    assert_eq!(d.post("/api/accounts/main/macro/start", json!({})).await.status, 409);
    assert!(!d.main().macro_on());
}

#[tokio::test]
async fn unknown_account_and_command() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    assert_eq!(d.post("/api/accounts/nobody/macro/start", json!({})).await.status, 404);
    assert_eq!(d.post("/api/accounts/main/macro/format-disk", json!({})).await.status, 404);
    assert_eq!(d.post("/api/accounts/main/format-disk", json!({})).await.status, 404);
    assert_eq!(d.get("/static/../Cargo.toml").await.status, 404);
    assert_eq!(d.get("/static/%2e%2e/index.html").await.status, 404);
}

#[tokio::test]
async fn join_links_are_checked() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    assert_eq!(d.post("/api/accounts/main/join", json!({"link": "https://evil.example"})).await.status, 400);
    assert_eq!(d.post("/api/accounts/main/join", json!({"place_id": 1_537_690_962})).await.status, 200);
    let link = || d.main().state().join_link.clone().unwrap();
    assert_eq!(link(), "roblox://experiences/start?placeId=1537690962");
    let web = "https://www.roblox.com/games/1537690962/Bee-Swarm-Simulator?privateServerLinkCode=abc123";
    assert_eq!(d.post("/api/accounts/main/join", json!({"link": web})).await.status, 200);
    assert_eq!(link(), "roblox://experiences/start?placeId=1537690962&linkCode=abc123");
}

#[tokio::test]
async fn macro_settings_go_to_the_macro_and_its_refusals_come_back() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    let body = json!({"scope": "profile", "key": "wealth_clock", "value": true});
    let reply = d.post("/api/accounts/main/macro/setting", body).await;
    assert_eq!(reply.status, 200);
    let call = &reply.json()["echo"];
    assert_eq!(call["cmd"], "set");
    assert_eq!(call["args"], json!({"scope": "profile", "key": "wealth_clock", "value": true}));
    let body = json!({"scope": "profile", "key": "nonsense", "value": 1});
    let reply = d.post("/api/accounts/main/macro/setting", body).await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json()["error"]["reason"], "unknown setting");
    assert_eq!(d.get("/api/accounts/main/macro/settings").await.json()["echo"]["cmd"], "settings");
}

#[tokio::test]
async fn an_account_switches_macro_only_while_the_macro_is_off() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    assert_eq!(d.post("/api/accounts/main/macro/use", json!({"macro": "revolution"})).await.status, 400);
    assert_eq!(d.post("/api/accounts/main/macro/use", json!({"macro": "natro"})).await.status, 200);
    assert_eq!(d.main().macro_kind(), MacroKind::Natro);
    let body = json!({"key": "FieldName1", "value": "Rose"});
    assert_eq!(d.post("/api/accounts/main/macro/setting", body).await.status, 200);
    let settings = d.get("/api/accounts/main/macro/settings").await.json();
    assert_eq!((settings["macro"].as_str(), settings["locked"].as_bool()), (Some("natro"), Some(false)));
    assert_eq!(settings["settings"]["FieldName1"], "Rose");
    let bad = json!({"key": "FieldName1", "value": "Rose\r\nHiveSlot=1"});
    assert_eq!(d.post("/api/accounts/main/macro/setting", bad).await.status, 400);
    assert_eq!(d.post("/api/accounts/main/macro/profile", json!({"name": "a"})).await.status, 400); // Fuzzy's own
    d.main().state().record.macro_on = true;
    assert_eq!(d.post("/api/accounts/main/macro/use", json!({"macro": "fuzzy"})).await.status, 409);
    assert_eq!(d.post("/api/accounts/main/macro/reset", json!({})).await.status, 409);
    d.main().state().record.macro_on = false;
    assert_eq!(d.post("/api/accounts/main/macro/reset", json!({})).await.status, 200);
    assert_eq!(d.get("/api/accounts/main/macro/settings").await.json()["settings"], json!({}));
}

#[tokio::test]
async fn natro_patterns_are_uploaded_listed_and_offered() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    let walk = json!({"name": "Zigzag.ahk", "text": "loop reps {\r\n  Walk(4)\r\n}\r\n"});
    assert_eq!(d.send("POST", "/api/natro/library/patterns", &[], Some(walk.clone())).await.status, 403);
    assert_eq!(d.post("/api/natro/library/macros", walk.clone()).await.status, 404);
    assert_eq!(d.post("/api/natro/library/patterns", walk).await.json()["name"], "Zigzag");
    let bad = json!({"name": "../x.ahk", "text": "Walk(1)"});
    assert_eq!(d.post("/api/natro/library/patterns", bad).await.status, 400);
    assert_eq!(d.get("/api/natro/library").await.json()["library"]["patterns"], json!(["Zigzag"]));

    d.post("/api/accounts/main/macro/use", json!({"macro": "natro"})).await;
    assert_eq!(d.get("/api/accounts/main/macro/settings").await.json()["patterns"], json!(["Zigzag"]));

    let gone = d.send("DELETE", "/api/natro/library/patterns/Zigzag", &[("X-Beehive", "1")], None).await;
    assert_eq!(gone.status, 200);
    assert_eq!(d.get("/api/natro/library").await.json()["library"]["patterns"], json!([]));
}

#[tokio::test]
async fn stream_pushes_snapshots() {
    let mut d = Dashboard::new().await;
    d.first_start().await;
    let mut stream = TcpStream::connect(d.addr).await.unwrap();
    let request =
        format!("GET /api/stream HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\n\r\n", d.addr, d.cookie.clone().unwrap());
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut seen = String::new();
    let mut buf = [0u8; 4096];
    while !seen.contains("event: hive") || !seen.split("event: hive").nth(1).unwrap().contains("\n\n") {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0, "the stream ended: {seen}");
        seen += &String::from_utf8_lossy(&buf[..n]);
    }
    assert!(seen.to_lowercase().contains("content-type: text/event-stream"));
    let data = seen.split("\ndata: ").nth(1).unwrap().lines().next().unwrap();
    let snapshot: Value = serde_json::from_str(data).unwrap_or_else(|e| panic!("{e}: {seen}"));
    assert_eq!(snapshot["accounts"][0]["name"], "main");
    assert_eq!(snapshot["accounts"][0]["phase"], "stopped");
}

#[tokio::test]
async fn security_headers() {
    let d = Dashboard::new().await;
    let reply = d.get("/").await;
    assert_eq!(reply.status, 200);
    let csp = reply.header("Content-Security-Policy").unwrap();
    assert!(csp.contains("script-src 'self'") && !csp.contains("unsafe-inline"));
    assert_eq!(reply.header("X-Frame-Options"), Some("DENY"));
    let script = d.get("/static/app.js").await;
    assert_eq!(script.status, 200);
    assert!(script.header("Content-Type").unwrap().contains("javascript"));
}

// ---- the Macro tab's layout, written by scripts/macro-layout.mjs from Fuzzy's pages ----

fn layout() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/static/macro/layout.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn layout_has_every_section_the_tab_shows() {
    let layout = layout();
    let ids: Vec<&str> = layout["categories"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    for wanted in ["gather", "collect", "kill", "boost", "quests", "planters", "config"] {
        assert!(ids.contains(&wanted), "{wanted}");
    }
}

#[test]
fn every_setting_in_the_layout_says_what_it_is() {
    let kinds = [
        "checkbox",
        "dropdown",
        "textbox",
        "multicheck",
        "heading",
        "button",
        "keybind",
        "color",
        "textbox_with_button",
    ];
    let layout = layout();
    let mut count = 0;
    let all = |v: &Value| v.as_array().cloned().unwrap_or_default();
    for category in all(&layout["categories"]) {
        for page in all(&category["pages"]) {
            for group in all(&page["groups"]) {
                assert!(group["title"].as_str().is_some_and(|t| !t.is_empty()));
                for setting in all(&group["settings"]) {
                    let kind = setting["kind"].as_str().unwrap();
                    assert!(kinds.contains(&kind), "{kind}");
                    if kind != "heading" {
                        assert!(setting["id"].as_str().is_some_and(|i| !i.is_empty()), "{setting}");
                        count += 1;
                    }
                    for option in all(&setting["options"]) {
                        assert!(option.get("value").is_some());
                        assert!(!option["label"].to_string().contains('<')); // markup is gone: shown as text
                    }
                }
            }
        }
    }
    assert!(count > 200);
}

#[test]
fn layout_has_the_hand_built_pages() {
    let x = &layout()["extras"];
    for key in [
        "hotbar_items",
        "hotbar_use_when",
        "hotbar_use_every",
        "planters",
        "nectars",
        "planters_manual",
        "planters_auto",
    ] {
        let value = &x[key];
        let present = match value {
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
            Value::Null | Value::Bool(false) => false,
            _ => true,
        };
        assert!(present, "{key}");
    }
}

#[test]
fn natros_layout_names_settings_natro_has_with_its_defaults() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/static/macro/natro.json");
    let layout: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let all = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut ids = std::collections::BTreeSet::new();
    for category in all(&layout["categories"]) {
        assert!(category["icon"].as_str().is_some_and(|i| i.starts_with("c-")));
        let pages = all(&category["pages"]);
        let groups = pages.iter().flat_map(|p| all(&p["groups"]));
        for setting in groups.flat_map(|g| all(&g["settings"])) {
            let id = setting["id"].as_str().unwrap();
            assert!(id.chars().all(|c| c.is_ascii_alphanumeric()), "{id}"); // a key nm_config.ini has
            assert!(ids.insert(id.to_owned()), "{id} twice");
            assert!(["checkbox", "dropdown", "textbox"].contains(&setting["kind"].as_str().unwrap()), "{id}");
            let default = &setting["default"];
            assert!(!default.is_null(), "{id} has no default");
            if setting["kind"] == "dropdown" {
                assert!(all(&setting["options"]).iter().any(|o| &o["value"] == default), "{id}: default not an option");
            }
        }
    }
    assert!(ids.contains("FieldName1") && ids.contains("HiveSlot"));
}

#[tokio::test]
async fn statistics_of_an_account_and_of_the_hive() {
    let mut d = Dashboard::new().await;
    assert_eq!(d.get("/api/history").await.status, 401);
    d.first_start().await;
    let now = unix_secs() / 60 * 60;
    for m in (0..30).rev() {
        let mut sample = d.main().sample(now - m * 60, Some(1_000 + (30 - m) * 100)).await;
        sample.state = "running".into();
        d.main().history.record(sample).await;
    }
    // the hub sampled it, so nothing was read: the stopped account's reader never started
    d.app.hub.sample_all(now + 60).await;
    assert!(!d.app.hub.reader.proc.want());
    let one = d.get("/api/accounts/main/history?range=1h").await.json();
    assert_eq!(one["summary"]["step"], 60);
    assert_eq!(one["summary"]["points"].as_array().unwrap().len(), 60);
    assert_eq!(one["summary"]["totals"]["honey_gained"], 2_900);
    assert_eq!(one["before"]["honey_gained"], 0);
    assert_eq!(one["now"]["planters"], json!([])); // what the game is up to: nothing reported yet
    let hive = d.get("/api/history?range=24h").await.json();
    assert_eq!(hive["summary"]["totals"]["honey_gained"], 2_900);
    assert_eq!(hive["accounts"][0]["name"], "main");
    assert_eq!(d.get("/api/history?range=forever").await.status, 400);
    assert_eq!(d.get("/api/accounts/nobody/history").await.status, 404);
}
