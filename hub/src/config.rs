//! Hub settings, read once from the environment (documented in `.env.example`).

use std::collections::BTreeMap;
use std::env;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

pub const BEE_SWARM_PLACE_ID: u64 = 1_537_690_962;

#[derive(Debug, Clone)]
pub struct Config {
    /// The one volume: accounts, Roblox builds, settings, sessions.
    pub data: PathBuf,
    /// tmpfs: sockets, compositor runtime dirs.
    pub run: PathBuf,
    /// The UI's static files.
    pub web: PathBuf,
    /// Cordial's FastFlag profiles (`flags.<profile>.json`).
    pub flag_profiles: PathBuf,
    pub listen_host: String,
    pub listen_port: u16,
    pub cookie_secure: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// lean | aggressive | off
    pub graphics_profile: String,
    /// auto | vulkan | gles
    pub graphics_backend: String,
    pub place_id: u64,
    /// How often to look for a new Roblox build.
    pub update_hours: f64,
    pub fuzzy_src: PathBuf,
    pub fuzzy_python: String,
    /// The hub's text reader (honey for the statistics), run with `fuzzy_python`.
    pub reader: String,
    /// Natro Macro and its bridge as the image carries them (`app/`, `bin/`).
    pub natro_dir: PathBuf,
    /// The Wine build Natro runs in.
    pub wine_dir: PathBuf,
    pub fetch_bin: String,
    /// The Cordial this image carries; a change clears automatic rollbacks.
    pub cordial_version: String,
    /// PATH for child processes, and where their programs are looked up.
    pub path: String,
    /// The hub's environment minus its own BEEHIVE_ settings: what child processes may inherit.
    pub child_env: BTreeMap<String, String>,
    /// Where the GPU's render nodes are (`renderD*`).
    pub render_nodes: PathBuf,
    /// Windows (WSL 2): the GPU as DirectX offers it, and WSL's libraries that talk to it
    /// (compose.wsl.yaml passes both in).
    pub directx_device: PathBuf,
    pub directx_libs: PathBuf,
}

impl Config {
    pub fn hub_dir(&self) -> PathBuf {
        self.data.join("hub")
    }

    pub fn xdg_data(&self) -> PathBuf {
        self.data.join("xdg/data")
    }

    pub fn xdg_config(&self) -> PathBuf {
        self.data.join("xdg/config")
    }

    pub fn xdg_cache(&self) -> PathBuf {
        self.data.join("xdg/cache")
    }

    /// Cordial's store of verified Roblox builds, shared by every account.
    pub fn builds_dir(&self) -> PathBuf {
        self.xdg_data().join("cordial/builds")
    }

    pub fn profile_dir(&self, profile: &str) -> PathBuf {
        self.xdg_data().join("cordial/profiles").join(profile)
    }

