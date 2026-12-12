//! The account's desktop: sway (headless, on the GPU when there is one), and what runs on it
//! besides the game: the seat (a keyboard and pointer), the screen capture service, the silent
//! sound server, the live screen (wayvnc) and screenshots.

use std::io::Cursor;
use std::process::Stdio;

use serde::Serialize;
use tokio::process::Command;

use super::{Account, Arc, BTreeMap, Config, Duration, Instant, NO_RENDERER, Path, PathBuf, blocking, fs, json};
use crate::util::wait_for_path;

/// How long the desktop gets to open its socket.
const DESKTOP_START: Duration = Duration::from_secs(20);
/// How often the desktop's helpers are checked while they start.
const START_POLL: Duration = Duration::from_millis(200);
/// How many times the sound server's socket is looked for, `START_POLL` apart.
const AUDIO_TRIES: u32 = 50;
/// How long the capture service gets to open its socket.
const CAPTURE_START: Duration = Duration::from_secs(5);
/// How often, and how many times, the screen relay's port is tried after it starts.
const VNC_POLL: Duration = Duration::from_millis(100);
const VNC_TRIES: u32 = 50;
/// The screen relay stops this long after the last viewer leaves.
const VNC_IDLE: Duration = Duration::from_secs(60);
/// How long one screenshot may take.
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(10);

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

/// What draws the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Graphics {
    /// A render node passed in.
    Gpu,
    /// Windows: the GPU through Mesa's d3d12 driver.
    #[serde(rename = "directx")]
    DirectX,
    Cpu,
    /// A GPU that could not start the desktop or the game.
    CpuFallback,
}

pub fn graphics(cfg: &Config, gpu_failed: bool) -> Graphics {
    if gpu_failed {
        Graphics::CpuFallback
    } else if render_node(&cfg.render_nodes).is_some() {
        Graphics::Gpu
    } else if directx(&cfg.directx_device, &cfg.directx_libs) {
        Graphics::DirectX
    } else {
        Graphics::Cpu
    }
}

/// grim's raw frame (PPM) as a JPEG. Blocking.
pub fn ppm_to_jpeg(data: &[u8]) -> Result<Vec<u8>, image::ImageError> {
    let frame = image::load_from_memory_with_format(data, image::ImageFormat::Pnm)?.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode_image(&frame)?;
    Ok(out.into_inner())
}

impl Account {
    pub(super) fn wayland_env(&self) -> BTreeMap<String, String> {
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

    pub(super) fn write_sway_config(&self) -> std::io::Result<PathBuf> {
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

    pub(super) fn configure_desktop(&self) {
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

    /// The desktop up, with its seat and capture service. On a GPU that can't draw, it moves to the CPU.
    pub(crate) async fn ensure_desktop(&self) -> bool {
        if self.desktop.running() {
            return true;
        }
        self.desktop.start();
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
        self.desktop.start();
        if self.wait_for_desktop().await {
            self.ensure_seat().await;
            self.ensure_capture().await;
            return true;
        }
        false
    }

    /// Until the desktop's socket appears, or the desktop says its GPU can't draw.
    pub(super) async fn wait_for_desktop(&self) -> bool {
        let socket = self.xdg_runtime().join("wayland-1");
        let deadline = Instant::now() + DESKTOP_START;
        while Instant::now() < deadline {
            if socket.exists() {
                return true;
            }
            if !self.state().gpu_failed && self.desktop.any_line(NO_RENDERER) {
                return false;
            }
            tokio::time::sleep(START_POLL).await;
        }
        tracing::warn!("{}: the desktop did not start", self.name);
        false
    }

    /// A PulseAudio server with only a silent sink, on a socket in the account's run directory.
    pub(super) async fn ensure_audio(&self) -> bool {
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
        self.audio.start();
        for _ in 0..AUDIO_TRIES {
            if sock.exists() {
                return true;
            }
            if !self.audio.want() {
                return false; // it could not be started at all
            }
            tokio::time::sleep(START_POLL).await;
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
            self.seat.start();
        }
        for _ in 0..25 {
            if self.seat.any_line("are on the seat") {
                return true;
            }
            if !self.seat.want() {
                break;
            }
            tokio::time::sleep(START_POLL).await;
        }
        tracing::warn!("{}: the desktop has no keyboard or pointer; games may not start", self.name);
        false
    }

    /// The service the macro reads the screen through: one desktop connection, kept open.
    ///
    /// Starting grim for every picture cost more CPU than the picture itself.
    pub(super) async fn ensure_capture(&self) {
        if self.capture.want() {
            return;
        }
        let sock = &self.capture_socket;
        let _ = fs::remove_file(sock); // one left by an earlier run would look like a ready service
        self.capture.configure(&["beehive-capture", &sock.display().to_string()], self.wayland_env(), None);
        self.capture.start();
        if !wait_for_path(sock, CAPTURE_START).await {
            tracing::warn!("{}: the screen capture service did not start; the macro uses grim", self.name);
        }
    }

    pub async fn vnc_attach(&self) {
        {
            let mut s = self.state();
            s.vnc_viewers += 1;
            if let Some(idle) = s.vnc_idle.take() {
                idle.abort();
            }
        }
        if !self.vnc.running() {
            self.vnc.start();
            for _ in 0..VNC_TRIES {
                if tokio::net::TcpStream::connect(("127.0.0.1", self.vnc_port)).await.is_ok() {
                    break;
                }
                tokio::time::sleep(VNC_POLL).await;
            }
        }
    }

    pub fn vnc_detach(&self) {
        let mut s = self.state();
        s.vnc_viewers = s.vnc_viewers.saturating_sub(1);
        if s.vnc_viewers == 0 {
            let vnc = Arc::clone(&self.vnc);
            let idle = tokio::spawn(async move {
                tokio::time::sleep(VNC_IDLE).await;
                vnc.stop().await;
            });
            s.vnc_idle = Some(idle.abort_handle());
        }
    }

    /// A JPEG of the account's desktop, `width` pixels wide, or `None` when there is no desktop.
    pub async fn screenshot(&self, width: u32) -> Option<Vec<u8>> {
        let scale = (f64::from(width) / f64::from(self.cfg.width)).min(1.0);
        // Debian's grim has no JPEG encoder; take raw pixels and encode here
        let ppm = self.grim(&["-t", "ppm", "-s", &format!("{scale:.3}")]).await?;
        blocking(move || ppm_to_jpeg(&ppm)).await.inspect_err(|e| tracing::warn!("screenshot failed: {e}")).ok()
    }

    /// The desktop as grim writes it with `args`, or `None` when there is no desktop or grim failed.
    pub(super) async fn grim(&self, args: &[&str]) -> Option<Vec<u8>> {
        if !self.desktop.running() {
            return None;
        }
        let grim = Command::new("grim")
            .args(args)
            .arg("-")
            .env_clear()
            .envs(self.wayland_env())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = match tokio::time::timeout(SCREENSHOT_TIMEOUT, grim).await {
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
        Some(output.stdout)
    }
}
