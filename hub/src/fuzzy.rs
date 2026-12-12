//! The macro (Fuzzy Macro, patched for Linux) as a supervised child of one account.
//!
//! Both directions are Unix sockets in the account's 0700 run directory: the hub
//! drives the macro over macro.sock (JSON lines: status, start, settings, ...),
//! and the macro asks the hub for Roblox over hub.sock (see `ipc.rs`).
//! Fuzzy writes next to its own code, so each account runs its own copy under
//! /data that keeps the user's state across image updates.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::events::Events;
use crate::history::Report;
use crate::install::install;
use crate::procs::{Managed, read_line_capped};
use crate::state::RunState;
use crate::util::{blocking, lock};

/// The longest back-off of a crashing macro.
const MAX_BACKOFF: Duration = Duration::from_secs(120);
/// A macro that runs this long without answering its socket is taken to be stuck.
const ANSWER_WITHIN: Duration = Duration::from_secs(90);

/// Paths inside Fuzzy's tree that hold the user's state. They live in the copy
/// on /data and are never replaced when a newer image brings newer code.
const PERSISTENT: [&str; 4] = ["settings", "src/data/user", "src/models", "src/.logs"];

/// Threads each library under the macro may use (see `Macro::env`).
pub const MACRO_THREADS: u32 = 2;

/// How long a command over macro.sock may take: settings and start/stop are quick, a profile switch is not.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the status poll waits; it runs every tick, so a slow macro must not hold the tick up.
const STATUS_TIMEOUT: Duration = Duration::from_secs(3);

/// The macro's report for the statistics counts for this long; then it is taken to have stopped reporting.
const REPORT_FRESH: Duration = Duration::from_secs(180);

/// Largest reply the macro sends (its settings, with every profile's values).
const REPLY_MAX: usize = 4 * 1024 * 1024;

/// Fuzzy's run state codes.
pub fn run_state_of(code: i64) -> Option<RunState> {
    match code {
        0 => Some(RunState::Stopping),
        1 => Some(RunState::Starting),
        2 => Some(RunState::Running),
        3 => Some(RunState::Stopped),
        4 => Some(RunState::Disconnected),
        6 => Some(RunState::Paused),
        _ => None,
    }
}

pub struct FuzzyPaths {
    /// Fuzzy as the image carries it.
    pub src: PathBuf,
    /// The account's own copy, on /data.
    pub app: PathBuf,
    pub run_dir: PathBuf,
    pub xdg_runtime: PathBuf,
    pub devctl_socket: PathBuf,
    /// The account's screen capture service (`beehive-capture`).
    pub capture_socket: PathBuf,
    /// The Python that runs it.
    pub python: String,
}

pub struct Fuzzy {
    pub paths: FuzzyPaths,
    pub socket: PathBuf,
    pub hub_socket: PathBuf,
    resolution: (u32, u32),
    ipc_token: String,
    /// What the macro inherits from the hub (no BEEHIVE_ settings), with PATH.
    inherited: BTreeMap<String, String>,
    events: Arc<Events>,
    pub proc: Arc<Managed>,
    /// The last status the macro gave; refreshed by the account's loop.
    state: Mutex<Map<String, Value>>,
    /// The macro's last numbers for the statistics (over hub.sock, `ipc.rs`), and when they came.
    report: Mutex<Option<(Instant, Report)>>,
    /// One request at a time keeps the protocol one line in, one line out.
    call_lock: tokio::sync::Mutex<()>,
}

