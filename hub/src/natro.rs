//! Natro Macro (AutoHotkey v2, for Windows) as a supervised child of one account, under BeeHive's own Wine.
//!
//! Wine runs with no display at all (patches/wine): Natro's screen reads come from beehive-capture and
//! its input goes to Cordial's control socket, the two sockets Fuzzy uses. The hub starts one process,
//! beehive-natro.exe (docker/natro), which starts Natro and stands in for the Roblox client Natro
//! expects. The hub talks with it over stdin and stdout, one line at a time:
//!
//! ```text
//!   -> start | pause | stop
//!   <- state <ready|starting|running|paused|stopped> | status <text> | lost <walk|reset>
//!      game join <roblox:// link> | game stop | reload | exit <code> | error <text>
//! ```
//!
//! `game join` and `game stop` mean what hub.sock's join and stop mean for Fuzzy (`ipc.rs`).
//!
//! Each account has its own Wine prefix and its own copy of Natro under /data/accounts/<name>/natro,
//! and so its own wineserver: stopping the macro ends that account's Wine session and nothing else.
//! Natro reads its settings (`settings/nm_config.ini`) when it starts, so the dashboard changes that
//! file while the macro is off.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::events::Events;
use crate::history::{Planter, Quest, Report, short_text};
use crate::install::install;
use crate::procs::Managed;
use crate::state::RunState;
use crate::util::{blocking, lock, unix_secs};

/// The longest back-off of a crashing Natro.
const MAX_BACKOFF: Duration = Duration::from_secs(120);
/// How long ending an account's Wine session may take.
const WINESERVER_STOP: Duration = Duration::from_secs(10);
/// Setting up a new Wine prefix: the first boot is slow, the rest quick.
const WINEBOOT_TIMEOUT: Duration = Duration::from_secs(180);
const WINE_STEP_TIMEOUT: Duration = Duration::from_secs(60);

pub mod library;

/// What survives an image update in the account's copy of Natro.
const PERSISTENT: [&str; 1] = ["settings"];
const SETTINGS: &str = "settings/nm_config.ini";
/// Natro keeps its manual planter cycles in a file of their own.
const MANUAL_PLANTERS: &str = "settings/manual_planters.ini";
const LOG: &str = "settings/debug_log.txt";
/// Natro's session totals in [Status] of `nm_config.ini`, and their names in the statistics. Its
/// gathering and converting times are left out: Natro writes them only when it stops, so the hub
/// times them itself from Natro's status line (`TimeSplit`).
const SESSION_TOTALS: [(&str, &str); 6] = [
    ("SessionBossKills", "bosses"),
    ("SessionViciousKills", "vicious"),
    ("SessionBugKills", "bugs"),
    ("SessionQuestsComplete", "quests"),
    ("SessionPlantersCollected", "planters"),
    ("SessionDisconnects", "disconnects"),
];
/// When Natro last did each timed thing, in [Collect] and friends of `nm_config.ini` (Unix seconds),
/// by the names Fuzzy uses for the same thing, so the statistics count them alike.
const DONE: [(&str, &str); 38] = [
    ("LastClock", "wealth_clock"),
    ("LastAntPass", "ant_pass_dispenser"),
    ("LastRoboPass", "robo_pass_dispenser"),
    ("LastHoneystorm", "honeystorm"),
    ("LastHoneyDis", "honey_dispenser"),
    ("LastTreatDis", "treat_dispenser"),
    ("LastBlueberryDis", "blueberry_dispenser"),
    ("LastStrawberryDis", "strawberry_dispenser"),
    ("LastCoconutDis", "coconut_dispenser"),
    ("LastRoyalJellyDis", "royal_jelly_dispenser"),
    ("LastGlueDis", "glue_dispenser"),
    ("LastBlueBoost", "blue_booster"),
    ("LastRedBoost", "red_booster"),
    ("LastMountainBoost", "mountain_booster"),
    ("LastStockings", "stockings"),
    ("LastWreath", "wreath"),
    ("LastFeast", "feast"),
    ("LastGingerbread", "gingerbread"),
    ("LastSnowMachine", "snow_machine"),
    ("LastCandles", "candles"),
    ("LastSamovar", "samovar"),
    ("LastLidArt", "lid_art"),
    ("LastGummyBeacon", "gummy_beacon"),
    ("LastBugrunLadybugs", "ladybugs"),
    ("LastBugrunRhinoBeetles", "rhino_beetles"),
    ("LastBugrunSpider", "spider"),
    ("LastBugrunMantis", "mantis"),
    ("LastBugrunScorpions", "scorpions"),
    ("LastBugrunWerewolf", "werewolf"),
    ("LastTunnelBear", "tunnel_bear"),
    ("LastKingBeetle", "king_beetle"),
    ("LastStumpSnail", "stump_snail"),
    ("LastCommando", "commando_chick"),
    ("LastCocoCrab", "coconut_crab"),
    ("LastNormalMemoryMatch", "memory_match"),
    ("LastMegaMemoryMatch", "mega_memory_match"),
    ("LastExtremeMemoryMatch", "extreme_memory_match"),
    ("LastStickerPrinter", "sticker_printer"),
];
/// Natro's quest progress in [Quests]: the quest's name, then its tasks, joined by `|`.
const QUESTS: [(&str, &str); 6] = [
    ("PolarQuestProgress", "Polar Bear"),
    ("HoneyQuestProgress", "Honey Bee"),
    ("BlackQuestProgress", "Black Bear"),
    ("BrownQuestProgress", "Brown Bear"),
    ("BuckoQuestProgress", "Bucko Bee"),
    ("RileyQuestProgress", "Riley Bee"),
];
/// Written into the prefix once it is set up; a prefix without it is made again.
const PREFIX_READY: &str = ".beehive-ready";
/// What every Wine process of an account is told: no Mono or Gecko prompts, no desktop menus.
const DLL_OVERRIDES: &str = "mscoree,mshtml=;winemenubuilder.exe=d";

