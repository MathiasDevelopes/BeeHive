//! Everything BeeHive knows about Cordial: join links, FastFlags, profile files,
//! the engine's log, the lines Cordial prints, and its two sockets (the runtime
//! control socket for game events, the dev control socket for input and joins).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use regex_lite::Regex;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

use crate::procs::{Events, Halt, Managed, read_line_capped};
use crate::util::{self, lock, write_atomic};

// Files Cordial keeps in a profile directory (cordial-shell/src/profile.rs, secrets.rs).
/// A profile pinned to one build.
pub const PIN_FILE: &str = "roblox-version";
/// The build the profile last started.
pub const LAST_BUILD_FILE: &str = "last-roblox-version";
/// The 0600 session jar with CORDIAL_SECRET_STORE=file.
pub const COOKIES_FILE: &str = "cookies";

static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{1,4}(\.[0-9]{1,9}){2,3}$").unwrap());

pub fn is_version(text: &str) -> bool {
    VERSION.is_match(text)
}

// ---- join links ----

const PLACE: &str = r"(?P<place>[1-9][0-9]{0,15})";
const REST: &str = r"(?P<rest>(&[A-Za-z]+=[A-Za-z0-9_.\-]{1,128}){0,3})";
const ALLOWED_PARAMS: [&str; 3] = ["gameInstanceId", "linkCode", "accessCode"];

static LINK_PATTERNS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        Regex::new(&format!(r"^roblox://place[Ii][Dd]={PLACE}{REST}$")).unwrap(),
        Regex::new(&format!(r"^roblox://experiences/start\?place[Ii]d={PLACE}{REST}$")).unwrap(),
    ]
});
static SHARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^roblox://navigation/share_links\?code=[A-Za-z0-9_\-]{1,128}&type=(Server|ExperienceInvite|ExperienceDetails)$")
        .unwrap()
});
// What people copy from roblox.com: a game page, maybe with a private server's link code, or a share link.
static WEB_GAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^https://(www\.)?roblox\.com/games/{PLACE}(/[A-Za-z0-9_\-]{{0,100}})?/?(\?privateServerLinkCode=(?P<code>[A-Za-z0-9_\-]{{1,128}}))?$"
    ))
    .unwrap()
});
static WEB_SHARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^https://(www\.)?roblox\.com/share\?code=(?P<code>[A-Za-z0-9_\-]{1,128})&type=(?P<type>Server|ExperienceInvite|ExperienceDetails)$",
    )
    .unwrap()
});

/// A join link in the one shape the Android engine was measured to act on
/// (Cordial's deeplink.rs): `roblox://experiences/start?placeId=N[&...]`, with its place
/// (none for share links). Anything else is refused: this is an allowlist.
pub fn normalize_join_link(link: &str) -> Result<(String, Option<u64>), String> {
    let link = link.trim();
    if let Some(m) = WEB_GAME.captures(link) {
        let place = &m["place"];
        let mut out = format!("roblox://experiences/start?placeId={place}");
        if let Some(code) = m.name("code") {
            out += &format!("&linkCode={}", code.as_str());
        }
        return Ok((out, place.parse().ok()));
    }
    let shared;
    let link = match WEB_SHARE.captures(link) {
        Some(m) => {
            shared = format!("roblox://navigation/share_links?code={}&type={}", &m["code"], &m["type"]);
            shared.as_str()
        }
        None => link,
    };
    if SHARE.is_match(link) {
        return Ok((link.to_string(), None));
    }
    for pattern in LINK_PATTERNS.iter() {
        let Some(m) = pattern.captures(link) else { continue };
        let place = &m["place"];
        let mut out = format!("roblox://experiences/start?placeId={place}");
        // the pattern already limits keys to letters and values to [A-Za-z0-9_.-]: nothing to decode
        for pair in m["rest"].split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            // Natro writes linkcode: keys are matched without case and passed on in the engine's spelling
            let Some(key) = ALLOWED_PARAMS.iter().find(|k| k.eq_ignore_ascii_case(key)) else {
                return Err("join link has parameters beehive does not pass on".into());
            };
            out += &format!("&{key}={value}");
        }
        return Ok((out, place.parse().ok()));
    }
    Err("not a Roblox join link beehive accepts".into())
}

// ---- profile files ----

/// A saved Roblox session in the profile (the file store Cordial uses in a container).
pub fn signed_in(profile_dir: &Path) -> bool {
    fs::read(profile_dir.join(COOKIES_FILE))
        .map(|bytes| String::from_utf8_lossy(&bytes).contains(".ROBLOSECURITY"))
        .unwrap_or(false)
}

