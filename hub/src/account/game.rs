//! The game in `playing`: starting Roblox (Cordial), opening it for the macro, checking that it
//! loads, sending it to other servers, and rolling back a Roblox build this Cordial can't load.

use std::time::SystemTime;

use super::{
    Account, Arc, BTreeMap, CLIENT_GRACE, DROP_CHECK_AFTER, Duration, Graphics, HOVER_AFTER_JOIN, HOVER_EVERY,
    HOVER_FOR, Instant, JOIN_ANSWER, JOIN_GRACE, LOAD_TIME, MACRO_HOLD, MACRO_OPENS, MOVE_ANSWER, Path, PendingJoin,
    Phase, RunState, Value, blocking, cordial, graphics, json,
};
use crate::cordial::control::devctl;

impl Account {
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
        if graphics(&self.cfg, gpu_failed) == Graphics::DirectX {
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

    /// Stop the game: the launcher, and the client it started, which Cordial keeps outside the launcher's
    /// process group. Left running, it holds the profile and the next start exits at once.
    pub(crate) async fn stop_roblox(&self) {
        self.roblox.stop().await;
        cordial::control::close_client(&self.profile_dir, CLIENT_GRACE).await;
    }

    pub(crate) async fn ensure_roblox(self: &Arc<Self>, playing: bool) {
        if self.roblox.want() {
            return;
        }
        if let Err(e) = cordial::profile::apply_flags(
            &self.profile_dir,
            &self.cfg.flag_profiles,
            &self.cfg.graphics_profile,
            &self.events,
        ) {
            tracing::warn!("{}: cannot write the game's flags: {e}", self.name);
        }
        if let Err(e) = cordial::profile::apply_shell_settings(&self.cfg.xdg_config()) {
            tracing::warn!("{}: cannot write Cordial's settings: {e}", self.name);
        }
        if !self.ensure_audio().await {
            tracing::warn!("{}: no sound server; the game may not finish loading", self.name);
        }
        let mut argv = vec!["cordial".to_owned(), "--profile".into(), self.profile.clone()];
        if playing {
            argv.extend(["--play".into(), "--fullscreen".into()]);
            let link = self.state().join_link.clone();
            match link {
                Some(link) => argv.push(link),
                None => argv.extend(["--place-id".into(), self.cfg.place_id.to_string()]),
            }
        } // otherwise the launcher: sign in, settings
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        // a client left over from before the hub (re)started would refuse this one the profile
        cordial::control::close_client(&self.profile_dir, CLIENT_GRACE).await;
        // after the old client is gone: it may still write the cache as it closes
        let profile = self.profile_dir.clone();
        match blocking(move || cordial::profile::keep_flag_cache(&profile)).await {
            Ok(cordial::profile::FlagCache::Restored) => self.events.add("roblox.flag_cache_restored", Value::Null),
            Ok(_) => {}
            Err(e) => tracing::warn!("{}: cannot keep the game's flag cache: {e}", self.name),
        }
        self.roblox.configure(&argv, self.roblox_env(playing), Some(self.cfg.data.clone()));
        self.roblox.start();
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
                    HoverTimes { at_most: HOVER_FOR, after_join: HOVER_AFTER_JOIN, every: HOVER_EVERY },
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
            let stopped_itself = s.macro_was.is_some_and(RunState::is_active) && state == Some(RunState::Stopped);
            (s.held(), stopped_itself, s.start_sent_long_ago())
        };
        if state == Some(RunState::Stopped) && !stopped_itself && !self.roblox.running() && !held && start_due {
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
                self.stop_roblox().await; // the next tick starts it on join_link
            }
        }
        if stopped_itself {
            // the macro stopped by itself (its own timer, an error): that ends the session, as Stop would
            self.events.add("macro.stopped", json!({"by": "macro"}));
            self.set_macro(false);
        } else if state == Some(RunState::Stopped) && self.control.in_game() {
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
    /// "Joining server" forever (see `cordial::engine_log::Load::Dropped`), or the engine freezes in that teardown
    /// (`cordial::engine_log::Load::Frozen`). A second start does not race the same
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
        let load = blocking(move || cordial::engine_log::game_load(&profile, since)).await;
        let timed_out = started.elapsed() >= LOAD_TIME;
        let stuck = matches!(load, cordial::engine_log::Load::Dropped | cordial::engine_log::Load::Frozen);
        let restart = stuck || (timed_out && load == cordial::engine_log::Load::Loading);
        if load == cordial::engine_log::Load::Loaded || restart || timed_out {
            self.state().load_checked = Some(started); // decided for this start
        }
        if restart {
            let reason = match load {
                cordial::engine_log::Load::Dropped => "dropped_join",
                cordial::engine_log::Load::Frozen => "frozen",
                _ => "timeout",
            };
            let seconds = started.elapsed().as_secs();
            self.events.add("roblox.stuck_loading", json!({"reason": reason, "seconds": seconds}));
            self.stop_roblox().await; // the next tick starts it again, on the same link
        }
    }