/// The prefix's registry, imported once: no display driver, and Roblox's link handler is our stand-in.
/// Natro reads HKCR\roblox, which Wine serves from HKLM\Software\Classes.
const REGISTRY: &str = r#"Windows Registry Editor Version 5.00

[HKEY_CURRENT_USER\Software\Wine\Drivers]
"Graphics"="null"

[HKEY_LOCAL_MACHINE\Software\Classes\roblox]
@="URL:Roblox Protocol"
"URL Protocol"=""

[HKEY_LOCAL_MACHINE\Software\Classes\roblox\shell\open\command]
@="\"C:\\beehive\\RobloxPlayerBeta.exe\" \"%1\""
"#;

#[derive(Clone)]
pub struct NatroPaths {
    /// Natro and our bridge as the image carries them: `app/` and `bin/`.
    pub image: PathBuf,
    /// Our Wine build (`bin/wine`, `bin/wineserver`).
    pub wine: PathBuf,
    /// The account's own: `app/` (Natro, with its settings) and `prefix/` (Wine).
    pub home: PathBuf,
    /// Patterns and paths the user uploaded, for every account (`library.rs`).
    pub library: PathBuf,
}

impl NatroPaths {
    pub fn app(&self) -> PathBuf {
        self.home.join("app")
    }

    pub fn prefix(&self) -> PathBuf {
        self.home.join("prefix")
    }

    fn wine_bin(&self, name: &str) -> String {
        self.wine.join("bin").join(name).display().to_string()
    }
}

/// What a line from beehive-natro.exe asks of the account.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    Join(String),
    GameStopped,
    /// Natro did not find its hive and will reset (patches/natro 0006).
    Lost(Lost),
    Nothing,
}

/// Where Natro was when it did not find its hive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// Back from a field, with the pollen still to convert.
    Walk,
    /// Just after a reset, which should have put it at the hive.
    Reset,
}

impl Lost {
    /// What the event says; the dashboard explains the picture beside it.
    pub fn text(self) -> &'static str {
        match self {
            Lost::Walk => "walked back but did not see the Make Honey prompt, so it resets instead of converting.",
            Lost::Reset => "reset but did not see its hive afterwards, so it resets again.",
        }
    }
}

#[derive(Default)]
struct Seen {
    run_state: Option<RunState>,
    status: String,
    split: TimeSplit,
}

/// What Natro's status line says it is busy with, when that is gathering or converting.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Task {
    Gather,
    Convert,
}

