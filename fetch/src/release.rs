//! `beehive-fetch beehive-release REPO REVISION`: is a newer BeeHive image published?
//!
//! The image workflow pushes `latest` from every successful run on main, so the newest such run
//! names the commit `latest` was built from. GitHub's compare then says how many commits that is
//! ahead of REVISION, the commit the running image was built from.
//!
//! Output: one JSON line, `{"event":"done","latest":"<sha>","behind":3}` (0 when the running image
//! is as new, newer, or from another branch) or `{"event":"failed","error":...}`.

use std::time::Duration;

use cordial_update::url_policy;
use serde_json::Value;

const API: &str = "https://api.github.com";
const CONNECT: Duration = Duration::from_secs(10);
const TRANSFER: Duration = Duration::from_secs(30);
/// A compare answer lists the changed files too; a few hundred KB in practice.
const MAX_BODY: u64 = 8 * 1024 * 1024;

/// The commit `latest` was built from, and how many commits it is ahead of `revision`.
pub(crate) fn check(repo: &str, revision: &str) -> Result<(String, u64), String> {
    // why: Cordial's client, already in this binary: https only, no redirects, statuses read by us
    let agent = url_policy::agent(CONNECT, TRANSFER);
    let get = |url: String| -> Result<Value, String> {
        let response = agent
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "BeeHive")
            .call()
            .map_err(|e| format!("cannot reach GitHub: {e}"))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(format!("GitHub answered {status} for {url}"));
        }
        let body = response
            .into_body()
            .with_config()
            .limit(MAX_BODY)
            .read_to_string()
            .map_err(|e| format!("reading GitHub's answer: {e}"))?;
        serde_json::from_str(&body).map_err(|e| format!("GitHub's answer is not JSON: {e}"))
    };
    let runs = get(format!(
        "{API}/repos/{repo}/actions/workflows/image.yml/runs?branch=main&event=push&status=success&per_page=1"
    ))?;
    let latest = latest_build(&runs).ok_or("GitHub lists no published image")?;
    if latest == revision {
        return Ok((latest, 0));
    }
    let compare = get(format!("{API}/repos/{repo}/compare/{revision}...{latest}?per_page=1"))?;
    Ok((latest, ahead_by(&compare)))
}

/// The commit of the newest successful run in a workflow-runs answer.
fn latest_build(runs: &Value) -> Option<String> {
    let sha = runs["workflow_runs"][0]["head_sha"].as_str()?;
    is_commit(sha).then(|| sha.to_owned())
}

/// How many commits head is ahead of base; 0 unless it is strictly ahead.
fn ahead_by(compare: &Value) -> u64 {
    if compare["status"] == "ahead" { compare["ahead_by"].as_u64().unwrap_or(0) } else { 0 }
}

/// A full commit id, as git prints it. The hub checks the same (`config.rs`); this program
/// checks again because its arguments become a URL.
pub(crate) fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `owner/name` as GitHub allows them; nothing that could change the URL's path.
pub(crate) fn is_repository(text: &str) -> bool {
    let part = |s: &str| {
        !s.is_empty() && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    text.split_once('/').is_some_and(|(owner, name)| part(owner) && part(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn the_newest_successful_run_names_latest() {
        assert_eq!(latest_build(&json!({"workflow_runs": [{"head_sha": A}, {"head_sha": "x"}]})), Some(A.to_owned()));
        assert_eq!(latest_build(&json!({"workflow_runs": []})), None);
        assert_eq!(latest_build(&json!({"workflow_runs": [{"head_sha": "../x"}]})), None);
    }

    #[test]
    fn only_a_head_ahead_of_ours_counts() {
        assert_eq!(ahead_by(&json!({"status": "ahead", "ahead_by": 3})), 3);
        for status in ["identical", "behind", "diverged"] {
            assert_eq!(ahead_by(&json!({"status": status, "ahead_by": 3})), 0, "{status}");
        }
    }

    #[test]
    fn arguments_cannot_bend_the_url() {
        assert!(is_commit(A));
        assert!(!is_commit(&A.to_uppercase()) && !is_commit(&A[1..]));
        assert!(is_repository("MathiasDevelopes/BeeHive") && is_repository("a-b/c_d.e"));
        for bad in ["", "a", "a/", "/b", "a/b/c", "a/../b", "../b", "a/b?x=1", "a/b#x", "a b/c"] {
            assert!(!is_repository(bad), "{bad}");
        }
    }
}