pub fn read_version(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    is_version(text).then(|| text.to_string())
}

/// Pin a profile to one Roblox build (Cordial's own rollback), or clear the pin with `None`.
pub fn set_pin(profile_dir: &Path, version: Option<&str>) -> Result<(), String> {
    let path = profile_dir.join(PIN_FILE);
    let Some(version) = version else {
        let _ = fs::remove_file(path);
        return Ok(());
    };
    if !is_version(version) {
        return Err(format!("{version:?} is not a Roblox version"));
    }
    fs::create_dir_all(profile_dir).and_then(|_| fs::write(path, version)).map_err(|e| e.to_string())
}

/// Versions in the shared build store, oldest first (by number, not text).
pub fn builds(store: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(store) else { return Vec::new() };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_version(name))
        .collect();
    found.sort_by_key(|v| v.split('.').map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>());
    found
}

/// Merge the managed FastFlag profile into the profile's flags.json; the user's own keys survive.
pub fn apply_flags(
    profile_dir: &Path,
    flag_profiles: &Path,
    graphics_profile: &str,
    events: &Events,
) -> std::io::Result<()> {
    fs::create_dir_all(profile_dir)?;
    let path = profile_dir.join("flags.json");
    let mut current = match fs::read_to_string(&path) {
        Ok(text) if text.trim().is_empty() => Map::new(),
        Ok(text) => match serde_json::from_str::<Map<String, Value>>(&text) {
            Ok(map) => map,
            Err(_) => {
                events.add("flags.unreadable", json!({"path": path.display().to_string()}));
                return Ok(());
            }
        },
        Err(_) => Map::new(),
    };
    let state_path = profile_dir.join(".beehive-managed-flags.json");
    let previous: Vec<String> =
        fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    for key in &previous {
        current.remove(key);
    }
    let managed: Map<String, Value> = fs::read_to_string(flag_profiles.join(format!("flags.{graphics_profile}.json")))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut keys: Vec<&String> = managed.keys().collect();
    keys.sort();
    let state = serde_json::to_vec(&keys)?;
    current.extend(managed);
    // serde_json's Map is sorted by key, like the Python hub's sort_keys
    write_atomic(&path, &serde_json::to_vec_pretty(&current)?)?;
    fs::write(state_path, state)
}

/// Hide Cordial's title bar in its own settings file.
///
/// CORDIAL_TITLE_BAR=hidden only sets the start: Cordial's launcher then pushes
/// shell.json's choice into the running game, and its default puts a 46 px bar
/// back over the game, so the game no longer fills the desktop the macro reads.
pub fn apply_shell_settings(config_dir: &Path) -> std::io::Result<()> {
    let path = config_dir.join("cordial/shell.json");
    fs::create_dir_all(config_dir.join("cordial"))?;
    let mut current: Map<String, Value> =
        fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if current.get("title_bar").and_then(Value::as_str) == Some("hidden") {
        return Ok(());
    }
    current.insert("title_bar".into(), "hidden".into());
    write_atomic(&path, &serde_json::to_vec_pretty(&current)?)
}

// ---- the engine's log ----