/// The task in a status line such as `Gathering: Sunflower Limit 15 - ...`. Natro also says when
/// a task ended (`Gathering: Ended ...`, `Converting: Backpack Emptied ...`): that is no task.
fn task_of(status: &str) -> Option<Task> {
    let (state, rest) = status.split_once(": ")?;
    match state {
        "Gathering" if !rest.starts_with("Ended") => Some(Task::Gather),
        "Converting" if !rest.contains("Emptied") && !rest.contains("Refreshed") => Some(Task::Convert),
        _ => None,
    }
}

/// Seconds Natro gathered and converted since it started, timed by the hub from its status line
/// while it runs (not while paused). Natro's own totals reach its settings file only on Stop.
#[derive(Debug, Default)]
struct TimeSplit {
    gather: u64,
    convert: u64,
    task: Option<Task>,
    running: bool,
    /// Counted up to here.
    since: u64,
}

impl TimeSplit {
    /// Count the time up to `now` for what Natro was doing until then.
    fn settle(&mut self, now: u64) {
        let seconds = now.saturating_sub(self.since);
        self.since = now;
        match self.task.filter(|_| self.running) {
            Some(Task::Gather) => self.gather += seconds,
            Some(Task::Convert) => self.convert += seconds,
            None => {}
        }
    }

    fn status(&mut self, now: u64, status: &str) {
        self.settle(now);
        self.task = task_of(status);
    }

    fn running(&mut self, now: u64, running: bool) {
        self.settle(now);
        self.running = running;
    }

    /// `gather_seconds` and `convert_seconds` up to `now`, as the statistics name them.
    fn totals(&mut self, now: u64) -> [(String, u64); 2] {
        self.settle(now);
        [("gather_seconds".into(), self.gather), ("convert_seconds".into(), self.convert)]
    }
}

pub struct Natro {
    pub paths: NatroPaths,
    /// What every Wine process of this account gets: inherited variables, the prefix, the sockets.
    env: BTreeMap<String, String>,
    events: Arc<Events>,
    pub proc: Arc<Managed>,
    lines: Mutex<Option<mpsc::Receiver<String>>>,
    seen: Mutex<Seen>,
}

impl Natro {
    /// `sockets` are the BEEHIVE_ variables the patched Wine reads: capture and control sockets, resolution.
    pub fn new(
        paths: NatroPaths,
        inherited: BTreeMap<String, String>,
        sockets: [(&str, String); 3],
        events: Arc<Events>,
    ) -> Natro {
        let mut env = inherited;
        env.insert("WINEPREFIX".into(), paths.prefix().display().to_string());
        env.insert("WINEDEBUG".into(), "-all".into());
        env.insert("WINEDLLOVERRIDES".into(), DLL_OVERRIDES.into());
        for (key, value) in sockets {
            env.insert(key.into(), value);
        }
        let (proc, lines) = Managed::talking("macro", Arc::clone(&events), MAX_BACKOFF);
        Natro { paths, env, events, proc, lines: Mutex::new(Some(lines)), seen: Mutex::default() }
    }

    pub fn env(&self) -> BTreeMap<String, String> {
        self.env.clone()
    }

    /// The bridge's lines, for the one task that acts on them (`account::ipc::natro_lines`).
    pub fn take_lines(&self) -> Option<mpsc::Receiver<String>> {
        lock(&self.lines).take()
    }

    /// `None` while Natro isn't up.
    pub fn run_state(&self) -> Option<RunState> {
        if !self.proc.running() {
            return None;
        }
        lock(&self.seen).run_state
    }

    /// Natro's own status line, e.g. "Gathering: Sunflower".
    pub fn status(&self) -> String {
        if !self.proc.running() {
            return String::new();
        }
        lock(&self.seen).status.clone()
    }

    /// What the dashboard shows of it beside the account.
    pub fn summary(&self) -> Value {
        json!({"status": Some(self.status()).filter(|s| !s.is_empty())})
    }

