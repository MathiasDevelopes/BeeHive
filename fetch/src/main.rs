//! beehive-fetch: keep Cordial's Roblox build store current, with nobody at a screen.
//!
//! Cordial's launcher already knows how to fetch the Roblox Android build and
//! check it against Roblox's own signing certificate. It only refuses to do so
//! in a container because it cannot ask NetworkManager whether the connection
//! is metered. This program calls the same code (`provider::update_store`) and
//! skips that question: BeeHive's hub decides when to update.
//!
//! Usage: beehive-fetch [--protect VERSION]...
//!   VERSION  a build a profile is pinned to; never collected.
//!
//! `beehive-fetch beehive-release REPO REVISION` asks instead whether a newer
//! BeeHive image is published (`release.rs`); it shares this binary's HTTP client.
//!
//! Output: one JSON object per line on stdout. The last line is either
//!   {"event":"done","version":"2.748.0.123"}  or  {"event":"failed","kind":...,"error":...}
//! Exit code 0 on success, 1 on failure, 2 on bad arguments.
//!
//! Store and engine paths come from `XDG_DATA_HOME` and `XDG_CACHE_HOME`, exactly
//! as Cordial reads them, so the hub and Cordial must share that environment.

use cordial_update::Unreachable;
use cordial_update::install::Store;
use cordial_update::provider::{self, Cancel, Progress};
use serde_json::json;

mod release;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, repo, revision] = args.as_slice()
        && mode == "beehive-release"
    {
        beehive_release(repo, revision);
    }
    update_roblox();
}

fn beehive_release(repo: &str, revision: &str) -> ! {
    if !release::is_repository(repo) || !release::is_commit(revision) {
        eprintln!("usage: beehive-fetch beehive-release OWNER/NAME COMMIT");
        std::process::exit(2);
    }
    match release::check(repo, revision) {
        Ok((latest, behind)) => {
            println!("{}", json!({"event": "done", "latest": latest, "behind": behind}));
            std::process::exit(0);
        }
        Err(error) => {
            println!("{}", json!({"event": "failed", "error": error}));
            std::process::exit(1);
        }
    }
}

fn update_roblox() {
    let mut protect = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--protect", Some(v)) if cordial_update::store::is_valid_version(&v) => protect.push(v),
            _ => {
                eprintln!("usage: beehive-fetch [--protect VERSION]...");
                std::process::exit(2);
            }
        }
    }

    let store = Store::live(protect);
    let cancel = Cancel::new();
    let mut last_step = String::new();
    let mut last_percent = u64::MAX;
    let result = provider::update_store(&store, &cancel, &mut |p| {
        // one line per step, and at most one per percent while bytes arrive
        let line = match p {
            Progress::Asking { provider } => json!({"event": "asking", "source": provider}),
            Progress::Fetching { file, done, total } => {
                let percent = total.filter(|t| *t > 0).map(|t| done * 100 / t);
                if file == last_step && percent.unwrap_or(0) == last_percent {
                    return;
                }
                last_step.clone_from(&file);
                last_percent = percent.unwrap_or(0);
                json!({"event": "fetching", "file": file, "done": done, "total": total})
            }
            Progress::Verifying { file } => json!({"event": "verifying", "file": file}),
        };
        println!("{line}");
    });

    match result {
        Ok(version) => println!("{}", json!({"event": "done", "version": version})),
        Err(e) => {
            let kind = match e {
                Unreachable::Transport { .. } => "network",
                Unreachable::Status { .. } | Unreachable::Malformed { .. } => "source",
                Unreachable::Refused { .. } => "refused",
                Unreachable::Cancelled => "cancelled",
                Unreachable::NoSource { .. } => "unavailable",
            };
            println!("{}", json!({"event": "failed", "kind": kind, "error": e.to_string()}));
            std::process::exit(1);
        }
    }
}
