//! The macro (Fuzzy Macro, patched for Linux) as a supervised child of one account.
//!
//! Both directions are Unix sockets in the account's 0700 run directory: the hub
//! drives the macro over macro.sock (JSON lines: status, start, settings, ...),
//! and the macro asks the hub for Roblox over hub.sock (see `ipc.rs`).
//! Fuzzy writes next to its own code, so each account runs its own copy under
//! /data that keeps the user's state across image updates.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::procs::{Events, Managed, read_line_capped};
use crate::util::{blocking, lock};

/// Paths inside Fuzzy's tree that hold the user's state. They live in the copy
/// on /data and are never replaced when a newer image brings newer code.
const PERSISTENT: [&str; 4] = ["settings", "src/data/user", "src/models", "src/.logs"];

/// Threads each library under the macro may use (see `Macro::env`).
pub const MACRO_THREADS: u32 = 2;

/// Largest reply the macro sends (its settings, with every profile's values).
const REPLY_MAX: usize = 4 * 1024 * 1024;

/// Fuzzy's run states, in the words the dashboard uses.
pub fn run_state_name(code: i64) -> Option<&'static str> {
    match code {
        0 => Some("stopping"),
        1 => Some("starting"),
        2 => Some("running"),
        3 => Some("stopped"),
        4 => Some("disconnected"),
        6 => Some("paused"),
        _ => None,
    }
}

pub struct MacroPaths {
    /// Fuzzy as the image carries it.
    pub src: PathBuf,
    /// The account's own copy, on /data.
    pub app: PathBuf,
    pub run_dir: PathBuf,
    pub xdg_runtime: PathBuf,
    pub devctl_socket: PathBuf,
}

pub struct Macro {
    paths: MacroPaths,
    pub socket: PathBuf,
    pub hub_socket: PathBuf,
    pub capture_socket: PathBuf,
    resolution: (u32, u32),
    ipc_token: String,
    python: String,
    /// What the macro inherits from the hub (no BEEHIVE_ settings), with PATH.
    inherited: BTreeMap<String, String>,
    events: Arc<Events>,
    pub proc: Arc<Managed>,
    /// The last status the macro gave; refreshed by the account's loop.
    state: Mutex<Map<String, Value>>,
    /// One request at a time keeps the protocol one line in, one line out.
    call_lock: tokio::sync::Mutex<()>,
}

