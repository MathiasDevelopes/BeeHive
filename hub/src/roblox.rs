//! The Roblox build, kept current for every account by running beehive-fetch.
//!
//! beehive-fetch (fetch/ in this repo) is Cordial's own updater with no GUI: it
//! asks the mirror for the newest Android build, checks Roblox's signature, and
//! files it in the build store that every account's Cordial reads. One download
//! serves all accounts.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::io::BufReader;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::config::Config;
use crate::cordial;
use crate::events::Events;
use crate::procs::read_line_capped;
use crate::util::{lock, unix_now};

/// After a failed update, the next try comes this soon instead of at the configured interval.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(600);

/// What a failure kind from beehive-fetch means to someone who doesn't know the tools.
fn plain(kind: &str) -> &'static str {
    match kind {
        "network" => "Could not reach the Roblox download. Check the internet connection; BeeHive will try again.",
        "source" => "The Roblox download source answered with something unexpected. BeeHive will try again later.",
        "refused" => "A downloaded Roblox build failed its signature check and was thrown away.",
        "cancelled" => "The download was stopped.",
        _ => "No Roblox build is available right now. BeeHive will try again later.",
    }
}

/// Where the Roblox download stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Idle,
    Checking,
    Downloading,
    Verifying,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub version: Option<String>,
    pub state: DownloadState,
    /// 0-100 while downloading, when the source says the size.
    pub progress: Option<u64>,
    pub error: Option<String>,
    pub checked_at: Option<f64>,
}

/// Where the Roblox download stands; `Snapshot` is what the dashboard sees of it.
struct Download {
    state: DownloadState,
    progress: Option<u64>,
    error: Option<String>,
    checked_at: Option<f64>,
}

pub type Protected = Box<dyn Fn() -> Vec<String> + Send + Sync>;
pub type OnNewBuild = Box<dyn Fn(&str) + Send + Sync>;

pub struct Builds {
    cfg: Arc<Config>,
    events: Arc<Events>,
    /// Versions accounts are pinned to; never collected.
    protected: Protected,
    /// Called when a new build lands.
    on_new_build: OnNewBuild,
    now: Mutex<Download>,
    wake: Notify,
}

impl Builds {
    pub fn new(cfg: Arc<Config>, events: Arc<Events>, protected: Protected, on_new_build: OnNewBuild) -> Arc<Builds> {
        let now = Download { state: DownloadState::Idle, progress: None, error: None, checked_at: None };
        Arc::new(Builds { cfg, events, protected, on_new_build, now: Mutex::new(now), wake: Notify::new() })
    }

    pub fn installed(&self) -> Vec<String> {
        cordial::profile::builds(&self.cfg.builds_dir())
    }

    pub fn current(&self) -> Option<String> {
        self.installed().pop()
    }

    pub fn snapshot(&self) -> Snapshot {
        let now = lock(&self.now);
        Snapshot {
            version: self.current(),
            state: now.state,
            progress: now.progress,
            error: now.error.clone(),
            checked_at: now.checked_at,
        }
    }

    /// Keep the store up to date until the returned handle is aborted.
    pub fn start(self: &Arc<Self>) -> AbortHandle {
        let me = Arc::clone(self);
        let task = tokio::spawn(async move {
            loop {
                me.update().await;
                // back off quickly after a failure, otherwise wait the configured interval
                let wait = if lock(&me.now).state == DownloadState::Failed {
                    RETRY_AFTER_FAILURE
                } else {
                    Duration::from_secs_f64(me.cfg.update_hours * 3600.0)
                };
                let _ = tokio::time::timeout(wait, me.wake.notified()).await;
            }
        });
        task.abort_handle()
    }

    pub fn check_now(&self) {
        self.wake.notify_one();
    }