    /// Read the environment. An error says which variable is wrong and how to fix it.
    pub fn load() -> Result<Config, String> {
        let resolution = var("BEEHIVE_RESOLUTION", "1920x1080");
        let (width, height) = parse_resolution(&resolution)
            .ok_or_else(|| format!("BEEHIVE_RESOLUTION must look like 1920x1080, not {resolution:?}"))?;
        let graphics_profile = var("BEEHIVE_GRAPHICS", "lean");
        if !["lean", "aggressive", "off"].contains(&graphics_profile.as_str()) {
            return Err("BEEHIVE_GRAPHICS is lean, aggressive or off".into());
        }
        let graphics_backend = var("BEEHIVE_GRAPHICS_BACKEND", "auto");
        if !["auto", "vulkan", "gles"].contains(&graphics_backend.as_str()) {
            return Err("BEEHIVE_GRAPHICS_BACKEND is auto, vulkan or gles".into());
        }
        Ok(Config {
            data: var("BEEHIVE_DATA", "/data").into(),
            run: var("BEEHIVE_RUN_DIR", "/tmp/beehive").into(),
            web: var("BEEHIVE_WEB_DIR", "/opt/beehive/web").into(),
            flag_profiles: var("BEEHIVE_FLAG_PROFILES", "/etc/beehive/cordial").into(),
            listen_host: var("BEEHIVE_LISTEN_HOST", "0.0.0.0"),
            listen_port: number("BEEHIVE_LISTEN_PORT", 8080)?,
            cookie_secure: boolean("BEEHIVE_COOKIE_SECURE"),
            width,
            height,
            fps: number::<u32>("BEEHIVE_FPS", 30)?.clamp(5, 240),
            graphics_profile,
            graphics_backend,
            place_id: number("BEEHIVE_PLACE_ID", BEE_SWARM_PLACE_ID)?,
            update_hours: number::<f64>("BEEHIVE_UPDATE_HOURS", 6.0)?.max(1.0),
            fuzzy_src: var("BEEHIVE_FUZZY_SRC", "/opt/fuzzy/app").into(),
            fuzzy_python: var("BEEHIVE_PYTHON", "/opt/beehive/venv/bin/python"),
            reader: var("BEEHIVE_READER", "/opt/beehive/reader/beehive-read.py"),
            natro_dir: var("BEEHIVE_NATRO_DIR", "/opt/natro").into(),
            wine_dir: var("BEEHIVE_WINE_DIR", "/opt/wine").into(),
            fetch_bin: var("BEEHIVE_FETCH", "/usr/local/bin/beehive-fetch"),
            cordial_version: var("BEEHIVE_CORDIAL_VERSION", "dev"),
            path: var("PATH", "/usr/local/bin:/usr/bin:/bin"),
            child_env: inheritable(env::vars()),
            render_nodes: "/dev/dri".into(),
            directx_device: "/dev/dxg".into(),
            directx_libs: "/usr/lib/wsl/lib".into(),
        })
    }

    /// A config for tests: everything under `root`, nothing read from the environment.
    #[cfg(test)]
    pub fn for_tests(root: &Path) -> Config {
        Config {
            data: root.join("data"),
            run: root.join("run"),
            web: Path::new(env!("CARGO_MANIFEST_DIR")).join("web"),
            flag_profiles: root.join("flags"),
            listen_host: "127.0.0.1".into(),
            listen_port: 0,
            cookie_secure: false,
            width: 1920,
            height: 1080,
            fps: 30,
            graphics_profile: "lean".into(),
            graphics_backend: "auto".into(),
            place_id: BEE_SWARM_PLACE_ID,
            update_hours: 6.0,
            fuzzy_src: root.join("fuzzy"),
            fuzzy_python: "python3".into(),
            reader: root.join("reader.py").display().to_string(),
            natro_dir: root.join("natro"),
            wine_dir: root.join("wine"),
            fetch_bin: root.join("fetch").display().to_string(),
            cordial_version: "test".into(),
            path: format!("{}:/usr/bin:/bin", root.join("bin").display()),
            child_env: BTreeMap::new(),
            render_nodes: root.join("dri"),
            directx_device: root.join("dxg"),
            directx_libs: root.join("wsl/lib"),
        }
    }
}

/// The variables a child process may inherit: everything but the hub's own BEEHIVE_ settings.
pub fn inheritable(vars: impl IntoIterator<Item = (String, String)>) -> BTreeMap<String, String> {
    vars.into_iter().filter(|(k, _)| !k.starts_with("BEEHIVE_")).collect()
}

fn var(name: &str, default: &str) -> String {
    env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_owned())
}

fn number<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match env::var(name).ok().filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(v) => v.trim().parse().map_err(|_| format!("{name} must be a number, not {v:?}")),
    }
}

fn boolean(name: &str) -> bool {
    matches!(var(name, "0").trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

fn parse_resolution(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    let side = |s: &str| (3..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !side(w) || !side(h) {
        return None;
    }
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_is_two_numbers() {
        assert_eq!(parse_resolution("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_resolution("800x600"), Some((800, 600)));
        for bad in ["1920", "1920x", "x1080", "19x1080", "1920x1080x2", "1920X1080", "+920x1080"] {
            assert_eq!(parse_resolution(bad), None, "{bad}");
        }
    }
}