impl Macro {
    pub fn new(
        paths: MacroPaths,
        resolution: (u32, u32),
        ipc_token: String,
        python: String,
        inherited: BTreeMap<String, String>,
        events: Arc<Events>,
    ) -> Macro {
        Macro {
            socket: paths.run_dir.join("macro.sock"),
            hub_socket: paths.run_dir.join("hub.sock"),
            capture_socket: paths.xdg_runtime.join("capture.sock"),
            paths,
            resolution,
            ipc_token,
            python,
            inherited,
            proc: Managed::build("macro", events.clone(), true, Duration::from_secs(120), None),
            events,
            state: Mutex::default(),
            call_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn state(&self) -> Map<String, Value> {
        lock(&self.state).clone()
    }

    #[cfg(test)]
    pub fn set_state(&self, state: Value) {
        *lock(&self.state) = state.as_object().cloned().unwrap_or_default();
    }

    /// running | paused | starting | stopping | stopped, or `None` while the macro can't be asked.
    pub fn run_state(&self) -> Option<&'static str> {
        let state = lock(&self.state);
        if state.get("ok").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        state.get("run_state").and_then(Value::as_i64).and_then(run_state_name)
    }

    // ---- install ----

    /// Copy the image's Fuzzy tree to /data on first start and after an image update.
    ///
    /// Fuzzy writes next to its own code (settings, models, reports), and the
    /// image's /opt is read-only, so it runs from a copy that keeps the
    /// PERSISTENT directories across updates. Blocking.
    fn prepare_app(src: &Path, dst: &Path, events: &Events) -> io::Result<()> {
        let stamp =
            fs::read_to_string(src.join(".beehive-build")).map_or_else(|_| "dev".into(), |s| s.trim().to_string());
        let marker = dst.join(".beehive-build");
        if fs::read_to_string(&marker).is_ok_and(|s| s.trim() == stamp) {
            return Ok(());
        }
        events.add("macro.install", json!({"build": stamp}));
        fs::create_dir_all(dst)?;
        let keep: Vec<PathBuf> = PERSISTENT.iter().map(|p| dst.join(p)).collect();
        for path in PERSISTENT {
            if !dst.join(path).exists() && src.join(path).exists() {
                copy_tree(&src.join(path), &dst.join(path))?;
            }
        }
        sync_dir(src, dst, &keep)?;
        fs::write(marker, stamp)
    }

    // ---- process ----

    pub fn env(&self) -> BTreeMap<String, String> {
        let mut env = self.inherited.clone();
        let p = &self.paths;
        let set = |env: &mut BTreeMap<String, String>, k: &str, v: String| {
            env.insert(k.to_string(), v);
        };
        // eyes: beehive-capture reads the account's desktop; hands: Cordial's control socket
        set(&mut env, "XDG_RUNTIME_DIR", p.xdg_runtime.display().to_string());
        set(&mut env, "WAYLAND_DISPLAY", "wayland-1".into());
        set(&mut env, "BEEHIVE_DEVCTL_SOCKET", p.devctl_socket.display().to_string());
        set(&mut env, "BEEHIVE_CAPTURE_SOCKET", self.capture_socket.display().to_string());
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
        let (src, app, events) = (self.paths.src.clone(), self.paths.app.clone(), self.events.clone());
        if let Err(e) = blocking(move || Macro::prepare_app(&src, &app, &events)).await {
            tracing::warn!("could not install the macro in {}: {e}", self.paths.app.display());
        }
        let python = self.python.clone();
        self.proc.configure(&[python.as_str(), "main.py"], self.env(), Some(self.paths.app.join("src")));
        self.proc.start().await;
    }

    pub async fn stop(&self) {
        if self.proc.running() {
            self.call("stop", Value::Null, Duration::from_secs(10)).await;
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
        let result = self.call("status", Value::Null, Duration::from_secs(3)).await;
        if result.get("ok").and_then(Value::as_bool) == Some(true) {
            *lock(&self.state) = result.as_object().cloned().unwrap_or_default();
            return;
        }
        if self.proc.started_at().is_none_or(|at| at.elapsed() > Duration::from_secs(90)) {
            // alive but not answering: its main thread is gone; a restart is the only fix
            self.events.add("macro.unresponsive", json!({"error": result.get("error")}));
            lock(&self.state).clear();
            self.proc.restart_now().await;
        }
    }

    // ---- the socket ----

    /// One command over macro.sock. Always returns an object with "ok".
    pub async fn call(&self, cmd: &str, args: Value, timeout: Duration) -> Value {
        let _one_at_a_time = self.call_lock.lock().await;
        let args = if args.is_null() { json!({}) } else { args };
        let stream = match tokio::time::timeout(timeout, UnixStream::connect(&self.socket)).await {
            Ok(Ok(stream)) => stream,
            _ => return json!({"ok": false, "error": "the macro is starting"}),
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

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let _ = fs::remove_file(&to);
            std::os::unix::fs::symlink(fs::read_link(&from)?, &to)?;
        } else if kind.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Make `dst` a copy of `src`, except the paths in `keep`, which stay as they are.
fn sync_dir(src: &Path, dst: &Path, keep: &[PathBuf]) -> io::Result<()> {
    if keep.iter().any(|k| k == dst) {
        return Ok(());
    }
    if keep.iter().any(|k| k.starts_with(dst)) {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let target = dst.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                sync_dir(&entry.path(), &target, keep)?;
            } else {
                fs::copy(entry.path(), target)?;
            }
        }
        return Ok(());
    }
    if dst.is_dir() {
        fs::remove_dir_all(dst)?;
    }
    copy_tree(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_replaces_code_and_keeps_the_users_state() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        for (path, text) in
            [("main.py", "v1"), ("src/main.py", "v1"), ("settings/profile.txt", "default"), (".beehive-build", "one")]
        {
            fs::create_dir_all(src.join(path).parent().unwrap()).unwrap();
            fs::write(src.join(path), text).unwrap();
        }
        let events = Events::default();
        Macro::prepare_app(&src, &dst, &events).unwrap();
        assert_eq!(fs::read_to_string(dst.join("src/main.py")).unwrap(), "v1");
        fs::write(dst.join("settings/profile.txt"), "mine").unwrap();
        fs::write(dst.join("src/old.py"), "stale").unwrap();
        fs::write(src.join("src/main.py"), "v2").unwrap();
        fs::write(src.join(".beehive-build"), "two").unwrap();
        Macro::prepare_app(&src, &dst, &events).unwrap();
        assert_eq!(fs::read_to_string(dst.join("src/main.py")).unwrap(), "v2");
        assert_eq!(fs::read_to_string(dst.join("settings/profile.txt")).unwrap(), "mine");
        assert_eq!(events.kinds(), ["macro.install", "macro.install"]);
    }
}
