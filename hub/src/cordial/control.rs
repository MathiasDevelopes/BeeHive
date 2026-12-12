//! Cordial as a running process: the lines it prints that stop restarts, its dev control socket
//! (input and joins), its runtime control socket (game events), and closing a client that
//! outlives its launcher.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

use crate::events::Events;
use crate::procs::{Halt, Managed, read_line_capped};
use crate::util::{self, lock};

/// How often to look for the runtime control socket while the client starts.
const SOCKET_POLL: Duration = Duration::from_secs(2);
/// The wait before connecting again after a session with the socket ended.
const RECONNECT_AFTER: Duration = Duration::from_secs(3);
/// How often to look whether a closed client is gone.
const EXIT_POLL: Duration = Duration::from_millis(100);

/// The few lines Cordial prints that change what BeeHive should do.
pub fn watch_line(text: &str) -> Option<Halt> {
    let lowered = text.to_lowercase();
    if lowered.contains("there is no roblox build to run") {
        return Some(Halt { problem: "no_build", reason: "Roblox is not downloaded yet" });
    }
    if lowered.contains("load failed") && lowered.contains("cannot locate symbol") {
        // this Roblox build needs a newer Cordial; restarting the same build can't help
        return Some(Halt { problem: "incompatible", reason: "this Roblox version is newer than BeeHive supports" });
    }
    None
}

/// One command to Cordial's dev control socket. Its reply line, or `None` when the game is not there.
pub async fn devctl(path: &Path, line: &str, timeout: Duration) -> Option<String> {
    let exchange = async {
        let mut stream = UnixStream::connect(path).await.ok()?;
        stream.write_all(format!("{line}\n").as_bytes()).await.ok()?;
        let mut reader = BufReader::new(stream);
        read_line_capped(&mut reader, 4096).await.ok().flatten()
    };
    // one deadline for connecting and one for the answer, as the Python hub had
    tokio::time::timeout(timeout * 2, exchange).await.ok().flatten().map(|l| l.trim().to_owned())
}

// ---- the runtime control socket ----

#[derive(Default)]
struct Game {
    info: Map<String, Value>,
    /// Counts every game joined, so a join request can tell when it landed.
    joins: u64,
}

