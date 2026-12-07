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
use std::io::Cursor;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::config::Config;
use crate::cordial::{self, RuntimeControl, devctl};
use crate::fuzzy::{Macro, MacroPaths};
use crate::ipc;
use crate::macros::MacroKind;
use crate::natro::{Natro, NatroPaths};
use crate::procs::{Events, Managed};
use crate::roblox::Builds;
use crate::stats::Stats;
use crate::util::{AbortOnDrop, blocking, lock, random_hex, wait_for_path};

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
/// What sway prints when the GPU it was given can't draw.
const NO_RENDERER: &str = "Failed to create renderer";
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

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Stopped => "stopped",
            Phase::Waiting => "waiting",
            Phase::SignIn => "sign_in",
            Phase::Ready => "ready",
            Phase::Playing => "playing",
            Phase::Blocked => "blocked",
        }
    }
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
    pub macro_was: Option<&'static str>,
    /// When the hub last told the macro to start.
    pub start_sent: Option<Instant>,
    /// The Roblox start whose loading was checked (`check_loaded`).
    pub load_checked: Option<Instant>,
    hover: Option<AbortHandle>,
    vnc_viewers: u32,
    vnc_idle: Option<AbortHandle>,
}

impl State {
    pub fn held(&self) -> bool {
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
    pub(crate) ipc_token: String,
    state: Mutex<State>,
    started: Instant,
    wake: Notify,
    tasks: Mutex<Vec<AbortHandle>>,
}

/// The first render node this user may open, when the container was given a GPU.
pub fn render_node(dir: &Path) -> Option<String> {
    let mut nodes: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD")))
        .collect();
    nodes.sort();
    let usable = |p: &&PathBuf| {
        nix::unistd::access(p.as_path(), nix::unistd::AccessFlags::R_OK | nix::unistd::AccessFlags::W_OK).is_ok()
    };
    nodes.iter().find(usable).map(|p| p.display().to_string())
}

/// Windows (WSL 2) has no render node: the GPU is `/dev/dxg`, DirectX. Mesa can draw the
/// game's OpenGL ES on it (its d3d12 driver) once it finds WSL's libdxcore and libd3d12.
pub fn directx(device: &Path, libs: &Path) -> bool {
    let usable = nix::unistd::access(device, nix::unistd::AccessFlags::R_OK | nix::unistd::AccessFlags::W_OK).is_ok();
    usable && ["libdxcore.so", "libd3d12.so"].iter().all(|lib| libs.join(lib).exists())
}

/// What draws the game: `gpu` (a render node), `directx` (Windows), `cpu`, or
/// `cpu_fallback` (a render node that could not start the desktop).
pub fn graphics(cfg: &Config, gpu_failed: bool) -> &'static str {
    if gpu_failed {
        "cpu_fallback"
    } else if render_node(&cfg.render_nodes).is_some() {
        "gpu"
    } else if directx(&cfg.directx_device, &cfg.directx_libs) {
        "directx"
    } else {
        "cpu"
    }
}

