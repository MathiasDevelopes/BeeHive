//! One Roblox account: its own small Wayland desktop, its Roblox client, and its macro.
//!
//! An account is always in one phase, worked out from what is on disk and what
//! the user asked for, never from a mode someone set:
//!
//! * `stopped`  the user switched the account off
//! * `waiting`  no Roblox build downloaded yet (the hub is fetching one)
//! * `sign_in`  no saved session: Roblox's sign-in is on the screen for the user,
//!   over the live screen in the browser
//! * `ready`    signed in and the macro is off: Roblox is not running
//! * `playing`  the user started the macro: Roblox runs in Bee Swarm Simulator,
//!   and once the game is in, the macro runs
//! * `blocked`  something only a BeeHive update can fix; `problem` says what
//!
//! The macro decides what happens in the game, the hub decides which processes
//! run. Starting the macro opens the game; the macro asking for a rejoin or a
//! new server goes through the hub (hub.sock or the Natro bridge, `ipc.rs`), which
//! sends the link straight into the running client (Cordial's `join`) and restarts
//! the client only if that does not land. Stopping the macro closes the game.
//!
//! The account runs one macro, Fuzzy Macro or Natro Macro (`macros.rs`), chosen while
//! the macro is off. Fuzzy runs from `ready` on, so its settings can be changed from
//! the dashboard; Natro runs only while `playing` and its settings are a file.
//!
//! The desktop (sway, headless, on the GPU when there is one) stays up while the
//! account is on. The macro reads frames from it (beehive-capture) and sends input
//! into Roblox through Cordial's control socket, so there is no X server anywhere.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::config::Config;
use crate::cordial::{self, RuntimeControl};
use crate::fuzzy::{CALL_TIMEOUT, Macro, MacroPaths};
use crate::history::{History, Report, Sample};
use crate::ipc;
use crate::macros::{MacroKind, RunState};
use crate::natro::{self, Natro, NatroPaths};
use crate::procs::{Events, Managed};
use crate::roblox::Builds;
use crate::stats::{Stats, cpu_and_memory};
use crate::util::{AbortOnDrop, blocking, lock, random_hex, round};

mod desktop;
mod game;

pub use desktop::{directx, graphics, ppm_to_jpeg, render_node};
pub use game::{HoverTimes, hover_while_loading};

const TICK: Duration = Duration::from_secs(3);
/// A join sent into the running client must land within this, or the client restarts.
const JOIN_GRACE: Duration = Duration::from_secs(90);
/// How long the game stays closed after the macro closes it, waiting for its next ask.
pub const MACRO_HOLD: Duration = Duration::from_secs(300);
/// After Start, how long the macro has to open the game before the hub does.
const MACRO_OPENS: Duration = Duration::from_secs(60);
/// The macro is asked to start at most this often.
const START_EVERY: Duration = Duration::from_secs(30);
/// A game that has not loaded this long after Roblox started is restarted (`check_loaded`).
pub const LOAD_TIME: Duration = Duration::from_secs(90);
/// From this long after Roblox started, its log is read for a join the engine dropped (`check_loaded`).
const DROP_CHECK_AFTER: Duration = Duration::from_secs(10);
/// At most this long after Roblox starts, the pointer hovers over the game (`hover_while_loading`)...
const HOVER_FOR: Duration = Duration::from_secs(180);
/// ...and until this long after Cordial reports the join (it reports it as the join starts).
const HOVER_AFTER_JOIN: Duration = Duration::from_secs(30);
/// How long a game client gets to save and exit before it is killed.
const CLIENT_GRACE: Duration = Duration::from_secs(8);
/// What sway prints when the GPU it was given can't draw.
const NO_RENDERER: &str = "Failed to create renderer";
/// A macro's report for the statistics counts for this long; then the macro is taken to have stopped reporting.
const REPORT_FRESH: Duration = Duration::from_secs(180);
/// What Mesa's EGL prints when the driver it was told to use (on Windows: d3d12) can't start.
const NO_DIRECTX: &str = "failed to create dri2 screen";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Stopped,
    Waiting,
    SignIn,
    Ready,
    Playing,
    Blocked,
}