    /// Take in one line from beehive-natro.exe.
    pub fn heard(&self, line: &str) -> Heard {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut seen = lock(&self.seen);
        let now = unix_secs();
        match (word, rest) {
            // Natro is up and takes Start (it says so once its Start button is on; a Start before that is
            // dropped, and the hub waited a minute to send it again), or it is back after its Stop reloaded it
            ("state", "ready" | "stopped") | ("reload", _) => seen.run_state = Some(RunState::Stopped),
            ("state", "starting") => seen.run_state = Some(RunState::Starting),
            ("state", "running") => seen.run_state = Some(RunState::Running),
            ("state", "paused") => seen.run_state = Some(RunState::Paused),
            ("status", text) => {
                seen.status = text.chars().take(200).collect();
                seen.split.status(now, text);
            }
            ("game", "stop") => return Heard::GameStopped,
            ("lost", "walk") => return Heard::Lost(Lost::Walk),
            ("lost", "reset") => return Heard::Lost(Lost::Reset),
            ("game", join) if join.starts_with("join ") => return Heard::Join(join["join ".len()..].to_string()),
            ("exit" | "error", _) => self.events.add("macro.event", json!({"title": "Natro", "text": line})),
            _ => {}
        }
        let running = seen.run_state == Some(RunState::Running);
        seen.split.running(now, running);
        Heard::Nothing
    }

    // ---- process ----

    pub async fn start(&self) {
        if self.proc.want() {
            return;
        }
        if let Err(error) = self.prepare().await {
            tracing::warn!("Natro could not be set up in {}: {error}", self.paths.home.display());
            self.events.add("macro.failed", json!({"error": error}));
            return;
        }
        *lock(&self.seen) = Seen::default();
        let app = windows_path(&self.paths.app());
        let wine = self.paths.wine_bin("wine");
        self.proc.configure(&[&wine, r"C:\beehive\beehive-natro.exe", &app], self.env(), Some(self.paths.home.clone()));
        self.proc.start();
    }

    /// Stop Natro and end the account's Wine session with it: nothing is left running.
    pub async fn stop(&self) {
        self.proc.stop().await;
        let _ = self.wine(&self.paths.wine_bin("wineserver"), &["-k"], WINESERVER_STOP).await;
        *lock(&self.seen) = Seen::default();
    }

    /// One of start, pause (which also resumes) and stop, as Natro's own buttons do them.
    pub async fn command(&self, action: &str) -> Value {
        let line = match action {
            "start" | "stop" | "pause" => action,
            "resume" => "pause",
            _ => return json!({"ok": false, "error": "Natro has no such command."}),
        };
        if self.proc.send(line).await {
            json!({"ok": true})
        } else {
            json!({"ok": false, "error": "Natro is not running."})
        }
    }

    /// Natro's copy and the account's Wine prefix, made once and after an image update.
    async fn prepare(&self) -> Result<(), String> {
        let (src, app, events) = (self.paths.image.join("app"), self.paths.app(), Arc::clone(&self.events));
        let library = self.paths.library.clone();
        blocking(move || install(&src, &app, &PERSISTENT, &events).and_then(|()| library::apply(&library, &app)))
            .await
            .map_err(|e| format!("copying Natro: {e}"))?;
        let prefix = self.paths.prefix();
        if !prefix.join(PREFIX_READY).exists() {
            self.events.add("macro.setup", json!({"text": "Setting up Wine for Natro (once per account)"}));
            let _ = fs::remove_dir_all(&prefix); // half made by a setup that did not finish
            fs::create_dir_all(&self.paths.home).map_err(|e| e.to_string())?;
            let wine = self.paths.wine_bin("wine");
            self.wine(&wine, &["wineboot", "-i"], WINEBOOT_TIMEOUT).await?;
            let reg = self.paths.home.join("beehive.reg");
            fs::write(&reg, REGISTRY).map_err(|e| e.to_string())?;
            self.wine(&wine, &["reg", "import", &windows_path(&reg)], WINE_STEP_TIMEOUT).await?;
            self.wine(&self.paths.wine_bin("wineserver"), &["-w"], WINE_STEP_TIMEOUT).await?;
            fs::write(prefix.join(PREFIX_READY), "").map_err(|e| e.to_string())?;
        }
        // The bridge under both its names, copied at every start so an image update brings the new
        // one. Not linked: Wine names a process after the file a link points to, and Natro looks for
        // its game window by the process name RobloxPlayerBeta.exe.
        let dir = prefix.join("drive_c/beehive");
        let bridge = self.paths.image.join("bin/beehive-natro.exe");
        blocking(move || {
            fs::create_dir_all(&dir)?;
            for name in ["beehive-natro.exe", "RobloxPlayerBeta.exe"] {
                let _ = fs::remove_file(dir.join(name)); // an old link, or last start's copy
                fs::copy(&bridge, dir.join(name))?;
            }
            Ok::<(), std::io::Error>(())
        })
        .await
        .map_err(|e| format!("copying Natro's bridge: {e}"))
    }