/// The engine's log files under a profile (`**/appData/logs/*`), with when each was last written.
pub fn engine_logs(profile_dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut found = Vec::new();
    let mut stack = vec![profile_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let in_logs = dir.file_name().is_some_and(|n| n == "logs")
            && dir.parent().and_then(Path::file_name).is_some_and(|n| n == "appData");
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue }; // DirEntry::metadata does not follow links
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() && in_logs {
                found.push((entry.path(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
    }
    found
}

fn newest_log(profile_dir: &Path, since: SystemTime) -> Option<PathBuf> {
    engine_logs(profile_dir).into_iter().filter(|(_, t)| *t >= since).max_by_key(|(_, t)| *t).map(|(p, _)| p)
}

/// How far the start at `since` got, by the engine's own log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// The engine has not written a log for this start yet.
    NoLog,
    /// No game has loaded yet.
    Loading,
    /// A game finished loading (the app shell's own "game" is place 0, not a game).
    Loaded,
    /// The engine tore its own join down: the client will sit on "Joining server" forever.
    ///
    /// On some cold starts the engine joins from its home screen before Cordial has started the
    /// app shell; starting the shell then finalizes that join halfway ("Forcing finalize experience
    /// coordinator") and the client disconnects itself (DisconnectClientInitiated).
    Dropped,
    /// The engine froze tearing that early join down: it began the finalize's blocking stop and never
    /// finished it (no `~UgcExperienceController`), and its log went quiet.
    ///
    /// The same race as `Dropped`, lost one step earlier (Jan's log, 2026-12-07: joined at 1.4 s,
    /// finalize at 1.9 s, last line at 3.9 s). Cordial's own freeze check (issue 92) calls it healthy,
    /// because the first render view was released before the finalize, so Cordial never restarts it.
    Frozen,
}

/// A log not written for this long belongs to an engine that stopped; a loading one writes all the time.
pub const QUIET_FOR: Duration = Duration::from_secs(5);

/// Blocking (reads a file).
pub fn game_load(profile_dir: &Path, since: SystemTime) -> Load {
    static LOADED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"onGameLoaded: placeId:[1-9]").unwrap());
    const FINALIZE: &str = "Forcing finalize experience coordinator";
    let newest = engine_logs(profile_dir).into_iter().filter(|(_, t)| *t >= since).max_by_key(|(_, t)| *t);
    let Some((newest, written)) = newest else { return Load::NoLog };
    let bytes = read_head(&newest, 4 * 1024 * 1024).unwrap_or_default();
    let log = String::from_utf8_lossy(&bytes);
    let finalize_unfinished =
        log.split_once(FINALIZE).is_some_and(|(_, after)| !after.contains("~UgcExperienceController"));
    let quiet = written.elapsed().is_ok_and(|quiet| quiet >= QUIET_FOR);
    if LOADED.is_match(&log) {
        Load::Loaded
    } else if log.contains(FINALIZE) && log.contains("DisconnectClientInitiated") {
        Load::Dropped
    } else if finalize_unfinished && quiet {
        Load::Frozen
    } else {
        Load::Loading
    }
}

/// The last lines of the newest log the engine wrote for this profile. Blocking (reads a file).
pub fn game_log_tail(profile_dir: &Path, limit: usize) -> Vec<String> {
    let Some(newest) = newest_log(profile_dir, SystemTime::UNIX_EPOCH) else {
        return vec!["(the game has not written a log yet)".into()];
    };
    let bytes = read_tail(&newest, 256 * 1024).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(limit)..].iter().map(|l| l.to_string()).collect()
}

fn read_head(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    fs::File::open(path)?.take(max).read_to_end(&mut out)?;
    Ok(out)
}

fn read_tail(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(max)))?;
    let mut out = Vec::new();
    file.read_to_end(&mut out)?;
    Ok(out)
}