impl Fuzzy {
    pub fn new(
        paths: FuzzyPaths,
        resolution: (u32, u32),
        ipc_token: String,
        inherited: BTreeMap<String, String>,
        events: Arc<Events>,
    ) -> Fuzzy {
        Fuzzy {
            socket: paths.run_dir.join("macro.sock"),
            hub_socket: paths.run_dir.join("hub.sock"),
            paths,
            resolution,
            ipc_token,
            inherited,
            proc: Managed::build("macro", Arc::clone(&events), true, MAX_BACKOFF, None),
            events,
            state: Mutex::default(),
            report: Mutex::default(),
            call_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn state(&self) -> Map<String, Value> {
        lock(&self.state).clone()
    }

    #[cfg(test)]
    pub fn set_state(&self, state: &Value) {
        *lock(&self.state) = state.as_object().cloned().unwrap_or_default();
    }

    /// running | paused | starting | stopping | stopped, or `None` while the macro can't be asked.
    pub fn run_state(&self) -> Option<RunState> {
        let state = lock(&self.state);
        if state.get("ok").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        state.get("run_state").and_then(Value::as_i64).and_then(run_state_of)
    }

    /// What the dashboard shows of it beside the account.
    pub fn summary(&self) -> Value {
        let state = self.state();
        json!({"status": state.get("status"), "profile": state.get("profile"), "version": state.get("version")})
    }

    /// Take in the macro's numbers for the statistics, kept for the next sample.
    pub fn reported(&self, report: Report) {
        *lock(&self.report) = Some((Instant::now(), report));
    }

    /// The macro's last numbers, while they are fresh: a macro that stopped sending has none.
    pub fn report(&self) -> Option<Report> {
        lock(&self.report).clone().filter(|(at, _)| at.elapsed() < REPORT_FRESH).map(|(_, r)| r)
    }

    #[cfg(test)]
    pub fn age_report(&self, by: Duration) {
        if let Some((at, _)) = lock(&self.report).as_mut() {
            *at -= by;
        }
    }

    // ---- process ----

    pub fn env(&self) -> BTreeMap<String, String> {
        let mut env = self.inherited.clone();
        let p = &self.paths;
        let set = |env: &mut BTreeMap<String, String>, k: &str, v: String| {
            env.insert(k.to_owned(), v);
        };
        // eyes: beehive-capture reads the account's desktop; hands: Cordial's control socket
        set(&mut env, "XDG_RUNTIME_DIR", p.xdg_runtime.display().to_string());
        set(&mut env, "WAYLAND_DISPLAY", "wayland-1".into());
        set(&mut env, "BEEHIVE_DEVCTL_SOCKET", p.devctl_socket.display().to_string());
        set(&mut env, "BEEHIVE_CAPTURE_SOCKET", p.capture_socket.display().to_string());
        set(&mut env, "BEEHIVE_RESOLUTION", format!("{}x{}", self.resolution.0, self.resolution.1));
        set(&mut env, "BEEHIVE_MACRO_SOCKET", self.socket.display().to_string());
        set(&mut env, "BEEHIVE_HUB_SOCKET", self.hub_socket.display().to_string());
        set(&mut env, "BEEHIVE_LOCAL_TOKEN", self.ipc_token.clone());
        set(&mut env, "FUZZY_HEADLESS", "1".into());
        set(&mut env, "FUZZY_DISABLE_SELF_UPDATE", "1".into());
        set(&mut env, "PYTHONUNBUFFERED", "1".into());
        // The libraries under the macro (ONNX Runtime for reading text, OpenCV, NumPy's BLAS) each start a
        // thread per core. One macro then spikes to every core, and several fight each other.
        for var in
            ["OMP_NUM_THREADS", "MKL_NUM_THREADS", "NUMEXPR_NUM_THREADS", "OPENCV_FOR_THREADS_NUM", "FUZZY_OCR_THREADS"]
        {
            set(&mut env, var, MACRO_THREADS.to_string());
        }
        // The macro does no linear algebra, but OpenBLAS's idle helper threads still spin after each
        // NumPy call: about 0.6 ms of CPU per screen picture, measured. One thread has none.
        set(&mut env, "OPENBLAS_NUM_THREADS", "1".into());
        env
    }

    pub async fn start(&self) {
        if self.proc.want() {
            return;
        }
        let (src, app, events) = (self.paths.src.clone(), self.paths.app.clone(), Arc::clone(&self.events));
        if let Err(e) = blocking(move || install(&src, &app, &PERSISTENT, &events)).await {
            tracing::warn!("could not install the macro in {}: {e}", self.paths.app.display());
        }
        let python = self.paths.python.clone();
        self.proc.configure(&[python.as_str(), "main.py"], self.env(), Some(self.paths.app.join("src")));
        self.proc.start();
    }

    pub async fn stop(&self) {
        if self.proc.running() {
            self.call("stop", Value::Null, CALL_TIMEOUT).await;
        }
        self.proc.stop().await;
        lock(&self.state).clear();
    }

    /// Ask the macro how it is. Called by the account's one loop, never per request.
    pub async fn refresh(&self) {
        if !self.proc.running() {
            lock(&self.state).clear();
            return;
        }
        let result = self.call("status", Value::Null, STATUS_TIMEOUT).await;
        if result.get("ok").and_then(Value::as_bool) == Some(true) {
            *lock(&self.state) = result.as_object().cloned().unwrap_or_default();
            return;
        }
        if self.proc.started_at().is_none_or(|at| at.elapsed() > ANSWER_WITHIN) {
            // alive but not answering: its main thread is gone; a restart is the only fix
            self.events.add("macro.unresponsive", json!({"error": result.get("error")}));
            lock(&self.state).clear();
            self.proc.restart_now().await;
        }
    }

    /// start | stop | pause | resume.
    pub async fn command(&self, action: &str) -> Value {
        self.call(action, Value::Null, CALL_TIMEOUT).await
    }

    // ---- settings and log, as the Macro tab asks for them ----

    /// The profile's settings, their defaults, fields and patterns.
    pub async fn settings(&self) -> Value {
        self.call("settings", Value::Null, CALL_TIMEOUT).await
    }

    /// One change from the Macro tab, checked by the macro's own settings store.
    pub async fn set(&self, body: &Value) -> Value {
        let args = json!({"scope": body["scope"], "key": body["key"], "value": body["value"]});
        self.call("set", args, CALL_TIMEOUT).await
    }

    /// One field's settings at once.
    pub async fn set_field(&self, body: &Value) -> Value {
        self.call("set_field", json!({"field": body["field"], "settings": body["settings"]}), CALL_TIMEOUT).await
    }

    pub async fn switch_profile(&self, body: &Value) -> Value {
        self.call("switch_profile", json!({"name": body["name"]}), CALL_TIMEOUT).await
    }

    pub async fn logs(&self, limit: usize) -> Value {
        self.call("logs", json!({"limit": limit}), CALL_TIMEOUT).await
    }

    // ---- the socket ----

    /// One command over macro.sock. Always returns an object with "ok".
    pub async fn call(&self, cmd: &str, args: Value, timeout: Duration) -> Value {
        let _one_at_a_time = self.call_lock.lock().await;
        let args = if args.is_null() { json!({}) } else { args };
        let Ok(Ok(stream)) = tokio::time::timeout(timeout, UnixStream::connect(&self.socket)).await else {
            return json!({"ok": false, "error": "the macro is starting"});
        };
        let exchange = async {
            let (read, mut write) = stream.into_split();
            write.write_all(format!("{}\n", json!({"cmd": cmd, "args": args})).as_bytes()).await?;
            let mut reader = BufReader::new(read);
            let line = read_line_capped(&mut reader, REPLY_MAX).await?.unwrap_or_default();
            Ok::<_, io::Error>(serde_json::from_str::<Value>(&line))
        };
        match tokio::time::timeout(timeout, exchange).await {
            Ok(Ok(Ok(reply @ Value::Object(_)))) => reply,
            Ok(Ok(Ok(_))) => json!({"ok": false, "error": "bad reply"}),
            Ok(Ok(Err(_))) => json!({"ok": false, "error": "the macro gave an answer BeeHive could not read"}),
            Ok(Err(_)) => json!({"ok": false, "error": "the macro closed the connection"}),
            Err(_) => json!({"ok": false, "error": "the macro did not answer in time"}),
        }
    }
}