    /// Run one Wine program for this account and wait for it.
    async fn wine(&self, program: &str, args: &[&str], timeout: Duration) -> Result<(), String> {
        let run = Command::new(program)
            .args(args)
            .env_clear()
            .envs(&self.env)
            .current_dir(&self.paths.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(timeout, run).await {
            Ok(Ok(out)) if out.status.success() => Ok(()),
            Ok(Ok(out)) => {
                let err = String::from_utf8_lossy(&out.stderr);
                Err(format!("{} {}: {}", program, args.join(" "), err.trim().chars().take(300).collect::<String>()))
            }
            Ok(Err(e)) => Err(format!("{program}: {e}")),
            Err(_) => Err(format!("{program} {} took too long", args.join(" "))),
        }
    }

    // ---- settings and log ----

    /// Natro's settings as it reads them: every key of `nm_config.ini` and `manual_planters.ini`, numbers
    /// as numbers. Blocking.
    pub fn settings(&self) -> Map<String, Value> {
        read_settings(&self.paths.app())
    }

    /// Change one setting; Natro takes it in when it next starts. Blocking.
    pub fn set(&self, key: &str, value: &Value) -> Result<(), String> {
        write_setting(&self.paths.app(), key, value)
    }

    /// The last lines of Natro's own log. Blocking.
    pub fn log(&self, limit: usize) -> Vec<String> {
        tail(&self.paths.app().join(LOG), limit)
    }

    // ---- the same, as the Macro tab and the statistics ask for them ----

    /// Natro reads its settings when it starts: while it runs, a change would be lost.
    pub fn settings_locked(&self) -> bool {
        self.proc.want()
    }

    /// Every setting in its file, whether they can be changed now, and the patterns the user
    /// uploaded, which the pattern lists offer beside Natro's own.
    pub async fn settings_page(&self) -> Value {
        let locked = self.settings_locked();
        let paths = self.paths.clone();
        blocking(move || {
            let library = library::list(&paths.library, &paths.image.join("app"));
            let settings = read_settings(&paths.app());
            json!({"ok": true, "macro": "natro", "settings": settings, "locked": locked, "patterns": library["patterns"]})
        })
        .await
    }

    /// One change from the Macro tab: `{"key", "value"}`.
    pub async fn set_from(&self, body: &Value) -> Value {
        let (key, value, app) =
            (body["key"].as_str().unwrap_or("").to_owned(), body["value"].clone(), self.paths.app());
        match blocking(move || write_setting(&app, &key, &value)).await {
            Ok(()) => json!({"ok": true}),
            Err(error) => json!({"ok": false, "error": error}),
        }
    }

    pub async fn logs(&self, limit: usize) -> Value {
        let path = self.paths.app().join(LOG);
        json!({"ok": true, "logs": blocking(move || tail(&path, limit)).await})
    }

    /// Natro's planters and quests mean something while it is off too; its file is read, never written.
    pub async fn latest_report(&self) -> Report {
        let app = self.paths.app();
        let mut report = blocking(move || report(&app)).await;
        report.totals.extend(lock(&self.seen).split.totals(unix_secs()));
        report
    }
}

/// Natro's settings in its app folder `app`, as it reads them: every key of `nm_config.ini` and
/// `manual_planters.ini`, numbers as numbers. Blocking.
fn read_settings(app: &Path) -> Map<String, Value> {
    let read = |file| read_ini(&fs::read_to_string(app.join(file)).unwrap_or_default());
    let mut settings = read(SETTINGS);
    settings.extend(read(MANUAL_PLANTERS));
    settings
}

/// Change one setting in the app folder `app`; Natro takes it in when it next starts. Blocking.
fn write_setting(app: &Path, key: &str, value: &Value) -> Result<(), String> {
    let value = ini_value(value)?;
    if !is_key(key) {
        return Err("Natro has no setting by that name.".into());
    }
    let path = app.join(file_of(key));
    let text = fs::read_to_string(&path).unwrap_or_default();
    fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    fs::write(&path, set_ini(&text, key, &value)).map_err(|e| format!("Could not save Natro's settings: {e}"))
}

/// What Natro keeps about its game in its settings file in the app folder `app`, as the statistics
/// name it: its session's totals (`history::TOTALS`), when it last did each timed thing, its
/// planters and its quests. Natro writes the file as it plays; reading it while Natro runs is
/// safe. Blocking.
pub fn report(app: &Path) -> Report {
    let ini = read_ini(&fs::read_to_string(app.join(SETTINGS)).unwrap_or_default());
    let number = |key: &str| ini.get(key).and_then(Value::as_i64).and_then(|n| u64::try_from(n).ok());
    let text = |key: &str| short_text(ini.get(key)?).filter(|t| t != "None" && t != "Unknown");
    let named = |pairs: &[(&str, &str)]| -> BTreeMap<String, u64> {
        pairs.iter().filter_map(|(natro, ours)| Some((ours.to_string(), number(natro)?))).collect()
    };
    let mut done = named(&DONE);
    done.retain(|_, t| *t > 1_000_000_000);
    let planters = (1..=3)
        .filter_map(|i| {
            let ready_at = number(&format!("PlanterHarvestTime{i}")).filter(|t| *t < i32::MAX as u64);
            Some(Planter {
                name: text(&format!("PlanterName{i}"))?,
                field: text(&format!("PlanterField{i}"))?,
                ready_at,
            })
        })
        .collect();
    let quests = QUESTS
        .iter()
        .filter_map(|(key, giver)| {
            let progress = ini.get(*key)?.as_str()?;
            let lines: Vec<String> =
                progress.split('|').filter_map(|line| short_text(&Value::from(line))).take(8).collect();
            (!lines.is_empty() && lines[0] != "Unknown").then(|| Quest { giver: giver.to_string(), lines })
        })
        .collect();
    Report { totals: named(&SESSION_TOTALS), done, planters, quests, ..Report::default() }
}

/// A Unix path as Wine shows it to Windows programs (Z: is the root).
pub fn windows_path(path: &Path) -> String {
    format!("Z:{}", path.display().to_string().replace('/', "\\"))
}

/// The file a setting lives in: the manual planter cycles (`MSlot1Cycle1Planter`) have their own.
fn file_of(key: &str) -> &'static str {
    if key.starts_with("MSlot") || key == "MHarvestInterval" { MANUAL_PLANTERS } else { SETTINGS }
}