// ---- the process ----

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
    tokio::time::timeout(timeout * 2, exchange).await.ok().flatten().map(|l| l.trim().to_string())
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
                None => tokio::time::sleep(Duration::from_secs(2)).await,
                Some(path) => {
                    if let Err(e) = self.session(&path).await {
                        tracing::debug!("control socket {}: {e}", path.display());
                    }
                    // That client is gone or unreachable, and what it said is not true of the next one: a new
                    // session's `state.get` says where that one is. Kept, a restarted game counted as joined
                    // while it still loaded, and the macro was started into its loading screen.
                    self.forget();
                    tokio::time::sleep(Duration::from_secs(3)).await;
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
        tokio::time::sleep(Duration::from_millis(100)).await;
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
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".lock"), "").unwrap();
        let mut polite = client_holding(tmp.path(), false);
        let mut stubborn = client_holding(tmp.path(), true);
        wait_for_holders(tmp.path(), 2).await;
        assert_eq!(profile_holders(tmp.path()).len(), 2);

        close_client(tmp.path(), Duration::from_millis(500)).await;

        use std::os::unix::process::ExitStatusExt;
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

    #[test]
    fn desktop_place_link_becomes_android_form() {
        assert_eq!(
            normalize_join_link("roblox://placeID=1537690962"),
            Ok(("roblox://experiences/start?placeId=1537690962".into(), Some(1537690962)))
        );
    }

    #[test]
    fn server_and_private_links_keep_their_server() {
        let (link, _) = normalize_join_link("roblox://placeID=1537690962&gameInstanceId=3f1c-ab_12").unwrap();
        assert_eq!(link, "roblox://experiences/start?placeId=1537690962&gameInstanceId=3f1c-ab_12");
        let (link, _) = normalize_join_link("roblox://placeID=1537690962&linkCode=12345678901234").unwrap();
        assert!(link.contains("linkCode=12345678901234"));
        // Natro's private server link
        let (link, _) = normalize_join_link("roblox://placeID=1537690962&linkcode=12345678901234").unwrap();
        assert_eq!(link, "roblox://experiences/start?placeId=1537690962&linkCode=12345678901234");
    }

    #[test]
    fn web_links_become_android_form() {
        let link = "https://www.roblox.com/games/1537690962/Bee-Swarm-Simulator?privateServerLinkCode=abc123";
        assert_eq!(
            normalize_join_link(link).unwrap().0,
            "roblox://experiences/start?placeId=1537690962&linkCode=abc123"
        );
        let share = normalize_join_link("https://www.roblox.com/share?code=abc&type=Server").unwrap();
        assert_eq!(share, ("roblox://navigation/share_links?code=abc&type=Server".into(), None));
    }

    #[test]
    fn share_links_pass_through() {
        let link = "roblox://navigation/share_links?code=abcDEF123&type=Server";
        assert_eq!(normalize_join_link(link), Ok((link.to_string(), None)));
    }

    #[test]
    fn refuses_anything_else() {
        for bad in [
            "https://evil.example/",
            "roblox://placeID=0",
            "roblox://placeID=1&foo=bar",
            "roblox://placeID=1;rm -rf /",
            "roblox://placeID=1&gameInstanceId=a b",
            "",
            "roblox-player:1+launchmode:play",
            "roblox://experiences/start?placeId=1&x=%00",
            "roblox://placeID=1\nrm",
        ] {
            assert!(normalize_join_link(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn flags_merge_keeps_user_flags_and_replaces_managed_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let flags = tmp.path();
        fs::write(flags.join("flags.lean.json"), r#"{"FIntDebugForceMSAASamples": 0}"#).unwrap();
        fs::write(flags.join("flags.aggressive.json"), r#"{"DFFlagDebugPauseVoxelizer": true}"#).unwrap();
        let profile = flags.join("profile");
        fs::create_dir(&profile).unwrap();
        fs::write(profile.join("flags.json"), r#"{"MyOwnFlag": true}"#).unwrap();
        let read = || serde_json::from_str::<Value>(&fs::read_to_string(profile.join("flags.json")).unwrap()).unwrap();
        apply_flags(&profile, flags, "lean", &Events::default()).unwrap();
        assert_eq!(read(), json!({"MyOwnFlag": true, "FIntDebugForceMSAASamples": 0}));
        apply_flags(&profile, flags, "aggressive", &Events::default()).unwrap(); // the old managed keys go
        assert_eq!(read(), json!({"MyOwnFlag": true, "DFFlagDebugPauseVoxelizer": true}));
    }

    #[test]
    fn signed_in_means_a_saved_roblox_session() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        assert!(!signed_in(profile));
        fs::write(profile.join("cookies"), "roblox.com\tRBXEventTrackerV2=1\n").unwrap();
        assert!(!signed_in(profile));
        fs::write(profile.join("cookies"), "roblox.com\t.ROBLOSECURITY=xyz\n").unwrap();
        assert!(signed_in(profile));
    }

    #[test]
    fn pins_are_versions_only() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        set_pin(profile, Some("2.748.0.1234")).unwrap();
        assert_eq!(read_version(&profile.join(PIN_FILE)).as_deref(), Some("2.748.0.1234"));
        assert!(set_pin(profile, Some("../../etc")).is_err());
        set_pin(profile, None).unwrap();
        assert_eq!(read_version(&profile.join(PIN_FILE)), None);
    }

    #[test]
    fn builds_sort_by_version_not_text() {
        let tmp = tempfile::tempdir().unwrap();
        for v in ["2.748.0.9", "2.748.0.10", "2.701.1.5", ".fetching", "junk"] {
            fs::create_dir(tmp.path().join(v)).unwrap();
        }
        assert_eq!(builds(tmp.path()), ["2.701.1.5", "2.748.0.9", "2.748.0.10"]);
    }

    #[test]
    fn title_bar_is_hidden_in_cordials_own_settings_and_the_rest_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cordial/shell.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"title_bar": "default", "theme": "dark"}"#).unwrap();
        apply_shell_settings(tmp.path()).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, json!({"title_bar": "hidden", "theme": "dark"}));
    }

    fn write_log(profile: &Path, text: &str, age: Duration) {
        let logs = profile.join("data/files/appData/logs");
        fs::create_dir_all(&logs).unwrap();
        let path = logs.join(format!("Player_{}_last.log", fs::read_dir(&logs).unwrap().count()));
        fs::write(&path, text).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - age).unwrap();
    }

    /// The lines of a join the engine dropped itself, from a live log (2026-12-04).
    pub const DROPPED_JOIN: &str = "\
[FLog::SingleSurfaceApp] Forcing finalize experience coordinator with state 1
[DFLog::NetworkClient] Client:Disconnect
[FLog::Network] Sending disconnect with reason: 1
[DFLog::RbxTransportDummyClient] Disconnected from server for reason: Player: 285 (DisconnectClientInitiated)
[FLog::DataModelBindings] onGameLoaded: placeId:0.
";

    #[test]
    fn reads_whether_this_start_loaded_a_game() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        let start = SystemTime::now() - Duration::from_secs(60);
        assert_eq!(game_load(profile, start), Load::NoLog);
        write_log(profile, "onGameLoaded: placeId:1537690962.\n", Duration::from_secs(600)); // an earlier start's
        assert_eq!(game_load(profile, start), Load::NoLog);
        write_log(profile, "onGameLoaded: placeId:0.\n! Joining game\nisDeeplinkToGame:false.\n", Duration::ZERO);
        assert_eq!(game_load(profile, start), Load::Loading); // placeId 0 is the app shell, not the game
        std::thread::sleep(Duration::from_millis(20));
        write_log(profile, DROPPED_JOIN, Duration::ZERO);
        assert_eq!(game_load(profile, start), Load::Dropped);
        std::thread::sleep(Duration::from_millis(20));
        write_log(profile, "onGameLoaded: placeId:0.\nonGameLoaded: placeId:1537690962.\n", Duration::ZERO);
        assert_eq!(game_load(profile, start), Load::Loaded);
    }

    /// The lines of a start that froze in the finalize's stop, from Jan's live log (2026-12-07).
    pub const FROZEN_START: &str = "\
[FLog::DataModelBindings] onGameLoaded: placeId:0.
[FLog::Graphics] RenderView destroyed[1]
[FLog::UgcExperienceController] UgcExperienceController: join: initialized dm 0x7f257c672218
[FLog::Output] ! Joining game 'fb75594a' place 1537690962 at 10.34.6.141
[FLog::SingleSurfaceApp] Forcing finalize experience coordinator with state 1
[FLog::UgcExperienceController] UgcExperienceController: stop: begin (blocking=true dataModel=0x7f257c672218)
[DFLog::RbxTransportStunPopProbe] burst: 26 sent, 0 failed
";

    #[test]
    fn a_start_that_froze_in_the_finalize_is_told_apart_from_one_still_loading() {
        let start = SystemTime::now() - Duration::from_secs(60);
        let load = |text: &str, age: Duration| {
            let tmp = tempfile::tempdir().unwrap();
            write_log(tmp.path(), text, age);
            game_load(tmp.path(), start)
        };
        let quiet = QUIET_FOR + Duration::from_secs(1);
        assert_eq!(load(FROZEN_START, quiet), Load::Frozen);
        assert_eq!(load(FROZEN_START, Duration::ZERO), Load::Loading); // still writing: it may yet finish
        let finished = format!("{FROZEN_START}[FLog::UgcExperienceController] ~UgcExperienceController\n");
        assert_eq!(load(&finished, quiet), Load::Loading); // a finalize that finished is an ordinary start
        assert_eq!(load("onGameLoaded: placeId:0.\n", quiet), Load::Loading); // no finalize yet
    }

    #[test]
    fn shows_the_newest_engine_log() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(game_log_tail(tmp.path(), 10), ["(the game has not written a log yet)"]);
        let logs = tmp.path().join("engine/files/appData/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("old.log"), "old\n").unwrap();
        fs::File::options()
            .write(true)
            .open(logs.join("old.log"))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        fs::write(logs.join("new.log"), "a\nb\nwaiting for place\n").unwrap();
        assert_eq!(game_log_tail(tmp.path(), 2), ["b", "waiting for place"]);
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
                    let state = json!({"id": 2, "ok": true, "p": {"game_joined": {"place_id": 1537690962}}});
                    write.write_all(format!("{state}\n").as_bytes()).await.unwrap();
                    break;
                }
            }
            let _ = client_gone.await; // then the connection closes, as when the client exits
        });
        let events = Arc::new(Events::default());
        let cordial = Managed::new("roblox", events.clone());
        cordial.configure(&["sleep", "30"], [("PATH".into(), "/usr/bin:/bin".into())].into(), None);
        cordial.start().await;
        let control = RuntimeControl::new(profile, events, cordial.clone());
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