    pub async fn update(&self) {
        let before = self.current();
        self.set(|p| {
            p.state = DownloadState::Checking;
            p.progress = None;
            p.error = None;
        });
        let mut protected = (self.protected)();
        protected.sort();
        protected.dedup();
        let mut cmd = Command::new(&self.cfg.fetch_bin);
        for version in &protected {
            cmd.args(["--protect", version]);
        }
        cmd.env_clear()
            .env("XDG_DATA_HOME", self.cfg.xdg_data())
            .env("XDG_CACHE_HOME", self.cfg.xdg_cache())
            .env("HOME", self.cfg.data.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => return self.failed("unavailable", &format!("cannot run {}: {e}", self.cfg.fetch_bin)),
        };
        let mut last = None;
        if let Some(stdout) = child.stdout.take() {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(raw)) = read_line_capped(&mut reader, 64 * 1024).await {
                if let Some(line) = parse_line(&raw) {
                    self.progress(&line);
                    last = Some(line);
                }
            }
        }
        let status = child.wait().await;
        self.set(|p| p.checked_at = Some(unix_now()));
        let last = last.unwrap_or_default();
        if last.get("event").and_then(Value::as_str) == Some("done") {
            self.set(|p| {
                p.state = DownloadState::Idle;
                p.progress = None;
            });
            let version = last.get("version").and_then(Value::as_str).map(str::to_owned);
            if version != before {
                self.events.add("roblox.updated", json!({"version": version, "previous": before}));
                if let Some(version) = version {
                    (self.on_new_build)(&version);
                }
            }
        } else {
            let kind = last.get("kind").and_then(Value::as_str).unwrap_or("unavailable");
            let detail = match last.get("error").and_then(Value::as_str) {
                Some(error) => error.to_owned(),
                None => match status.ok().and_then(|s| s.code()) {
                    Some(code) => format!("exit code {code}"),
                    None => "stopped by a signal".into(),
                },
            };
            self.failed(kind, &detail);
        }
    }

    fn set(&self, change: impl FnOnce(&mut Download)) {
        change(&mut lock(&self.now));
    }

    fn progress(&self, line: &Map<String, Value>) {
        match line.get("event").and_then(Value::as_str) {
            Some("fetching") => {
                let total = line.get("total").and_then(Value::as_u64).filter(|t| *t > 0);
                let done = line.get("done").and_then(Value::as_u64).unwrap_or(0);
                self.set(|p| {
                    p.state = DownloadState::Downloading;
                    p.progress = total.map(|t| done * 100 / t);
                });
            }
            Some("verifying") => self.set(|p| {
                p.state = DownloadState::Verifying;
                p.progress = None;
            }),
            _ => {}
        }
    }

    fn failed(&self, kind: &str, detail: &str) {
        self.set(|p| {
            p.state = DownloadState::Failed;
            p.progress = None;
            p.error = Some(plain(kind).to_owned());
        });
        tracing::warn!("roblox update failed ({kind}): {detail}");
        let detail: String = detail.chars().take(300).collect();
        self.events.add("roblox.update_failed", json!({"reason": kind, "detail": detail}));
    }
}

/// One JSON object with an "event" from beehive-fetch, or `None` for anything else.
pub fn parse_line(raw: &str) -> Option<Map<String, Value>> {
    let line: Map<String, Value> = serde_json::from_str(raw).ok()?;
    line.get("event").is_some_and(Value::is_string).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn fake_fetch(dir: &Path, lines: &[Value], code: i32) {
        let script = dir.join("fetch");
        let body: Vec<String> = lines.iter().map(|l| format!("echo '{l}'")).collect();
        let args = dir.join("args");
        let text =
            format!("#!/bin/sh\necho \"$@\" > {}\necho noise\n{}\nexit {code}\n", args.display(), body.join("\n"));
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn builds(dir: &Path, protected: Vec<String>, seen: Arc<Mutex<Vec<String>>>) -> Arc<Builds> {
        let cfg = Arc::new(Config::for_tests(dir));
        let on_new: OnNewBuild = Box::new(move |v| lock(&seen).push(v.to_owned()));
        Builds::new(cfg, Arc::default(), Box::new(move || protected.clone()), on_new)
    }

    #[tokio::test]
    async fn a_new_build_is_announced() {
        let tmp = tempfile::tempdir().unwrap();
        fake_fetch(
            tmp.path(),
            &[
                json!({"event": "asking", "source": "apkpure"}),
                json!({"event": "fetching", "file": "base.apk", "done": 50, "total": 100}),
                json!({"event": "done", "version": "2.748.0.1"}),
            ],
            0,
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let b = builds(tmp.path(), vec!["2.700.0.1".into()], Arc::clone(&seen));
        b.update().await;
        assert_eq!(b.snapshot().state, DownloadState::Idle);
        assert_eq!(*lock(&seen), ["2.748.0.1"]);
        assert_eq!(fs::read_to_string(tmp.path().join("args")).unwrap().trim(), "--protect 2.700.0.1");
    }

    #[tokio::test]
    async fn a_failure_is_said_in_plain_words() {
        let tmp = tempfile::tempdir().unwrap();
        fake_fetch(tmp.path(), &[json!({"event": "failed", "kind": "network", "error": "CONNECT proxy failed"})], 1);
        let b = builds(tmp.path(), vec![], Arc::default());
        b.update().await;
        let snap = b.snapshot();
        assert_eq!(snap.state, DownloadState::Failed);
        let error = snap.error.unwrap();
        assert!(error.contains("internet connection"));
        assert!(!error.contains("CONNECT"));
    }

    #[tokio::test]
    async fn missing_fetcher() {
        let tmp = tempfile::tempdir().unwrap();
        let b = builds(tmp.path(), vec![], Arc::default());
        b.update().await;
        assert_eq!(b.snapshot().state, DownloadState::Failed);
    }

    #[test]
    fn parse_line_ignores_noise() {
        assert!(parse_line("warning: something").is_none());
        assert!(parse_line("[1, 2]").is_none());
        assert!(parse_line(r#"{"event": 3}"#).is_none());
        assert_eq!(parse_line(r#"{"event": "done"}"#).unwrap()["event"], "done");
    }
}