    pub(super) async fn start_macro(&self) {
        self.state().start_sent = Some(Instant::now());
        let result = self.tell_macro("start").await;
        self.events.add("macro.started", json!({"ok": result["ok"] == true, "error": result.get("error")}));
    }

    /// Roblox moved past what this Cordial can load: go back to the build this profile ran last.
    pub(crate) async fn roll_back(&self) {
        self.roblox.clear_halt();
        self.stop_roblox().await;
        let last = cordial::profile::read_version(&self.profile_dir.join(cordial::profile::LAST_BUILD_FILE));
        let pinned = self.pinned();
        let fallback = last.filter(|v| Some(v) != pinned.as_ref() && self.builds.installed().contains(v));
        if let Some(last) = fallback
            && cordial::profile::set_pin(&self.profile_dir, Some(&last)).is_ok()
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
            let _ = cordial::profile::set_pin(&self.profile_dir, None);
            s.record.auto_pinned = false;
            s.problem = None;
        }
    }

    pub fn pinned(&self) -> Option<String> {
        cordial::profile::read_version(&self.profile_dir.join(cordial::profile::PIN_FILE))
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
            s.join_link = Some(link.to_owned());
            s.held_until = None;
            s.phase == Phase::Playing
        };
        self.events.add("roblox.join", json!({"link": link, "by": by}));
        if playing && self.roblox.running() && !self.control.in_game() {
            self.events.add("roblox.join_restart", json!({"reason": "the game was not in a server yet"}));
            self.stop_roblox().await; // the next tick starts it on join_link
        } else if playing && self.roblox.running() {
            let reply = devctl(&self.devctl_socket(), &format!("join {link}"), JOIN_ANSWER).await;
            if reply.as_deref().is_some_and(|r| r.starts_with("ok")) {
                self.state().join =
                    Some(PendingJoin { joins: self.control.joins(), deadline: Instant::now() + JOIN_GRACE });
            } else {
                let reason = reply.unwrap_or_else(|| "the game did not answer".into());
                self.events.add("roblox.join_restart", json!({"reason": reason}));
                self.stop_roblox().await;
            }
        }
        self.poke();
    }

    pub async fn restart_roblox(&self) {
        self.stop_roblox().await;
        self.roblox.clear_halt();
        self.poke();
    }

    /// The macro closes the game to rejoin; keep it closed until it asks again.
    pub async fn hold_game(&self) {
        self.events.add("roblox.stop", json!({"by": "macro"}));
        self.state().held_until = Some(Instant::now() + MACRO_HOLD);
        self.stop_roblox().await;
        self.control.forget();
    }

    /// The macro wants the game back after closing it.
    pub fn release_game(&self) {
        self.state().held_until = None;
        self.poke();
    }
}

/// How long `hover_while_loading` keeps on, and how often it moves.
#[derive(Debug, Clone, Copy)]
pub struct HoverTimes {
    pub at_most: Duration,
    /// Once the game has joined, at most this much longer.
    pub after_join: Duration,
    pub every: Duration,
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
pub async fn hover_while_loading(socket: &Path, at: (u32, u32), joined: impl Fn() -> bool, times: HoverTimes) -> u32 {
    let HoverTimes { at_most, after_join, every } = times;
    let mut deadline = Instant::now() + at_most;
    let mut seen_join = false;
    let mut moved = 0;
    let line = format!("move {} {}", at.0, at.1);
    while Instant::now() < deadline {
        if !seen_join && joined() {
            seen_join = true;
            deadline = deadline.min(Instant::now() + after_join);
        }
        if devctl(socket, &line, MOVE_ANSWER).await.as_deref() == Some("ok") {
            moved += 1;
        }
        tokio::time::sleep(every).await;
    }
    moved
}