/// What an account is doing, as one word for the dashboard to colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Doing {
    Stopped,
    Blocked,
    Waiting,
    SignIn,
    Ready,
    Opening,
    Joining,
    Rejoining,
    Starting,
    Running,
    Paused,
}

impl Doing {
    /// The word a statistics sample keeps.
    pub fn as_str(self) -> &'static str {
        match self {
            Doing::Stopped => "stopped",
            Doing::Blocked => "blocked",
            Doing::Waiting => "waiting",
            Doing::SignIn => "sign_in",
            Doing::Ready => "ready",
            Doing::Opening => "opening",
            Doing::Joining => "joining",
            Doing::Rejoining => "rejoining",
            Doing::Starting => "starting",
            Doing::Running => "running",
            Doing::Paused => "paused",
        }
    }
}

/// What an account is doing: the word, and what the dashboard says about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Activity {
    pub key: Doing,
    pub label: String,
}

/// What is kept in /data/hub/accounts.json for an account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    pub slot: u16,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The user's Start/Stop: persisted, so a restarted container picks up where it was.
    #[serde(default)]
    pub macro_on: bool,
    /// The profile was pinned to an older build because a newer one would not load.
    #[serde(default)]
    pub auto_pinned: bool,
    /// Which macro plays this account.
    #[serde(rename = "macro", default)]
    pub macro_kind: MacroKind,
}

fn yes() -> bool {
    true
}

/// A join sent into the running client, waiting to land.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingJoin {
    pub joins: u64,
    pub deadline: Instant,
}

/// What the account's loop and its commands share. Never held across an await.
pub(crate) struct State {
    pub record: Record,
    pub phase: Phase,
    pub problem: Option<String>,
    /// Where the next game start goes; `None` means Bee Swarm Simulator.
    pub join_link: Option<String>,
    /// The desktop could not draw on the GPU; it runs on the CPU instead.
    pub gpu_failed: bool,
    pub sign_in_requested: bool,
    pub join: Option<PendingJoin>,
    /// The macro closed the game and will ask for it again before this.
    pub held_until: Option<Instant>,
    /// The macro's run state at the last tick.
    pub macro_was: Option<RunState>,
    /// When the hub last told the macro to start.
    pub start_sent: Option<Instant>,
    /// The Roblox start whose loading was checked (`check_loaded`).
    pub load_checked: Option<Instant>,
    /// The macro's last report for the statistics, and when it came.
    pub macro_report: Option<(Instant, Report)>,
    /// (when, CPU seconds used) at the last sample, for the CPU of the minute.
    pub last_cpu: Option<(u64, f64)>,
    /// When the macro last did each timed thing, to see it do one again.
    pub last_done: BTreeMap<String, u64>,
    /// The macro's last report, for what the game is up to now.
    pub game_now: Report,
    hover: Option<AbortHandle>,
    vnc_viewers: u32,
    vnc_idle: Option<AbortHandle>,
}

impl State {
    pub(crate) fn held(&self) -> bool {
        self.held_until.is_some_and(|t| Instant::now() < t)
    }

    fn start_sent_long_ago(&self) -> bool {
        self.start_sent.is_none_or(|t| t.elapsed() > START_EVERY)
    }
}

pub type OnChange = Box<dyn Fn() + Send + Sync>;

pub struct Account {
    cfg: Arc<Config>,
    pub name: String,
    pub slot: u16,
    builds: Arc<Builds>,
    /// Persists the record (the hub writes accounts.json). Never called with `state` locked.
    on_change: OnChange,
    pub events: Arc<Events>,
    pub run_dir: PathBuf,
    pub profile: String,
    pub profile_dir: PathBuf,
    pub vnc_port: u16,
    pub desktop: Arc<Managed>,
    pub vnc: Arc<Managed>,
    pub audio: Arc<Managed>,
    pub seat: Arc<Managed>,
    pub capture: Arc<Managed>,
    pub roblox: Arc<Managed>,
    pub control: Arc<RuntimeControl>,
    pub fuzzy: Macro,
    pub natro: Natro,
    pub history: History,
    pub(crate) ipc_token: String,
    state: Mutex<State>,
    started: Instant,
    wake: Notify,
    tasks: Mutex<Vec<AbortHandle>>,
}