/// grim's raw frame (PPM) as a JPEG. Blocking.
pub fn ppm_to_jpeg(data: &[u8]) -> Result<Vec<u8>, image::ImageError> {
    let frame = image::load_from_memory_with_format(data, image::ImageFormat::Pnm)?.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode_image(&frame)?;
    Ok(out.into_inner())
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
        let roblox = Managed::build("roblox", events.clone(), true, Duration::from_secs(60), Some(cordial::watch_line));
        let ipc_token = random_hex(32);
        let xdg_runtime = run_dir.join("xdg");
        let fuzzy = Macro::new(
            MacroPaths {
                src: cfg.fuzzy_src.clone(),
                app: cfg.data.join("accounts").join(&record.name).join("macro"),
                run_dir: run_dir.clone(),
                xdg_runtime: xdg_runtime.clone(),
                devctl_socket: run_dir.join("devctl.sock"),
            },
            (cfg.width, cfg.height),
            ipc_token.clone(),
            cfg.fuzzy_python.clone(),
            {
                let mut inherited = cfg.child_env.clone();
                inherited.insert("PATH".into(), cfg.path.clone());
                inherited
            },
            events.clone(),
        );
        let natro = Natro::new(
            NatroPaths {
                image: cfg.natro_dir.clone(),
                wine: cfg.wine_dir.clone(),
                home: cfg.data.join("accounts").join(&record.name).join("natro"),
                library: cfg.data.join("natro"),
            },
            {
                let mut inherited = cfg.child_env.clone();
                inherited.insert("PATH".into(), cfg.path.clone());
                inherited
            },
            [
                ("BEEHIVE_CAPTURE_SOCKET", fuzzy.capture_socket.display().to_string()),
                ("BEEHIVE_DEVCTL_SOCKET", run_dir.join("devctl.sock").display().to_string()),
                ("BEEHIVE_RESOLUTION", format!("{}x{}", cfg.width, cfg.height)),
            ],
            events.clone(),
        );
        Arc::new(Account {
            name: record.name.clone(),
            slot: record.slot,
            vnc_port: 5900 + record.slot,
            control: RuntimeControl::new(profile_dir.clone(), events.clone(), roblox.clone()),
            desktop: Managed::new("desktop", events.clone()),
            vnc: Managed::new("screen", events.clone()),
            audio: Managed::new("audio", events.clone()),
            seat: Managed::new("seat", events.clone()),
            capture: Managed::new("capture", events.clone()),
            roblox,
            fuzzy,
            natro,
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

    /// running | paused | starting | stopping | stopped, or `None` while the macro can't be asked.
    pub fn macro_run_state(&self) -> Option<&'static str> {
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
            MacroKind::Fuzzy => self.fuzzy.call(action, Value::Null, Duration::from_secs(10)).await,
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

    fn wayland_env(&self) -> BTreeMap<String, String> {
        let mut env = self.base_env();
        env.insert("WAYLAND_DISPLAY".into(), "wayland-1".into());
        env
    }

    /// The desktop draws on `node` (a GPU render node), or on the CPU.
    pub(crate) fn desktop_env(&self, node: Option<String>) -> BTreeMap<String, String> {
        let mut env = self.base_env();
        for (k, v) in [
            ("WLR_BACKENDS", "headless"),
            ("WLR_LIBINPUT_NO_DEVICES", "1"),
            ("WLR_HEADLESS_OUTPUTS", "1"),
            ("WLR_NO_HARDWARE_CURSORS", "1"),
            ("WLR_RENDERER", if node.is_some() { "gles2" } else { "pixman" }),
        ] {
            env.insert(k.into(), v.into());
        }
        if let Some(node) = node {
            env.insert("WLR_RENDER_DRM_DEVICE".into(), node);
        }
        env
    }

    pub(crate) fn roblox_env(&self, playing: bool) -> BTreeMap<String, String> {
        let mut env = self.wayland_env();
        let mut set = |k: &str, v: String| {
            env.insert(k.into(), v);
        };
        set("CORDIAL_SECRET_STORE", "file".into());
        set("CORDIAL_THROTTLE", "off".into());
        set("CORDIAL_FRAME_RATE_LIMIT", self.cfg.fps.to_string());
        set("SDL_AUDIODRIVER", "dummy".into());
        // A silent sound server per account. Without one the engine's audio never starts,
        // and Bee Swarm sits on its loading screen waiting for sounds to load.
        set("CORDIAL_AUDIO_HOST", "pulse".into());
        set("PULSE_SERVER", format!("unix:{}", self.run_dir.join("pulse.sock").display()));
        if self.cfg.graphics_backend != "auto" {
            set("CORDIAL_GRAPHICS", self.cfg.graphics_backend.clone());
        }
        let gpu_failed = self.state().gpu_failed;
        if graphics(&self.cfg, gpu_failed) == "directx" {
            // Windows: the desktop has no GPU, so Cordial picks OpenGL ES, and Mesa draws it
            // through DirectX (its d3d12 driver) with WSL's libraries. Mesa only tries d3d12 when
            // asked by name: left to choose, it takes llvmpipe and the game eats every CPU core.
            // Asked by name it has no fallback, so `check_directx` moves the game to the CPU if d3d12 fails.
            set("LD_LIBRARY_PATH", self.cfg.directx_libs.display().to_string());
            set("GALLIUM_DRIVER", "d3d12".into());
        }
        if playing {
            // the game fills the desktop with no title bar, so screen and game coordinates are the same
            set("CORDIAL_TITLE_BAR", "hidden".into());
            // the macro's hands: input goes into the game through this socket, not the compositor
            set("CORDIAL_DEV_CONTROL", "1".into());
            set("CORDIAL_DEV_CONTROL_SOCKET", self.devctl_socket().display().to_string());
            // patches/cordial: signed in, the cold-start join link is ignored; send it again after Home
            set("CORDIAL_DEEPLINK_REPUBLISH_AFTER_HOME_MS", "3000".into());
        } else {
            // the sign-in web view; WebKit's own sandbox needs user namespaces the container doesn't grant
            set("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", "1".into());
        }
        env
    }

    fn write_sway_config(&self) -> std::io::Result<PathBuf> {
        let path = self.run_dir.join("sway.config");
        fs::write(
            &path,
            format!(
                "output HEADLESS-1 resolution {}x{} position 0,0 bg #101418 solid_color\n\
                 default_border none\ndefault_floating_border normal 2\nfocus_follows_mouse no\n\
                 focus_on_window_activation focus\nxwayland disable\nbar {{\n    mode invisible\n}}\n",
                self.cfg.width, self.cfg.height
            ),
        )?;
        Ok(path)
    }

    fn configure_desktop(&self) {
        let config = match self.write_sway_config() {
            Ok(path) => path.display().to_string(),
            Err(e) => {
                tracing::warn!("{}: cannot write the desktop's settings: {e}", self.name);
                return;
            }
        };
        let node = if self.state().gpu_failed { None } else { render_node(&self.cfg.render_nodes) };
        self.desktop.configure(&["sway", "--unsupported-gpu", "-c", &config], self.desktop_env(node), None);
    }

    // ---- lifecycle ----

    pub async fn start(self: &Arc<Self>) {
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
        match ipc::serve(self).await {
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
        for proc in [&self.roblox, &self.vnc, &self.audio, &self.capture, &self.seat, &self.desktop] {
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
            self.fuzzy.call("stop", Value::Null, Duration::from_secs(10)).await;
            self.natro.stop().await; // Natro only runs while playing
        }
        if matches!(phase, Phase::SignIn | Phase::Playing) {
            self.roblox.stop().await;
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

    /// The desktop up, with its seat and capture service. On a GPU that can't draw, it moves to the CPU.
    pub(crate) async fn ensure_desktop(&self) -> bool {
        if self.desktop.running() {
            return true;
        }
        self.desktop.start().await;
        if self.wait_for_desktop().await {
            self.ensure_seat().await;
            self.ensure_capture().await;
            return true;
        }
        if self.state().gpu_failed || !self.desktop.any_line(NO_RENDERER) {
            return false;
        }
        // The GPU is passed in but can't draw (on NVIDIA: driver libraries missing in the container).
        // A desktop on the CPU still works; say so instead of restarting forever.
        self.state().gpu_failed = true;
        tracing::warn!("{}: the GPU could not start the desktop; using the CPU", self.name);
        self.events.add("desktop.gpu_failed", json!({"text": self.desktop.last_lines(15).join("\n")}));
        self.desktop.stop().await;
        self.configure_desktop();
        self.desktop.start().await;
        if self.wait_for_desktop().await {
            self.ensure_seat().await;
            self.ensure_capture().await;
            return true;
        }
        false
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
            self.roblox.stop().await; // started again, on the CPU, by this reconcile or the next
        }
    }

    /// Until the desktop's socket appears, or the desktop says its GPU can't draw.
    async fn wait_for_desktop(&self) -> bool {
        let socket = self.xdg_runtime().join("wayland-1");
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if socket.exists() {
                return true;
            }
            if !self.state().gpu_failed && self.desktop.any_line(NO_RENDERER) {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tracing::warn!("{}: the desktop did not start", self.name);
        false
    }

    /// A PulseAudio server with only a silent sink, on a socket in the account's run directory.
    async fn ensure_audio(&self) -> bool {
        let sock = self.run_dir.join("pulse.sock");
        if self.audio.running() {
            return true;
        }
        let _ = fs::remove_file(&sock);
        let native = format!("module-native-protocol-unix auth-anonymous=1 socket={}", sock.display());
        let mut env = self.base_env();
        env.insert("HOME".into(), self.run_dir.display().to_string());
        self.audio.configure(
            &[
                "pulseaudio",
                "--daemonize=no",
                "-n",
                "--exit-idle-time=-1",
                "--use-pid-file=no",
                "--realtime=no",
                "--high-priority=no",
                "--log-target=stderr",
                "-L",
                &native,
                "-L",
                "module-null-sink sink_name=beehive",
            ],
            env,
            None,
        );
        self.audio.start().await;
        for _ in 0..50 {
            if sock.exists() {
                return true;
            }
            if !self.audio.want() {
                return false; // it could not be started at all
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        false
    }

    /// A virtual keyboard and pointer on the desktop's seat, before Roblox connects.
    ///
    /// A headless desktop has no input devices, so Roblox is told there is no
    /// keyboard or mouse, and Bee Swarm's control script fails at start-up.
    pub(crate) async fn ensure_seat(&self) -> bool {
        if !self.seat.want() {
            self.seat.configure(&["beehive-seat"], self.wayland_env(), None);
            self.seat.start().await;
        }
        for _ in 0..25 {
            if self.seat.any_line("are on the seat") {
                return true;
            }
            if !self.seat.want() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tracing::warn!("{}: the desktop has no keyboard or pointer; games may not start", self.name);
        false
    }

    /// The service the macro reads the screen through: one desktop connection, kept open.
    ///
    /// Starting grim for every picture cost more CPU than the picture itself.
    async fn ensure_capture(&self) {
        if self.capture.want() {
            return;
        }
        let sock = &self.fuzzy.capture_socket;
        let _ = fs::remove_file(sock); // one left by an earlier run would look like a ready service
        self.capture.configure(&["beehive-capture", &sock.display().to_string()], self.wayland_env(), None);
        self.capture.start().await;
        if !wait_for_path(sock, Duration::from_secs(5)).await {
            tracing::warn!("{}: the screen capture service did not start; the macro uses grim", self.name);
        }
    }

    pub(crate) async fn ensure_roblox(self: &Arc<Self>, playing: bool) {
        if self.roblox.want() {
            return;
        }
        if let Err(e) =
            cordial::apply_flags(&self.profile_dir, &self.cfg.flag_profiles, &self.cfg.graphics_profile, &self.events)
        {
            tracing::warn!("{}: cannot write the game's flags: {e}", self.name);
        }
        if let Err(e) = cordial::apply_shell_settings(&self.cfg.xdg_config()) {
            tracing::warn!("{}: cannot write Cordial's settings: {e}", self.name);
        }
        if !self.ensure_audio().await {
            tracing::warn!("{}: no sound server; the game may not finish loading", self.name);
        }
        let mut argv = vec!["cordial".to_string(), "--profile".into(), self.profile.clone()];
        if playing {
            argv.extend(["--play".into(), "--fullscreen".into()]);
            let link = self.state().join_link.clone();
            match link {
                Some(link) => argv.push(link),
                None => argv.extend(["--place-id".into(), self.cfg.place_id.to_string()]),
            }
        } // otherwise the launcher: sign in, settings
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        self.roblox.configure(&argv, self.roblox_env(playing), Some(self.cfg.data.clone()));
        self.roblox.start().await;
        self.control.watch();
        if playing {
            let control = Arc::clone(&self.control);
            let socket = self.devctl_socket();
            let center = (self.cfg.width / 2, self.cfg.height / 2);
            let hover = tokio::spawn(async move {
                hover_while_loading(
                    &socket,
                    center,
                    || control.in_game(),
                    HOVER_FOR,
                    HOVER_AFTER_JOIN,
                    Duration::from_millis(250),
                )
                .await;
            });
            if let Some(old) = self.state().hover.replace(hover.abort_handle()) {
                old.abort();
            }
        }
    }

    /// One step of `playing`: the game open, the macro started once it is in, joins checked.
    pub(crate) async fn drive_game(self: &Arc<Self>) {
        let state = self.macro_run_state();
        if state.is_none() && self.macro_proc().started_at().is_some_and(|at| at.elapsed() < MACRO_OPENS) {
            return; // the macro is coming up and opens the game itself; opening it now would load it twice
        }
        let (held, stopped_itself, start_due) = {
            let s = self.state();
            let stopped_itself = matches!(s.macro_was, Some("running" | "paused")) && state == Some("stopped");
            (s.held(), stopped_itself, s.start_sent_long_ago())
        };
        if state == Some("stopped") && !stopped_itself && !self.roblox.running() && !held && start_due {
            // The macro opens the game itself: it starts with a rejoin, which claims a hive. Opening the game
            // first only had it closed again a second later and loaded twice. If it does not ask in time, we open it.
            self.start_macro().await;
            self.state().held_until = Some(Instant::now() + MACRO_OPENS);
            return;
        }
        if !held {
            self.ensure_roblox(true).await;
            self.check_loaded().await;
        }
        let join = self.state().join;
        if let Some(join) = join {
            if self.control.joins() > join.joins {
                self.state().join = None; // it landed
            } else if Instant::now() > join.deadline {
                self.events.add("roblox.join_restart", json!({"reason": "the server change did not land"}));
                self.state().join = None;
                self.roblox.stop().await; // the next tick starts it on join_link
            }
        }
        if stopped_itself {
            // the macro stopped by itself (its own timer, an error): that ends the session, as Stop would
            self.events.add("macro.stopped", json!({"by": "macro"}));
            self.set_macro(false);
        } else if state == Some("stopped") && self.control.in_game() {
            let due = {
                let s = self.state();
                !s.held() && s.start_sent_long_ago()
            };
            if due {
                self.start_macro().await; // the game is in: now the macro
            }
        }
    }

    /// Restart a game that will never finish loading, once per start.
    ///
    /// On some cold starts the engine joins the server from its home screen before Cordial has started
    /// its app shell; starting the shell then tears that join down halfway, and the client waits on
    /// "Joining server" forever (see `cordial::Load::Dropped`). A second start does not race the same
    /// way: Restart game always got in. The engine's log shows the dropped join within seconds; a game
    /// that is simply not loaded after `LOAD_TIME` is restarted too.
    pub(crate) async fn check_loaded(&self) {
        let Some(started) = self.roblox.started_at() else { return };
        if !self.roblox.running() || self.state().load_checked == Some(started) || started.elapsed() < DROP_CHECK_AFTER
        {
            return;
        }
        let since = SystemTime::now() - started.elapsed();
        let profile = self.profile_dir.clone();
        let load = blocking(move || cordial::game_load(&profile, since)).await;
        let timed_out = started.elapsed() >= LOAD_TIME;
        let restart = load == cordial::Load::Dropped || (timed_out && load == cordial::Load::Loading);
        if load == cordial::Load::Loaded || restart || timed_out {
            self.state().load_checked = Some(started); // decided for this start
        }
        if restart {
            let reason = if load == cordial::Load::Dropped { "dropped_join" } else { "timeout" };
            let seconds = started.elapsed().as_secs();
            self.events.add("roblox.stuck_loading", json!({"reason": reason, "seconds": seconds}));
            self.roblox.stop().await; // the next tick starts it again, on the same link
        }
    }

    async fn start_macro(&self) {
        self.state().start_sent = Some(Instant::now());
        let result = self.tell_macro("start").await;
        self.events.add("macro.started", json!({"ok": result["ok"] == true, "error": result.get("error")}));
    }

    /// What the account is doing, as one key and the words the dashboard shows. The only place this is decided.
    pub fn activity(&self) -> (&'static str, String) {
        let (phase, problem, held, joining) = {
            let s = self.state();
            (s.phase, s.problem.clone(), s.held(), s.join.is_some())
        };
        let say = |key, label: &str| (key, label.to_string());
        match phase {
            Phase::Stopped => return say("stopped", "Switched off"),
            Phase::Blocked => return ("blocked", problem.unwrap_or_else(|| "Needs attention".into())),
            Phase::Waiting => return say("waiting", "Waiting for Roblox to download"),
            Phase::SignIn => return say("sign_in", "Sign in to Roblox on the Screen tab"),
            Phase::Ready => return say("ready", "Ready: start the macro to open the game"),
            Phase::Playing => {}
        }
        if let Some(halt) = self.roblox.halt() {
            return say("blocked", halt.reason);
        }
        if held {
            return say("rejoining", "The macro is rejoining");
        }
        if joining {
            return say("joining", "Changing server");
        }
        if !self.roblox.running() {
            return say("opening", "Opening the game");
        }
        if !self.control.in_game() {
            return say("joining", "Joining Bee Swarm Simulator");
        }
        match self.macro_run_state() {
            Some("running") => say("running", "Macro running"),
            Some("paused") => say("paused", "Macro paused"),
            _ => say("starting", "Starting the macro"),
        }
    }

    /// Roblox moved past what this Cordial can load: go back to the build this profile ran last.
    pub(crate) async fn roll_back(&self) {
        self.roblox.clear_halt();
        self.roblox.stop().await;
        let last = cordial::read_version(&self.profile_dir.join(cordial::LAST_BUILD_FILE));
        let pinned = self.pinned();
        let fallback = last.filter(|v| Some(v) != pinned.as_ref() && self.builds.installed().contains(v));
        if let Some(last) = fallback
            && cordial::set_pin(&self.profile_dir, Some(&last)).is_ok()
        {
            self.state().record.auto_pinned = true;
            (self.on_change)();
            self.events.add("roblox.rolled_back", json!({"version": last}));
            return;
        }
        self.state().problem = Some(
            "Roblox has updated past what this BeeHive supports. Update BeeHive (docker pull, then restart) to continue."
                .into(),
        );
        self.events.add("roblox.incompatible", Value::Null);
    }

    /// After an image update: try the newest build again.
    pub fn clear_auto_pin(&self) {
        let mut s = self.state();
        if s.record.auto_pinned {
            let _ = cordial::set_pin(&self.profile_dir, None);
            s.record.auto_pinned = false;
            s.problem = None;
        }
    }

    pub fn pinned(&self) -> Option<String> {
        cordial::read_version(&self.profile_dir.join(cordial::PIN_FILE))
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
        if !matches!(self.macro_run_state(), Some("running" | "paused")) {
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
            MacroKind::Fuzzy => self.cfg.data.join("accounts").join(&self.name).join("macro"),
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

    /// Send the game to a server: into the running client when it is in a game, else on the next start.
    /// `link` must come from `normalize_join_link`.
    ///
    /// A client that is still loading or sits on Roblox's home screen is restarted on the link instead:
    /// signed in, the engine ignores a link published to its home screen (patches/cordial 0001), so
    /// sending it there only waited `JOIN_GRACE` for nothing, and into a loading client it raced that load.
    pub async fn join(&self, link: &str, by: &str) {
        let playing = {
            let mut s = self.state();
            s.join_link = Some(link.to_string());
            s.held_until = None;
            s.phase == Phase::Playing
        };
        self.events.add("roblox.join", json!({"link": link, "by": by}));
        if playing && self.roblox.running() && !self.control.in_game() {
            self.events.add("roblox.join_restart", json!({"reason": "the game was not in a server yet"}));
            self.roblox.stop().await; // the next tick starts it on join_link
        } else if playing && self.roblox.running() {
            let reply = devctl(&self.devctl_socket(), &format!("join {link}"), Duration::from_secs(5)).await;
            if reply.as_deref().is_some_and(|r| r.starts_with("ok")) {
                self.state().join =
                    Some(PendingJoin { joins: self.control.joins(), deadline: Instant::now() + JOIN_GRACE });
            } else {
                let reason = reply.unwrap_or_else(|| "the game did not answer".into());
                self.events.add("roblox.join_restart", json!({"reason": reason}));
                self.roblox.stop().await;
            }
        }
        self.poke();
    }

    pub async fn restart_roblox(&self) {
        self.roblox.stop().await;
        self.roblox.clear_halt();
        self.poke();
    }

    pub fn request_sign_in(&self, wanted: bool) {
        self.state().sign_in_requested = wanted;
        self.poke();
    }

    /// The macro closes the game to rejoin; keep it closed until it asks again.
    pub async fn hold_game(&self) {
        self.events.add("roblox.stop", json!({"by": "macro"}));
        self.state().held_until = Some(Instant::now() + MACRO_HOLD);
        self.roblox.stop().await;
        self.control.forget();
    }

    /// The macro wants the game back after closing it.
    pub fn release_game(&self) {
        self.state().held_until = None;
        self.poke();
    }

    // ---- live screen ----

    pub async fn vnc_attach(&self) {
        {
            let mut s = self.state();
            s.vnc_viewers += 1;
            if let Some(idle) = s.vnc_idle.take() {
                idle.abort();
            }
        }
        if !self.vnc.running() {
            self.vnc.start().await;
            for _ in 0..50 {
                if tokio::net::TcpStream::connect(("127.0.0.1", self.vnc_port)).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }

    pub fn vnc_detach(&self) {
        let mut s = self.state();
        s.vnc_viewers = s.vnc_viewers.saturating_sub(1);
        if s.vnc_viewers == 0 {
            let vnc = Arc::clone(&self.vnc);
            let idle = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                vnc.stop().await;
            });
            s.vnc_idle = Some(idle.abort_handle());
        }
    }

    /// A JPEG of the account's desktop, `width` pixels wide, or `None` when there is no desktop.
    pub async fn screenshot(&self, width: u32) -> Option<Vec<u8>> {
        if !self.desktop.running() {
            return None;
        }
        let scale = (f64::from(width) / f64::from(self.cfg.width)).min(1.0);
        // Debian's grim has no JPEG encoder; take raw pixels and encode here
        let grim = Command::new("grim")
            .args(["-t", "ppm", "-s", &format!("{scale:.3}"), "-"])
            .env_clear()
            .envs(self.wayland_env())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = match tokio::time::timeout(Duration::from_secs(10), grim).await {
            Ok(Ok(output)) => output,
            Ok(Err(e)) => {
                tracing::warn!("screenshot failed: {e}");
                return None;
            }
            Err(_) => {
                tracing::warn!("screenshot failed: grim took too long");
                return None;
            }
        };
        if !output.status.success() {
            let err: String = String::from_utf8_lossy(&output.stderr).trim().chars().take(200).collect();
            tracing::warn!("screenshot failed: {err}");
            return None;
        }
        blocking(move || ppm_to_jpeg(&output.stdout))
            .await
            .inspect_err(|e| tracing::warn!("screenshot failed: {e}"))
            .ok()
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

    /// The snapshot the dashboard shows. Built from what the loop already knows; asks nobody.
    pub fn status(&self, stats: &Stats) -> Value {
        let (key, label) = self.activity();
        let kind = self.macro_kind();
        let run_state = self.macro_run_state();
        let running = self.macro_proc().running();
        let macro_status = match kind {
            MacroKind::Fuzzy => {
                let state = self.fuzzy.state();
                json!({"status": state.get("status"), "profile": state.get("profile"), "version": state.get("version")})
            }
            MacroKind::Natro => json!({"status": Some(self.natro.status()).filter(|s| !s.is_empty())}),
        };
        let resources: serde_json::Map<String, Value> = self
            .processes()
            .into_iter()
            .filter_map(|(name, p)| p.pid().map(|pid| (name.to_string(), stats.process(pid))))
            .collect();
        let s = self.state(); // last: everything above locks it too
        let graphics = graphics(&self.cfg, s.gpu_failed);
        json!({
            "name": self.name,
            "phase": s.phase,
            "activity": {"key": key, "label": label},
            "macro_on": s.record.macro_on,
            "problem": s.problem.clone().or_else(|| self.roblox.halt().map(|h| h.reason.to_string())),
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
            "last_event": self.events.last_seq(),
        })
    }
}

/// Keep a mouse pointer moving over the game while it loads. Returns how many moves Cordial took.
///
/// A game decides at spawn whether the player has a mouse and keyboard, from the input it has seen by
/// then. On a desktop nobody touches, it has seen none and picks the phone controls; Bee Swarm's own
/// controls then fail (MasterControl: "attempt to index nil with 'Current'") and it never leaves its
/// loading screen. Cordial re-sends a hover while a game loads, but only once a pointer has been seen,
/// so this is that first pointer, and a few more in case the game starts before Cordial's socket does.
/// It keeps on until a little after the game has joined: a first load after a restart of the container
/// (cold caches, assets to download) takes well over a minute, and a fixed 30 s ran out before it.
pub async fn hover_while_loading(
    socket: &Path,
    at: (u32, u32),
    joined: impl Fn() -> bool,
    seconds: Duration,
    after: Duration,
    every: Duration,
) -> u32 {
    let mut deadline = Instant::now() + seconds;
    let mut seen_join = false;
    let mut moved = 0;
    let line = format!("move {} {}", at.0, at.1);
    while Instant::now() < deadline {
        if !seen_join && joined() {
            seen_join = true;
            deadline = deadline.min(Instant::now() + after);
        }
        if devctl(socket, &line, Duration::from_secs(1)).await.as_deref() == Some("ok") {
            moved += 1;
        }
        tokio::time::sleep(every).await;
    }
    moved
}

#[cfg(test)]
mod tests;
