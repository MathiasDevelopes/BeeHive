//! Is a newer BeeHive image published? The container cannot update itself (it has no Docker
//! socket, on purpose), so the dashboard says so and shows the command.
//!
//! beehive-fetch asks GitHub which commit `latest` was built from and how far that is ahead of
//! the commit this image was built from (`release.rs` in fetch/).

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::process::Command;
use tokio::task::AbortHandle;

use crate::config::{Config, is_commit};
use crate::roblox::parse_line;
use crate::util::lock;

/// A new image a few hours late is fine, and GitHub allows 60 unsigned requests an hour.
const CHECK_EVERY: Duration = Duration::from_hours(6);
const CHECK_TIMEOUT: Duration = Duration::from_secs(90);

/// What the dashboard needs to show the banner.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Newer {
    /// The commit `latest` was built from: the banner's "Later" hides it until the next one.
    pub latest: String,
    /// Commits since this image's.
    pub behind: u64,
    /// GitHub's page of those changes.
    pub changes: String,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    /// What to pull.
    pub image: String,
    pub newer: Option<Newer>,
}

pub struct Release {
    cfg: Arc<Config>,
    newer: Mutex<Option<Newer>>,
}

impl Release {
    pub fn new(cfg: Arc<Config>) -> Arc<Release> {
        Arc::new(Release { cfg, newer: Mutex::new(None) })
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot { image: image(&self.cfg.repository), newer: lock(&self.newer).clone() }
    }

    /// Check now and every few hours, unless this is a local build or the check is off, until the
    /// returned handle is aborted.
    pub fn start(self: &Arc<Self>) -> Option<AbortHandle> {
        if !self.cfg.version_check || self.cfg.revision.is_none() {
            return None;
        }
        let me = Arc::clone(self);
        let task = tokio::spawn(async move {
            loop {
                me.check().await;
                tokio::time::sleep(CHECK_EVERY).await;
            }
        });
        Some(task.abort_handle())
    }

    pub async fn check(&self) {
        let Some(revision) = self.cfg.revision.as_deref() else { return };
        let mut cmd = Command::new(&self.cfg.fetch_bin);
        cmd.args(["beehive-release", &self.cfg.repository, revision])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = match tokio::time::timeout(CHECK_TIMEOUT, cmd.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(e)) => return tracing::warn!("cannot run {}: {e}", self.cfg.fetch_bin),
            Err(_) => return tracing::warn!("looking for a new BeeHive took too long"),
        };
        let answer = String::from_utf8_lossy(&output.stdout);
        match newer(&self.cfg.repository, revision, answer.lines().last().unwrap_or_default()) {
            Ok(newer) => {
                if let Some(n) = &newer
                    && lock(&self.newer).as_ref() != Some(n)
                {
                    tracing::info!(
                        "a newer BeeHive is published ({} changes): pull {}",
                        n.behind,
                        image(&self.cfg.repository)
                    );
                }
                *lock(&self.newer) = newer;
            }
            Err(e) => tracing::warn!("cannot tell whether a newer BeeHive is out: {e}"),
        }
    }
}

/// The image the workflow publishes for `owner/name` (registries want lowercase).
fn image(repository: &str) -> String {
    let owner = repository.split('/').next().unwrap_or_default();
    format!("ghcr.io/{}/beehive:latest", owner.to_lowercase())
}

/// beehive-fetch's answer: a newer image, none, or why there is no answer.
fn newer(repository: &str, revision: &str, line: &str) -> Result<Option<Newer>, String> {
    let line = parse_line(line).ok_or("no answer")?;
    if line.get("event").and_then(Value::as_str) != Some("done") {
        return Err(line.get("error").and_then(Value::as_str).unwrap_or("no answer").to_owned());
    }
    let latest = line.get("latest").and_then(Value::as_str).filter(|l| is_commit(l)).ok_or("no commit")?;
    let behind = line.get("behind").and_then(Value::as_u64).unwrap_or(0);
    Ok((behind > 0).then(|| Newer {
        latest: latest.to_owned(),
        behind,
        changes: format!("https://github.com/{repository}/compare/{revision}...{latest}"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fake_program;

    const OURS: &str = "0123456789abcdef0123456789abcdef01234567";
    const LATEST: &str = "89abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_newer_image_links_to_its_changes() {
        let line = format!(r#"{{"event":"done","latest":"{LATEST}","behind":3}}"#);
        let n = newer("Owner/BeeHive", OURS, &line).unwrap().unwrap();
        assert_eq!(n.behind, 3);
        assert_eq!(n.changes, format!("https://github.com/Owner/BeeHive/compare/{OURS}...{LATEST}"));
        assert_eq!(image("Owner/BeeHive"), "ghcr.io/owner/beehive:latest");
    }

    #[test]
    fn the_same_or_an_older_image_is_no_news() {
        let line = format!(r#"{{"event":"done","latest":"{LATEST}","behind":0}}"#);
        assert_eq!(newer("o/b", OURS, &line), Ok(None));
    }

    #[test]
    fn a_failure_or_odd_answer_is_not_a_banner() {
        assert_eq!(
            newer("o/b", OURS, r#"{"event":"failed","error":"GitHub answered 403"}"#),
            Err("GitHub answered 403".into())
        );
        assert!(newer("o/b", OURS, r#"{"event":"done","latest":"../x","behind":2}"#).is_err());
        assert!(newer("o/b", OURS, "").is_err());
    }

    #[tokio::test]
    async fn check_keeps_what_the_helper_says() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = Config::for_tests(tmp.path());
        cfg.revision = Some(OURS.into());
        fake_program(
            tmp.path(),
            "fetch-release",
            &format!(r#"echo '{{"event":"done","latest":"{LATEST}","behind":2}}'"#),
        );
        cfg.fetch_bin = tmp.path().join("bin/fetch-release").display().to_string();
        let release = Release::new(Arc::new(cfg));
        assert_eq!(release.snapshot().newer, None);
        release.check().await;
        assert_eq!(release.snapshot().newer.map(|n| n.behind), Some(2));
    }
}