fn make_private_dir(path: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

impl Account {
    pub fn new(cfg: Arc<Config>, record: Record, builds: Arc<Builds>, on_change: OnChange) -> Arc<Account> {
        let events = Arc::new(Events::default());
        let run_dir = cfg.run.join(&record.name);
        let profile = record.name.clone();
        let profile_dir = cfg.profile_dir(&profile);
        let roblox =
            Managed::build("roblox", Arc::clone(&events), true, Duration::from_secs(60), Some(cordial::watch_line));
        let ipc_token = random_hex(32);
        let xdg_runtime = run_dir.join("xdg");
        let devctl_socket = run_dir.join("devctl.sock");
        let account_dir = cfg.data.join("accounts").join(&record.name);
        // what the macros inherit: the hub's allowed environment and the image's PATH
        let mut macro_env = cfg.child_env.clone();
        macro_env.insert("PATH".into(), cfg.path.clone());
        let fuzzy = Macro::new(
            MacroPaths {
                src: cfg.fuzzy_src.clone(),
                app: account_dir.join("macro"),
                run_dir: run_dir.clone(),
                xdg_runtime,
                devctl_socket: devctl_socket.clone(),
                python: cfg.fuzzy_python.clone(),
            },
            (cfg.width, cfg.height),
            ipc_token.clone(),
            macro_env.clone(),
            Arc::clone(&events),
        );
        let natro = Natro::new(
            NatroPaths {
                image: cfg.natro_dir.clone(),
                wine: cfg.wine_dir.clone(),
                home: account_dir.join("natro"),
                library: cfg.data.join("natro"),
            },
            macro_env,
            [
                ("BEEHIVE_CAPTURE_SOCKET", fuzzy.capture_socket.display().to_string()),
                ("BEEHIVE_DEVCTL_SOCKET", devctl_socket.display().to_string()),
                ("BEEHIVE_RESOLUTION", format!("{}x{}", cfg.width, cfg.height)),
            ],
            Arc::clone(&events),
        );
        Arc::new(Account {
            name: record.name.clone(),
            slot: record.slot,
            vnc_port: 5900 + record.slot,
            control: RuntimeControl::new(profile_dir.clone(), Arc::clone(&events), Arc::clone(&roblox)),
            desktop: Managed::new("desktop", Arc::clone(&events)),
            vnc: Managed::new("screen", Arc::clone(&events)),
            audio: Managed::new("audio", Arc::clone(&events)),
            seat: Managed::new("seat", Arc::clone(&events)),
            capture: Managed::new("capture", Arc::clone(&events)),
            roblox,
            fuzzy,
            natro,
            history: History::new(account_dir.join("stats")),
            ipc_token,
            state: Mutex::new(State {
                record,
                phase: Phase::Stopped,
                problem: None,
                join_link: None,
                gpu_failed: false,
                sign_in_requested: false,
                join: None,
                held_until: None,
                macro_was: None,
                start_sent: None,
                load_checked: None,
                macro_report: None,
                last_cpu: None,
                last_done: BTreeMap::new(),
                game_now: Report::default(),
                hover: None,
                vnc_viewers: 0,
                vnc_idle: None,
            }),
            started: Instant::now(),
            wake: Notify::new(),
            tasks: Mutex::default(),
            events,
            run_dir,
            profile,
            profile_dir,
            builds,
            on_change,
            cfg,
        })
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub fn record(&self) -> Record {
        self.state().record.clone()
    }

    pub fn phase(&self) -> Phase {
        self.state().phase
    }

    pub fn macro_on(&self) -> bool {
        self.state().record.macro_on
    }

    pub fn macro_kind(&self) -> MacroKind {
        self.state().record.macro_kind
    }

    // ---- the macro, whichever it is ----

    /// `None` while the macro can't be asked.
    pub fn macro_run_state(&self) -> Option<RunState> {
        match self.macro_kind() {
            MacroKind::Fuzzy => self.fuzzy.run_state(),
            MacroKind::Natro => self.natro.run_state(),
        }
    }

    pub fn macro_proc(&self) -> &Arc<Managed> {
        match self.macro_kind() {
            MacroKind::Fuzzy => &self.fuzzy.proc,
            MacroKind::Natro => &self.natro.proc,
        }
    }

    /// start | stop | pause | resume, to whichever macro plays.
    async fn tell_macro(&self, action: &str) -> Value {
        match self.macro_kind() {
            MacroKind::Fuzzy => self.fuzzy.call(action, Value::Null, CALL_TIMEOUT).await,
            MacroKind::Natro => self.natro.command(action).await,
        }
    }

    /// Both macros' processes stopped: the one that plays and one left over from before a switch.
    async fn stop_macros(&self) {
        self.fuzzy.stop().await;
        self.natro.stop().await;
    }

    fn xdg_runtime(&self) -> PathBuf {
        self.run_dir.join("xdg")
    }

    pub fn devctl_socket(&self) -> PathBuf {
        self.run_dir.join("devctl.sock")
    }

    // ---- environment ----

    pub(crate) fn base_env(&self) -> BTreeMap<String, String> {
        const KEEP: [&str; 18] = [
            "LANG",
            "TZ",
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "CORDIAL_SECRET_STORE",
            "CORDIAL_THROTTLE",
            "GSK_RENDERER",
            "GTK_A11Y",
            "NO_AT_BRIDGE",
            // how the graphics loaders find the GPU driver (compose.nvidia.yaml sets these)
            "GBM_BACKEND",
            "GBM_BACKENDS_PATH",
            "__EGL_VENDOR_LIBRARY_DIRS",
            "__GLX_VENDOR_LIBRARY_NAME",
            "VK_ADD_DRIVER_FILES",
            // Windows with two GPUs: which one DirectX draws on (part of its name, e.g. NVIDIA)
            "MESA_D3D12_DEFAULT_ADAPTER_NAME",
        ];
        let mut env: BTreeMap<String, String> =
            KEEP.iter().filter_map(|k| self.cfg.child_env.get(*k).map(|v| (k.to_string(), v.clone()))).collect();
        env.insert("PATH".into(), self.cfg.path.clone());
        env.insert("XDG_RUNTIME_DIR".into(), self.xdg_runtime().display().to_string());
        env
    }

    // ---- lifecycle ----

    pub fn start(self: &Arc<Self>) {
        if let Err(e) = make_private_dir(&self.xdg_runtime()) {
            tracing::error!("{}: cannot create {}: {e}", self.name, self.run_dir.display());
        }
        self.configure_desktop();
        let port = self.vnc_port.to_string();
        self.vnc.configure(
            &["wayvnc", "--output=HEADLESS-1", "--max-fps=15", "127.0.0.1", &port],
            self.wayland_env(),
            None,
        );
        let mut tasks = Vec::new();
        match ipc::serve(self) {
            Ok(task) => tasks.push(task),
            Err(e) => tracing::error!("{}: the macro's socket did not open: {e}", self.name),
        }
        tasks.extend(ipc::natro_lines(self));
        let me = Arc::clone(self);
        tasks.push(tokio::spawn(async move { me.run().await }).abort_handle());
        *lock(&self.tasks) = tasks;
    }

    pub async fn shutdown(&self) {
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
        if let Some(hover) = self.state().hover.take() {
            hover.abort();
        }
        self.stop_macros().await;
        self.stop_roblox().await;
        for proc in [&self.vnc, &self.audio, &self.capture, &self.seat, &self.desktop] {
            proc.stop().await;
        }
        let _ = fs::remove_file(&self.fuzzy.hub_socket);
    }

    pub fn poke(&self) {
        self.wake.notify_one();
    }

    async fn run(self: Arc<Self>) {
        loop {
            // One bad tick must not end the account: a panic is logged and the next tick runs.
            // The tick is a task of its own for that, and stops with this loop.
            let me = Arc::clone(&self);
            let mut tick = AbortOnDrop(tokio::spawn(async move { me.reconcile().await }));
            if let Err(e) = (&mut tick.0).await {
                tracing::error!("account {}: {e}", self.name);
            }
            let _ = tokio::time::timeout(TICK, self.wake.notified()).await;
        }
    }

    pub fn wanted_phase(&self) -> Phase {
        let (enabled, problem, sign_in_requested, macro_on) = {
            let s = self.state();
            (s.record.enabled, s.problem.is_some(), s.sign_in_requested, s.record.macro_on)
        };
        if !enabled {
            Phase::Stopped
        } else if problem {
            Phase::Blocked
        } else if self.builds.installed().is_empty() {
            Phase::Waiting
        } else if sign_in_requested || !cordial::signed_in(&self.profile_dir) {
            Phase::SignIn
        } else if macro_on {
            Phase::Playing
        } else {
            Phase::Ready
        }
    }

    pub async fn reconcile(self: &Arc<Self>) {
        if self.roblox.halt().is_some_and(|h| h.problem == "incompatible") {
            self.roll_back().await;
        }
        let phase = self.wanted_phase();
        let previous = self.phase();
        if phase != previous {
            self.events.add("account.phase", json!({"phase": phase, "previous": previous}));
            self.leave(previous, phase).await;
            self.state().phase = phase;
        }
        if phase == Phase::Stopped || !self.ensure_desktop().await {
            return;
        }
        self.check_directx().await;
        if phase == Phase::SignIn {
            self.ensure_roblox(false).await;
        }
        match self.macro_kind() {
            MacroKind::Fuzzy if matches!(phase, Phase::Ready | Phase::Playing) => {
                self.fuzzy.start().await; // its settings are edited in the dashboard even while it is off
                self.fuzzy.refresh().await;
            }
            MacroKind::Natro if phase == Phase::Playing => self.natro.start().await,
            _ => {}
        }
        if phase == Phase::Playing {
            self.drive_game().await;
        }
        self.state().macro_was = self.macro_run_state();
    }

    async fn leave(&self, phase: Phase, next: Phase) {
        if phase == Phase::Playing {
            self.fuzzy.call("stop", Value::Null, CALL_TIMEOUT).await;
            self.natro.stop().await; // Natro only runs while playing
        }
        if matches!(phase, Phase::SignIn | Phase::Playing) {
            self.stop_roblox().await;
            self.control.forget();
            self.state().join = None;
        }
        if matches!(next, Phase::Stopped | Phase::Waiting | Phase::SignIn | Phase::Blocked) {
            self.stop_macros().await;
        }
        if next == Phase::Stopped {
            for proc in [&self.vnc, &self.audio, &self.capture, &self.seat, &self.desktop] {
                proc.stop().await;
            }
        }
    }

    /// On Windows, a game whose DirectX driver can't start is restarted on the CPU.
    pub(crate) async fn check_directx(&self) {
        let gpu_failed = self.state().gpu_failed;
        if graphics(&self.cfg, gpu_failed) != "directx" || !self.roblox.any_line(NO_DIRECTX) {
            return;
        }
        self.state().gpu_failed = true;
        tracing::warn!("{}: the GPU could not draw the game through DirectX; using the CPU", self.name);
        self.events.add("roblox.gpu_failed", json!({"text": self.roblox.last_lines(15).join("\n")}));
        if self.roblox.want() {
            self.stop_roblox().await; // started again, on the CPU, by this reconcile or the next
        }
    }

    /// What the account is doing. The only place this is decided.
    pub fn activity(&self) -> Activity {
        let (phase, problem, held, joining) = {
            let s = self.state();
            (s.phase, s.problem.clone(), s.held(), s.join.is_some())
        };
        let say = |key, label: &str| Activity { key, label: label.to_owned() };
        match phase {
            Phase::Stopped => return say(Doing::Stopped, "Switched off"),
            Phase::Blocked => {
                return Activity { key: Doing::Blocked, label: problem.unwrap_or_else(|| "Needs attention".into()) };
            }
            Phase::Waiting => return say(Doing::Waiting, "Waiting for Roblox to download"),
            Phase::SignIn => return say(Doing::SignIn, "Sign in to Roblox on the Screen tab"),
            Phase::Ready => return say(Doing::Ready, "Ready: start the macro to open the game"),
            Phase::Playing => {}
        }
        if let Some(halt) = self.roblox.halt() {
            return say(Doing::Blocked, halt.reason);
        }
        if held {
            return say(Doing::Rejoining, "The macro is rejoining");
        }
        if joining {
            return say(Doing::Joining, "Changing server");
        }
        if !self.roblox.running() {
            return say(Doing::Opening, "Opening the game");
        }
        if !self.control.in_game() {
            return say(Doing::Joining, "Joining Bee Swarm Simulator");
        }
        match self.macro_run_state() {
            Some(RunState::Running) => say(Doing::Running, "Macro running"),
            Some(RunState::Paused) => say(Doing::Paused, "Macro paused"),
            _ => say(Doing::Starting, "Starting the macro"),
        }
    }

    // ---- commands ----

    pub fn set_enabled(&self, enabled: bool) {
        {
            let mut s = self.state();
            s.record.enabled = enabled;
            if enabled {
                s.problem = None;
            }
        }
        (self.on_change)();
        self.poke();
    }

    /// The dashboard's Start/Stop: opens the game and runs the macro in it, or ends both.
    pub fn set_macro(&self, on: bool) {
        {
            let mut s = self.state();
            s.record.macro_on = on;
            s.held_until = None;
        }
        (self.on_change)();
        self.events.add(if on { "macro.on" } else { "macro.off" }, Value::Null);
        self.poke();
    }

    /// Pause and resume go straight to the macro; they leave the game as it is.
    pub async fn macro_command(&self, action: &str) -> Value {
        if !self.macro_run_state().is_some_and(RunState::is_active) {
            return json!({"ok": false, "error": "The macro is not running."});
        }
        let result = self.tell_macro(action).await;
        self.events.add(&format!("macro.{action}"), json!({"ok": result["ok"] == true}));
        if self.macro_kind() == MacroKind::Fuzzy {
            self.fuzzy.refresh().await;
        }
        result
    }

    /// Play this account with another macro. Only while the macro is off: one macro per game.
    pub async fn use_macro(&self, kind: MacroKind) -> Result<(), String> {
        {
            let mut s = self.state();
            if s.record.macro_on {
                return Err("Stop the macro first, then switch.".into());
            }
            if s.record.macro_kind == kind {
                return Ok(());
            }
            s.record.macro_kind = kind;
        }
        (self.on_change)();
        self.events.add("macro.switched", json!({"macro": kind.as_str()}));
        self.stop_macros().await; // the next tick starts the one now chosen
        self.poke();
        Ok(())
    }

    /// Start the chosen macro over: its folder for this account (settings, logs, Natro's Wine) is deleted.
    pub async fn reset_macro(&self) -> Result<(), String> {
        let kind = self.macro_kind();
        if self.macro_on() {
            return Err("Stop the macro first, then reset it.".into());
        }
        self.stop_macros().await;
        let dir = match kind {
            MacroKind::Fuzzy => self.fuzzy.paths.app.clone(),
            MacroKind::Natro => self.natro.paths.home.clone(),
        };
        let removed = blocking(move || match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        })
        .await;
        self.events.add("macro.reset", json!({"macro": kind.as_str()}));
        self.poke();
        removed.map_err(|e| format!("Could not delete the macro's folder: {e}"))
    }

    pub fn request_sign_in(&self, wanted: bool) {
        self.state().sign_in_requested = wanted;
        self.poke();
    }

    // ---- state ----

    pub fn processes(&self) -> [(&'static str, &Arc<Managed>); 7] {
        [
            ("desktop", &self.desktop),
            ("roblox", &self.roblox),
            ("macro", self.macro_proc()),
            ("screen", &self.vnc),
            ("audio", &self.audio),
            ("seat", &self.seat),
            ("capture", &self.capture),
        ]
    }

    pub fn process(&self, name: &str) -> Option<&Arc<Managed>> {
        self.processes().into_iter().find(|(n, _)| *n == name).map(|(_, p)| p)
    }

    // ---- statistics (history.rs) ----

    /// The macro's numbers for the statistics (Fuzzy, over hub.sock), kept for the next sample.
    pub fn macro_reported(&self, report: Report) {
        self.state().macro_report = Some((Instant::now(), report));
    }

    /// The honey counter is on the screen: the game runs and the macro plays it.
    pub fn honey_visible(&self) -> bool {
        self.activity().key == Doing::Running
    }

    /// This minute of the account. `honey` is what the hub read off its screen.
    pub async fn sample(&self, t: u64, honey: Option<u64>) -> Sample {
        let doing = self.activity().key;
        let kind = self.macro_kind();
        // Natro's planters and quests mean something while it is off too; its file is read, never written
        let natro_report = if kind == MacroKind::Natro {
            let app = self.natro.paths.app();
            Some(blocking(move || natro::report(&app)).await)
        } else {
            None
        };
        let pids: Vec<u32> = self.processes().into_iter().filter_map(|(_, p)| p.pid()).collect();
        let (cpu_seconds, rss) = blocking(move || cpu_and_memory(pids)).await;
        let restarts = u64::from(self.roblox.restarts());
        let mut s = self.state();
        let report = match kind {
            MacroKind::Fuzzy => s.macro_report.clone().filter(|(at, _)| at.elapsed() < REPORT_FRESH).map(|(_, r)| r),
            MacroKind::Natro => natro_report,
        }
        .unwrap_or_default();
        // a timed thing was done again when its time moved on; the first time seen only says when it was
        let done = report.done.iter().filter(|(k, t)| s.last_done.get(*k).is_some_and(|before| *t > before));
        let done: Vec<String> = done.map(|(k, _)| k.clone()).collect();
        s.last_done.extend(report.done.clone());
        // the processes' CPU time over the minute; it drops when one restarts, and that minute is skipped
        let cpu =
            s.last_cpu.and_then(|(t0, c0)| (t > t0 && cpu_seconds >= c0).then(|| (cpu_seconds - c0) / (t - t0) as f64));
        s.last_cpu = Some((t, cpu_seconds));
        let sample = Sample {
            t,
            state: doing.as_str().to_owned(),
            on: s.record.macro_on,
            honey,
            backpack: report.backpack,
            totals: report.totals.clone(),
            cpu: cpu.map(|c| round(c, 2)),
            rss: (rss > 0).then_some(rss),
            restarts,
            done,
            items: report.items.clone(),
            buffs: report.buffs.clone(),
        };
        s.game_now = report;
        sample
    }

    /// What the account's game is up to now (planters, quests, when things were last done), as of
    /// the last sample.
    pub fn game_now(&self) -> Value {
        self.state().game_now.now()
    }

    /// The snapshot the dashboard shows. Built from what the loop already knows; asks nobody.
    pub fn status(&self, stats: &Stats) -> Value {
        let activity = self.activity();
        let kind = self.macro_kind();
        let run_state = self.macro_run_state();
        let running = self.macro_proc().running();
        let macro_status = match kind {
            MacroKind::Fuzzy => {
                let fuzzy = self.fuzzy.state();
                json!({"status": fuzzy.get("status"), "profile": fuzzy.get("profile"), "version": fuzzy.get("version")})
            }
            MacroKind::Natro => json!({"status": Some(self.natro.status()).filter(|s| !s.is_empty())}),
        };
        let resources: serde_json::Map<String, Value> = self
            .processes()
            .into_iter()
            .filter_map(|(name, p)| p.pid().map(|pid| (name.to_owned(), stats.process(pid))))
            .collect();
        let s = self.state(); // last: everything above locks it too
        let graphics = graphics(&self.cfg, s.gpu_failed);
        json!({
            "name": self.name,
            "phase": s.phase,
            "activity": activity,
            "macro_on": s.record.macro_on,
            "problem": s.problem.clone().or_else(|| self.roblox.halt().map(|h| h.reason.to_owned())),
            "uptime_seconds": self.started.elapsed().as_secs(),
            "graphics": graphics,
            "game": self.control.game(),
            "roblox": {"running": self.roblox.running(), "restarts": self.roblox.restarts(),
                       "pinned": self.pinned(), "join_link": s.join_link},
            "macro": {"kind": kind, "name": kind.title(), "run_state": run_state, "running": running,
                      "status": macro_status["status"], "profile": macro_status.get("profile"),
                      "version": macro_status.get("version")},
            "screen": {"viewers": s.vnc_viewers},
            "resources": resources,
            "honey": self.history.glance(),
            "last_event": self.events.last_seq(),
        })
    }
}

#[cfg(test)]
mod tests;