/// A setting name as Natro writes them (`FieldName1`, `HiveSlot`).
fn is_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && key.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A value as one INI line holds it: switches are 1 or 0, text has no line breaks.
fn ini_value(value: &Value) -> Result<String, String> {
    let text = match value {
        Value::Bool(on) => if *on { "1" } else { "0" }.to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return Err("A Natro setting is a switch, a number or text.".into()),
    };
    if text.len() > 512 || text.chars().any(char::is_control) {
        return Err("That value is too long or has line breaks.".into());
    }
    Ok(text)
}

/// `key=value` lines, sections ignored, as Natro's own `nm_ReadIni` reads them.
pub fn read_ini(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') || line.starts_with(';') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = match value.parse::<i64>() {
                Ok(n) => Value::from(n),
                Err(_) => Value::from(value),
            };
            out.insert(key.to_owned(), value);
        }
    }
    out
}

/// `text` with `key` set to `value`: in place when the key is there, else at the end.
/// Natro rewrites the file into its sections when it next starts.
pub fn set_ini(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((k, _)) if k.trim() == key && !found => {
                found = true;
                format!("{key}={value}")
            }
            _ => line.to_owned(),
        })
        .collect();
    if !found {
        lines.push(format!("{key}={value}"));
    }
    lines.join("\r\n") + "\r\n"
}

/// The last `limit` lines of a file that may be large, reading only its end.
fn tail(path: &Path, limit: usize) -> Vec<String> {
    let Ok(mut file) = fs::File::open(path) else { return Vec::new() };
    let size = file.metadata().map_or(0, |m| m.len());
    let _ = file.seek(SeekFrom::Start(size.saturating_sub(64 * 1024)));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(limit)..].iter().map(ToString::to_string).collect()
}

#[cfg(test)]
mod tests;