/// Game events from Cordial's runtime control socket, `<profile>/runtime/<session>/ctl.sock`.
///
/// A new controller supersedes the launcher's connection; that is fine here,
/// because the hub owns starting and stopping the client.
pub struct RuntimeControl {
    profile_dir: PathBuf,
    events: Arc<Events>,
    cordial: Arc<Managed>,
    game: Mutex<Game>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl RuntimeControl {
    pub fn new(profile_dir: PathBuf, events: Arc<Events>, cordial: Arc<Managed>) -> Arc<RuntimeControl> {
        Arc::new(RuntimeControl { profile_dir, events, cordial, game: Mutex::default(), task: Mutex::default() })
    }

    pub fn watch(self: &Arc<Self>) {
        let mut task = lock(&self.task);
        if task.as_ref().is_none_or(JoinHandle::is_finished) {
            *task = Some(tokio::spawn(Arc::clone(self).run()));
        }
    }

    pub fn forget(&self) {
        lock(&self.game).info.clear();
    }

    pub fn game(&self) -> Map<String, Value> {
        lock(&self.game).info.clone()
    }

    pub fn in_game(&self) -> bool {
        lock(&self.game).info.get("in_game").and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn joins(&self) -> u64 {
        lock(&self.game).joins
    }

    fn socket(&self) -> Option<PathBuf> {
        let entries = fs::read_dir(self.profile_dir.join("runtime")).ok()?;
        entries
            .flatten()
            .map(|e| e.path().join("ctl.sock"))
            .filter_map(|p| fs::metadata(&p).and_then(|m| m.modified()).ok().map(|t| (p, t)))
            .max_by_key(|(_, t)| *t)
            .map(|(p, _)| p)
    }

    async fn run(self: Arc<Self>) {
        while self.cordial.want() {
            match self.socket().filter(|_| self.cordial.running()) {
                None => tokio::time::sleep(SOCKET_POLL).await,
                Some(path) => {
                    if let Err(e) = self.session(&path).await {
                        tracing::debug!("control socket {}: {e}", path.display());
                    }
                    // That client is gone or unreachable, and what it said is not true of the next one: a new
                    // session's `state.get` says where that one is. Kept, a restarted game counted as joined
                    // while it still loaded, and the macro was started into its loading screen.
                    self.forget();
                    tokio::time::sleep(RECONNECT_AFTER).await;
                }
            }
        }
        self.forget(); // the client was stopped
    }

    async fn session(&self, path: &Path) -> std::io::Result<()> {
        let stream = UnixStream::connect(path).await?;
        let (read, mut write) = stream.into_split();
        let session = path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
        let hello = json!({"id": 1, "m": "hello", "p": {
            "protocol": {"major": 1, "minor": 0}, "cordial": "beehive",
            "session": session, "reattach": true,
            "caps": {"lifecycle": 1, "events.core": 1, "state": 1},
        }});
        write.write_all(format!("{hello}\n{}\n", json!({"id": 2, "m": "state.get"})).as_bytes()).await?;
        let mut reader = BufReader::with_capacity(70_000, read);
        while self.cordial.running() {
            let Some(line) = read_line_capped(&mut reader, 70_000).await? else { return Ok(()) };
            let msg: Value = serde_json::from_str(&line)?;
            let ok = msg.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let p = msg.get("p").cloned().unwrap_or(Value::Null);
            match (msg.get("id").and_then(Value::as_i64), msg.get("ev").and_then(Value::as_str)) {
                (Some(1), _) if ok => {
                    let version = p.pointer("/client/version").cloned().unwrap_or(Value::Null);
                    lock(&self.game).info.insert("client_version".into(), version);
                }
                (Some(2), _) if ok => {
                    self.apply("game.joined", &p["game_joined"]);
                    self.apply("session.state", &p["session_state"]);
                    self.apply("engine.version", &p["engine_version"]);
                }
                (_, Some(event)) => {
                    self.apply(event, &p);
                    if event == "bye" {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn apply(&self, event: &str, p: &Value) {
        let empty = match p {
            Value::Null => true,
            Value::Object(m) => m.is_empty(),
            _ => false,
        };
        if empty {
            return;
        }
        let field = |k: &str| p.get(k).cloned().unwrap_or(Value::Null);
        let mut game = lock(&self.game);
        match event {
            "game.joined" => {
                game.joins += 1;
                game.info.insert("in_game".into(), true.into());
                game.info.insert("place_id".into(), field("place_id"));
                game.info.insert("job_id".into(), field("job_id"));
                game.info.insert("joined_at".into(), field("at"));
                drop(game);
                self.events.add("game.joined", json!({"place_id": field("place_id")}));
            }
            "game.left" => {
                game.info.insert("in_game".into(), false.into());
                game.info.insert("left_at".into(), field("at"));
                drop(game);
                self.events.add("game.left", Value::Null);
            }
            "session.state" => {
                game.info.insert("signed_in".into(), field("signed_in"));
                game.info.insert("user_id".into(), field("user_id"));
            }
            "engine.version" => {
                game.info.insert("engine_version".into(), field("version"));
            }
            _ => {}
        }
    }
}

/// The processes that hold a profile open: Cordial's client keeps `<profile>/.lock` open while it runs.
/// The client is not in the launcher's process group, and outlives it by design, so stopping the
/// launcher leaves it running, and the next start is refused with "profile ... is already open".
pub(crate) fn profile_holders(profile_dir: &Path) -> Vec<i32> {
    let lock = profile_dir.join(".lock");
    let Ok(target) = fs::canonicalize(&lock) else { return Vec::new() };
    let Ok(procs) = fs::read_dir("/proc") else { return Vec::new() };
    let me = std::process::id().to_string();
    let mut holders = Vec::new();
    for entry in procs.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<i32>() else { continue };
        if name == me {
            continue;
        }
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else { continue };
        if fds.flatten().any(|fd| fs::read_link(fd.path()).is_ok_and(|p| p == target)) {
            holders.push(pid);
        }
    }
    holders
}

/// Close whatever client still has this profile open: TERM, then KILL after `grace`.
pub async fn close_client(profile_dir: &Path, grace: Duration) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let dir = profile_dir.to_path_buf();
    let holders = util::blocking(move || profile_holders(&dir)).await;
    if holders.is_empty() {
        return;
    }
    tracing::info!("closing the game client still running for {} (pid {holders:?})", profile_dir.display());
    for &pid in &holders {
        let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
    }
    let alive = |pid: i32| Path::new(&format!("/proc/{pid}")).exists() && !is_zombie(pid);
    let deadline = tokio::time::Instant::now() + grace;
    while holders.iter().any(|&pid| alive(pid)) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(EXIT_POLL).await;
    }
    for pid in holders.into_iter().filter(|&pid| alive(pid)) {
        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

/// A process that has exited and waits for its parent to reap it holds nothing.
fn is_zombie(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A stand-in for Cordial's client: its own process group, the profile's lock open, outliving its launcher.
    pub(crate) fn client_holding(profile: &Path, ignore_term: bool) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        let trap = if ignore_term { "trap '' TERM;" } else { "" };
        std::process::Command::new("sh")
            .args(["-c", &format!("{trap} exec 3<\"$1\"; exec sleep 600"), "sh"])
            .arg(profile.join(".lock"))
            .process_group(0)
            .spawn()
            .unwrap()
    }

    pub(crate) async fn wait_for_holder(profile: &Path) {
        wait_for_holders(profile, 1).await;
    }

    /// Each stand-in opens the lock on its own schedule: wait until `count` of them have.
    async fn wait_for_holders(profile: &Path, count: usize) {
        for _ in 0..50 {
            if profile_holders(profile).len() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the stand-in clients never opened the lock");
    }

    #[tokio::test]
    async fn a_client_left_holding_the_profile_is_closed() {
        use std::os::unix::process::ExitStatusExt;

        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".lock"), "").unwrap();
        let mut polite = client_holding(tmp.path(), false);
        let mut stubborn = client_holding(tmp.path(), true);
        wait_for_holders(tmp.path(), 2).await;
        assert_eq!(profile_holders(tmp.path()).len(), 2);

        close_client(tmp.path(), Duration::from_millis(500)).await;

        assert_eq!(polite.wait().unwrap().signal(), Some(15), "TERM first");
        assert_eq!(stubborn.wait().unwrap().signal(), Some(9), "KILL after the grace");
        assert!(profile_holders(tmp.path()).is_empty());
    }

    #[tokio::test]
    async fn closing_a_profile_nobody_holds_does_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        close_client(tmp.path(), Duration::from_secs(5)).await; // no lock file
        fs::write(tmp.path().join(".lock"), "").unwrap();
        close_client(tmp.path(), Duration::from_secs(5)).await; // nobody has it open
    }

    #[tokio::test]
    async fn a_client_that_goes_away_takes_its_game_with_it() {
        use tokio::io::AsyncBufReadExt;
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().to_path_buf();
        let socket = profile.join("runtime/s1/ctl.sock");
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let (gone, client_gone) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.contains("state.get") {
                    let state = json!({"id": 2, "ok": true, "p": {"game_joined": {"place_id": 1_537_690_962}}});
                    write.write_all(format!("{state}\n").as_bytes()).await.unwrap();
                    break;
                }
            }
            let _ = client_gone.await; // then the connection closes, as when the client exits
        });
        let events = Arc::new(Events::default());
        let cordial = Managed::new("roblox", Arc::clone(&events));
        cordial.configure(&["sleep", "30"], [("PATH".into(), "/usr/bin:/bin".into())].into(), None);
        cordial.start();
        let control = RuntimeControl::new(profile, events, Arc::clone(&cordial));
        control.watch();
        let eventually = async |want: bool| {
            for _ in 0..50 {
                if control.in_game() == want {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            false
        };
        assert!(eventually(true).await);
        gone.send(()).unwrap();
        assert!(eventually(false).await); // a restarted client is not in that game
        cordial.stop().await;
    }

    #[test]
    fn cordial_lines_that_stop_restarts() {
        assert_eq!(watch_line("ERROR: There is no Roblox build to run").map(|h| h.problem), Some("no_build"));
        assert_eq!(
            watch_line("LOAD FAILED libroblox.so: cannot locate symbol \"x\"").map(|h| h.problem),
            Some("incompatible")
        );
        assert_eq!(watch_line("starting"), None);
    }
}
