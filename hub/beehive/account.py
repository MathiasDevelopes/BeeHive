"""One Roblox account: its own small Wayland desktop, its Roblox client, and its macro.

An account is always in one phase, worked out from what is on disk and what
the user asked for, never from a mode someone set:

  stopped   the user switched the account off
  waiting   no Roblox build downloaded yet (the hub is fetching one)
  sign_in   no saved session: Roblox's sign-in is on the screen for the user,
            over the live screen in the browser
  ready     signed in and the macro is off: Roblox is not running
  playing   the user started the macro: Roblox runs in Bee Swarm Simulator,
            and once the game is in, the macro runs
  blocked   something only a BeeHive update can fix; `problem` says what

The macro decides what happens in the game, the hub decides which processes
run. Starting the macro opens the game; the macro asking for a rejoin or a
new server goes through the hub (hub.sock), which sends the link straight
into the running client (Cordial's `join`) and restarts the client only if
that does not land. Stopping the macro closes the game.

The desktop (sway, headless, on the GPU when there is one) stays up while the
account is on. The macro reads frames from it (beehive-capture) and sends input into
Roblox through Cordial's control socket, so there is no X server anywhere.
"""

import asyncio
import glob
import hmac
import io
import logging
import os
import secrets
import time

from aiohttp import web

from . import cordial
from .cordial import CordialProcess, RuntimeControl, normalize_join_link
from .macro import Macro
from .procs import Events, Managed

log = logging.getLogger("beehive.account")

PHASES = ("stopped", "waiting", "sign_in", "ready", "playing", "blocked")
TICK_SECONDS = 3
JOIN_GRACE_SECONDS = 90     # a join sent into the running client must land within this, or the client restarts
MACRO_HOLD_SECONDS = 300    # how long the game stays closed after the macro closes it, waiting for its next ask
MACRO_OPENS_SECONDS = 60    # after Start, how long the macro has to open the game before the hub does
LOAD_SECONDS = 90           # a game that has not loaded this long after Roblox started is restarted (_check_loaded)
HOVER_SECONDS = 180         # at most this long after Roblox starts, the pointer hovers over the game (hover_while_loading)
HOVER_AFTER_JOIN = 30        # and until this long after Cordial reports the join (it reports it as the join starts)


def render_node():
    nodes = sorted(glob.glob("/dev/dri/renderD*"))
    return next((n for n in nodes if os.access(n, os.R_OK | os.W_OK)), None)


def ppm_to_jpeg(data):
    from PIL import Image
    out = io.BytesIO()
    Image.open(io.BytesIO(data)).convert("RGB").save(out, "JPEG", quality=70)
    return out.getvalue()


class Account:
    def __init__(self, cfg, record, builds, on_change=lambda: None):
        self.cfg = cfg
        self.on_change = on_change  # persists `record`
        self.name = record["name"]
        self.slot = record["slot"]
        self.record = record          # persisted: name, slot, enabled, auto_pinned
        self.builds = builds
        self.events = Events()
        self.phase = "stopped"
        self.problem = None
        self.join_link = None         # where the next game start goes; None means Bee Swarm Simulator
        self.gpu_failed = False       # the desktop could not draw on the GPU; it runs on the CPU instead
        self.sign_in_requested = False
        self._join = None             # a join sent into the running client: {"joins": n, "deadline": t}
        self._held_until = 0          # the macro closed the game and will ask for it again
        self._macro_was = None        # the macro's run state at the last tick
        self._start_sent = 0          # when the hub last told the macro to start
        self._hover = None            # the pointer kept over a loading game (hover_while_loading)
        self._load_checked = None     # the Roblox start whose loading was checked (_check_loaded)
        self.started = time.time()

        self.run_dir = cfg.run / self.name
        self.profile = self.name
        self.profile_dir = cfg.profile_dir(self.profile)
        self.vnc_port = 5900 + self.slot

        self.desktop = Managed("desktop", self.events)
        self.vnc = Managed("screen", self.events)
        self.audio = Managed("audio", self.events)
        self.seat = Managed("seat", self.events)
        self.capture = Managed("capture", self.events)
        self.roblox = CordialProcess(self.events)
        self.control = RuntimeControl(self.profile_dir, self.events, self.roblox)
        self.ipc_token = secrets.token_urlsafe(32)
        self.macro = Macro(
            src=cfg.fuzzy_src, app=cfg.data / "accounts" / self.name / "macro", run_dir=self.run_dir,
            resolution=(cfg.width, cfg.height), xdg_runtime=self._xdg_runtime(),
            devctl_socket=self._devctl_socket(), ipc_token=self.ipc_token,
            python=cfg.fuzzy_python, events=self.events,
        )
        self.vnc_viewers = 0
        self._vnc_idle = None
        self._ipc = None
        self._task = None
        self._wake = asyncio.Event()

    # ---- environment ----

    @property
    def enabled(self):
        return self.record.get("enabled", True)

    @property
    def macro_on(self):
        """The user's Start/Stop: persisted, so a restarted container picks up where it was."""
        return self.record.get("macro_on", False)

    def _xdg_runtime(self):
        return self.run_dir / "xdg"

    def _devctl_socket(self):
        return self.run_dir / "devctl.sock"

    def _base_env(self):
        keep = ("PATH", "LANG", "TZ", "HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
                "CORDIAL_SECRET_STORE", "CORDIAL_THROTTLE", "GSK_RENDERER", "GTK_A11Y", "NO_AT_BRIDGE",
                # how the graphics loaders find the GPU driver (examples/compose.nvidia.yaml sets these)
                "GBM_BACKEND", "GBM_BACKENDS_PATH", "__EGL_VENDOR_LIBRARY_DIRS", "__GLX_VENDOR_LIBRARY_NAME",
                "VK_ADD_DRIVER_FILES")
        env = {k: os.environ[k] for k in keep if k in os.environ}
        env["XDG_RUNTIME_DIR"] = str(self._xdg_runtime())
        return env

    def _desktop_env(self):
        env = self._base_env()
        node = None if self.gpu_failed else render_node()
        env.update({"WLR_BACKENDS": "headless", "WLR_LIBINPUT_NO_DEVICES": "1", "WLR_HEADLESS_OUTPUTS": "1",
                    "WLR_NO_HARDWARE_CURSORS": "1", "WLR_RENDERER": "gles2" if node else "pixman"})
        if node:
            env["WLR_RENDER_DRM_DEVICE"] = node
        return env

    def _roblox_env(self, playing):
        env = self._base_env()
        env.update({
            "CORDIAL_SECRET_STORE": "file",
            "CORDIAL_THROTTLE": "off",
            "CORDIAL_FRAME_RATE_LIMIT": str(self.cfg.fps),
            "SDL_AUDIODRIVER": "dummy",
            # A silent sound server per account. Without one the engine's audio never starts,
            # and Bee Swarm sits on its loading screen waiting for sounds to load.
            "CORDIAL_AUDIO_HOST": "pulse",
            "PULSE_SERVER": f"unix:{self.run_dir / 'pulse.sock'}",
            "WAYLAND_DISPLAY": "wayland-1",
        })
        if self.cfg.graphics_backend != "auto":
            env["CORDIAL_GRAPHICS"] = self.cfg.graphics_backend
        if playing:
            env.update({
                # the game fills the desktop with no title bar, so screen and game coordinates are the same
                "CORDIAL_TITLE_BAR": "hidden",
                # the macro's hands: input goes into the game through this socket, not the compositor
                "CORDIAL_DEV_CONTROL": "1",
                "CORDIAL_DEV_CONTROL_SOCKET": str(self._devctl_socket()),
                # patches/cordial: signed in, the cold-start join link is ignored; send it again after Home
                "CORDIAL_DEEPLINK_REPUBLISH_AFTER_HOME_MS": "3000",
            })
        else:
            # the sign-in web view; WebKit's own sandbox needs user namespaces the container doesn't grant
            env["WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS"] = "1"
        return env

    def _write_sway_config(self):
        path = self.run_dir / "sway.config"
        path.write_text(
            f"output HEADLESS-1 resolution {self.cfg.width}x{self.cfg.height} position 0,0 bg #101418 solid_color\n"
            "default_border none\ndefault_floating_border normal 2\nfocus_follows_mouse no\n"
            "focus_on_window_activation focus\nxwayland disable\nbar {\n    mode invisible\n}\n"
        )
        return path

    # ---- lifecycle ----

    async def start(self):
        self.run_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        self._xdg_runtime().mkdir(parents=True, exist_ok=True, mode=0o700)
        self._configure_desktop()
        self.vnc.configure(["wayvnc", "--output=HEADLESS-1", "--max-fps=15", "127.0.0.1", str(self.vnc_port)],
                           env=dict(self._base_env(), WAYLAND_DISPLAY="wayland-1"))
        await self._start_ipc()
        self._task = asyncio.create_task(self._loop(), name=f"account:{self.name}")

    async def shutdown(self):
        if self._task:
            self._task.cancel()
        await self.macro.stop()
        for proc in (self.roblox, self.vnc, self.audio, self.capture, self.seat, self.desktop):
            await proc.stop()
        if self._ipc:
            await self._ipc.cleanup()

    def poke(self):
        self._wake.set()

    async def _loop(self):
        while True:
            try:
                await self.reconcile()
            except Exception:  # one bad tick must not end the account
                log.exception("account %s", self.name)
            self._wake.clear()
            try:
                await asyncio.wait_for(self._wake.wait(), TICK_SECONDS)
            except asyncio.TimeoutError:
                pass

    def wanted_phase(self):
        if not self.enabled:
            return "stopped"
        if self.problem:
            return "blocked"
        if not self.builds.installed():
            return "waiting"
        if self.sign_in_requested or not cordial.signed_in(self.profile_dir):
            return "sign_in"
        return "playing" if self.macro_on else "ready"

    async def reconcile(self):
        if self.roblox.problem == "incompatible":
            await self._roll_back()
        phase = self.wanted_phase()
        if phase != self.phase:
            self.events.add("account.phase", phase=phase, previous=self.phase)
            await self._leave(self.phase, phase)
            self.phase = phase
        if phase == "stopped":
            return
        if not await self._ensure_desktop():
            return
        if phase == "sign_in":
            await self._ensure_roblox(playing=False)
        if phase in ("ready", "playing"):
            await self.macro.start()  # its settings are edited in the dashboard even while it is off
            await self.macro.refresh()
        if phase == "playing":
            await self._drive_game()
        self._macro_was = self.macro.run_state()

    async def _leave(self, phase, new_phase):
        if phase == "playing":
            await self.macro.call("stop")
        if phase in ("sign_in", "playing"):
            await self.roblox.stop()
            self.control.forget()
            self._join = None
        if new_phase in ("stopped", "waiting", "sign_in", "blocked"):
            await self.macro.stop()
        if new_phase == "stopped":
            await self.vnc.stop()
            await self.audio.stop()
            await self.capture.stop()
            await self.seat.stop()
            await self.desktop.stop()

    def _configure_desktop(self):
        self.desktop.configure(["sway", "--unsupported-gpu", "-c", str(self._write_sway_config())],
                               env=self._desktop_env())

    async def _ensure_audio(self):
        """A PulseAudio server with only a silent sink, on a socket in the account's run directory."""
        sock = self.run_dir / "pulse.sock"
        if self.audio.running:
            return True
        sock.unlink(missing_ok=True)
        self.audio.configure(
            ["pulseaudio", "--daemonize=no", "-n", "--exit-idle-time=-1", "--use-pid-file=no",
             "--realtime=no", "--high-priority=no", "--log-target=stderr",
             "-L", f"module-native-protocol-unix auth-anonymous=1 socket={sock}",
             "-L", "module-null-sink sink_name=beehive"],
            env=dict(self._base_env(), HOME=str(self.run_dir)))
        await self.audio.start()
        for _ in range(50):
            if sock.exists():
                return True
            if not self.audio.want:  # it could not be started at all
                return False
            await asyncio.sleep(0.2)
        return False

    async def _ensure_desktop(self):
        if self.desktop.running:
            return True
        await self.desktop.start()
        if await _wait_for(self._xdg_runtime() / "wayland-1"):
            await self._ensure_seat()
            await self._ensure_capture()
            return True
        if self.gpu_failed or not any("Failed to create renderer" in line for line in self.desktop.lines):
            return False
        # The GPU is passed in but can't draw (on NVIDIA: driver libraries missing in the container).
        # A desktop on the CPU still works; say so instead of restarting forever.
        self.gpu_failed = True
        log.warning("%s: the GPU could not start the desktop; using the CPU", self.name)
        self.events.add("desktop.gpu_failed", text="\n".join(list(self.desktop.lines)[-15:]))
        await self.desktop.stop()
        self._configure_desktop()
        await self.desktop.start()
        if await _wait_for(self._xdg_runtime() / "wayland-1"):
            await self._ensure_seat()
            await self._ensure_capture()
            return True
        return False

    async def _ensure_seat(self):
        """A virtual keyboard and pointer on the desktop's seat, before Roblox connects.

        A headless desktop has no input devices, so Roblox is told there is no
        keyboard or mouse, and Bee Swarm's control script fails at start-up.
        """
        if not self.seat.want:
            self.seat.configure(["beehive-seat"], env=dict(self._base_env(), WAYLAND_DISPLAY="wayland-1"))
            await self.seat.start()
        for _ in range(25):
            if any("are on the seat" in line for line in self.seat.lines):
                return True
            if not self.seat.want:
                break
            await asyncio.sleep(0.2)
        log.warning("%s: the desktop has no keyboard or pointer; games may not start", self.name)
        return False

    async def _ensure_capture(self):
        """The service the macro reads the screen through: one desktop connection, kept open.

        Starting grim for every picture cost more CPU than the picture itself.
        """
        if not self.capture.want:
            sock = self.macro.capture_socket
            sock.unlink(missing_ok=True)  # one left by an earlier run would look like a ready service
            self.capture.configure(["beehive-capture", str(sock)],
                                   env=dict(self._base_env(), WAYLAND_DISPLAY="wayland-1"))
            await self.capture.start()
            if not await _wait_for(sock, timeout=5):
                log.warning("%s: the screen capture service did not start; the macro uses grim", self.name)

    async def _ensure_roblox(self, playing):
        if self.roblox.want:
            return
        self.roblox.problem = None
        cordial.apply_flags(self.profile_dir, self.cfg.graphics_profile, self.events)
        cordial.apply_shell_settings(self.cfg.xdg_config)
        if not await self._ensure_audio():
            log.warning("%s: no sound server; the game may not finish loading", self.name)
        if playing:
            argv = ["cordial", "--profile", self.profile, "--play", "--fullscreen"]
            argv += [self.join_link] if self.join_link else ["--place-id", str(self.cfg.place_id)]
        else:
            argv = ["cordial", "--profile", self.profile]  # the launcher: sign in, settings
        self.roblox.configure(argv, env=self._roblox_env(playing), cwd=str(self.cfg.data))
        await self.roblox.start()
        self.control.watch()
        if playing:
            if self._hover:
                self._hover.cancel()
            center = (self.cfg.width // 2, self.cfg.height // 2)
            self._hover = asyncio.create_task(hover_while_loading(
                self._devctl_socket(), center, joined=lambda: bool(self.game().get("in_game"))))

    async def _drive_game(self):
        """One step of `playing`: the game open, the macro started once it is in, joins checked."""
        held = time.time() < self._held_until
        state = self.macro.run_state()
        stopped_itself = self._macro_was in ("running", "paused") and state == "stopped"
        if (state == "stopped" and not stopped_itself and not self.roblox.running and not held
                and time.time() - self._start_sent > 30):
            # The macro opens the game itself: it starts with a rejoin, which claims a hive. Opening the game
            # first only had it closed again a second later and loaded twice. If it does not ask in time, we open it.
            await self._start_macro()
            self._held_until = time.time() + MACRO_OPENS_SECONDS
            return
        if not held:
            await self._ensure_roblox(playing=True)
            await self._check_loaded()
        if self._join and self.control.joins > self._join["joins"]:
            self._join = None  # it landed
        elif self._join and time.time() > self._join["deadline"]:
            self.events.add("roblox.join_restart", reason="the server change did not land")
            self._join = None
            await self.roblox.stop()  # the next tick starts it on join_link
        if stopped_itself:
            # the macro stopped by itself (its own timer, an error): that ends the session, as Stop would
            self.events.add("macro.stopped", by="macro")
            await self.set_macro(False)
        elif state == "stopped" and self.game().get("in_game") and not held and time.time() - self._start_sent > 30:
            await self._start_macro()

    async def _check_loaded(self):
        """Restart a game that never finished loading, once per start.

        On some cold starts the engine joins the server from its home screen before Cordial has started
        its app shell; starting the shell then tears that join down halfway, and the client waits on
        "Joining server" forever (the engine logs `isDeeplinkToGame:false` and "Forcing finalize
        experience coordinator"). A second start does not race the same way: Restart game always got in.
        """
        started = self.roblox.started_at
        if not self.roblox.running or started == self._load_checked or time.time() - started < LOAD_SECONDS:
            return
        self._load_checked = started
        loaded = await asyncio.get_running_loop().run_in_executor(None, cordial.game_loaded, self.profile_dir, started)
        if loaded is False:
            self.events.add("roblox.stuck_loading", seconds=LOAD_SECONDS)
            await self.roblox.stop()  # the next tick starts it again, on the same link

    async def _start_macro(self):
        self._start_sent = time.time()
        result = await self.macro.call("start")
        self.events.add("macro.started", ok=bool(result.get("ok")), error=result.get("error"))

    def activity(self):
        """What the account is doing, as one key and the words the dashboard shows. The only place this is decided."""
        if self.phase == "stopped":
            return "stopped", "Switched off"
        if self.phase == "blocked":
            return "blocked", self.problem or "Needs attention"
        if self.phase == "waiting":
            return "waiting", "Waiting for Roblox to download"
        if self.phase == "sign_in":
            return "sign_in", "Sign in to Roblox on the Screen tab"
        if self.phase == "ready":
            return "ready", "Ready: start the macro to open the game"
        if self.roblox.halt_reason:
            return "blocked", self.roblox.halt_reason
        if time.time() < self._held_until:
            return "rejoining", "The macro is rejoining"
        if self._join:
            return "joining", "Changing server"
        if not self.roblox.running:
            return "opening", "Opening the game"
        if not self.game().get("in_game"):
            return "joining", "Joining Bee Swarm Simulator"
        state = self.macro.run_state()
        if state == "running":
            return "running", "Macro running"
        if state == "paused":
            return "paused", "Macro paused"
        return "starting", "Starting the macro"

    async def _roll_back(self):
        """Roblox moved past what this Cordial can load: go back to the build this profile ran last."""
        self.roblox.problem = None
        await self.roblox.stop()
        last = cordial.read_version(self.profile_dir / cordial.LAST_BUILD_FILE)
        pinned = cordial.read_version(self.profile_dir / cordial.PIN_FILE)
        if last and last != pinned and last in self.builds.installed():
            cordial.set_pin(self.profile_dir, last)
            self.record["auto_pinned"] = True
            self.on_change()
            self.events.add("roblox.rolled_back", version=last)
            return
        self.problem = ("Roblox has updated past what this BeeHive supports. "
                        "Update BeeHive (docker pull, then restart) to continue.")
        self.events.add("roblox.incompatible")

    def clear_auto_pin(self):
        """After an image update: try the newest build again."""
        if self.record.get("auto_pinned"):
            cordial.set_pin(self.profile_dir, None)
            self.record["auto_pinned"] = False
            self.problem = None

    def pinned(self):
        return cordial.read_version(self.profile_dir / cordial.PIN_FILE)

    # ---- commands ----

    async def set_enabled(self, enabled):
        self.record["enabled"] = enabled
        if enabled:
            self.problem = None
        self.on_change()
        self.poke()

    async def set_macro(self, on):
        """The dashboard's Start/Stop: opens the game and runs the macro in it, or ends both."""
        self.record["macro_on"] = on
        self.on_change()
        self._held_until = 0
        self.events.add("macro.on" if on else "macro.off")
        self.poke()

    async def macro_command(self, action):
        """Pause and resume go straight to the macro; they leave the game as it is."""
        if self.macro.run_state() not in ("running", "paused"):
            return {"ok": False, "error": "The macro is not running."}
        result = await self.macro.call(action)
        self.events.add("macro." + action, ok=bool(result.get("ok")))
        await self.macro.refresh()
        return result

    async def join(self, link, by):
        """Send the game to a server: into the running client when there is one, else on the next start."""
        self.join_link = link
        self._held_until = 0
        self.events.add("roblox.join", link=link, by=by)
        if self.phase == "playing" and self.roblox.running:
            reply = await devctl(self._devctl_socket(), f"join {link}")
            if reply and reply.startswith("ok"):
                self._join = {"joins": self.control.joins, "deadline": time.time() + JOIN_GRACE_SECONDS}
            else:
                self.events.add("roblox.join_restart", reason=reply or "the game did not answer")
                await self.roblox.stop()
        self.poke()

    async def restart_roblox(self):
        await self.roblox.stop()
        self.roblox.halt_reason = None
        self.poke()

    async def request_sign_in(self, wanted):
        self.sign_in_requested = wanted
        self.poke()

    # ---- live screen ----

    async def vnc_attach(self):
        self.vnc_viewers += 1
        if self._vnc_idle:
            self._vnc_idle.cancel()
            self._vnc_idle = None
        if not self.vnc.running:
            await self.vnc.start()
            for _ in range(50):
                if await _port_open("127.0.0.1", self.vnc_port):
                    break
                await asyncio.sleep(0.1)

    def vnc_detach(self):
        self.vnc_viewers = max(0, self.vnc_viewers - 1)
        if self.vnc_viewers == 0:
            self._vnc_idle = asyncio.create_task(self._vnc_idle_stop())

    async def _vnc_idle_stop(self):
        await asyncio.sleep(60)
        if self.vnc_viewers == 0:
            await self.vnc.stop()

    async def screenshot(self, width):
        """A JPEG of the account's desktop, `width` pixels wide, or None when there is no desktop."""
        if not self.desktop.running:
            return None
        scale = min(1.0, width / self.cfg.width)
        try:
            proc = await asyncio.create_subprocess_exec(
                # Debian's grim has no JPEG encoder; take raw pixels and encode here
                "grim", "-t", "ppm", "-s", f"{scale:.3f}", "-",
                env=dict(self._base_env(), WAYLAND_DISPLAY="wayland-1"),
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
            out, err = await asyncio.wait_for(proc.communicate(), 10)
        except (OSError, asyncio.TimeoutError) as e:
            log.warning("screenshot failed: %s", e)
            return None
        if proc.returncode != 0:
            log.warning("screenshot failed: %s", err.decode(errors="replace").strip()[:200])
            return None
        return await asyncio.get_running_loop().run_in_executor(None, ppm_to_jpeg, out)

    # ---- the macro's side: a 0600 Unix socket only the macro gets the token for ----

    async def _start_ipc(self):
        sock = self.run_dir / "hub.sock"
        sock.unlink(missing_ok=True)
        app = web.Application(middlewares=[self._ipc_auth], client_max_size=64 * 1024)
        app.router.add_post("/local/client/join", self._ipc_join)
        app.router.add_post("/local/client/start", self._ipc_start)
        app.router.add_post("/local/client/stop", self._ipc_stop)
        app.router.add_post("/local/event", self._ipc_event)
        self._ipc = web.AppRunner(app, access_log=None)
        await self._ipc.setup()
        await web.UnixSite(self._ipc, str(sock)).start()
        os.chmod(sock, 0o600)

    @web.middleware
    async def _ipc_auth(self, request, handler):
        if not hmac.compare_digest(request.headers.get("X-Beehive-Local-Token", "").encode(), self.ipc_token.encode()):
            return web.json_response({"ok": False, "error": "unauthorized"}, status=401)
        return await handler(request)

    async def _ipc_join(self, request):
        body = await _json(request)
        try:
            link, _ = normalize_join_link(body.get("link", ""))
        except ValueError as e:
            self.events.add("roblox.join_refused", error=str(e))
            return web.json_response({"ok": False, "error": str(e)}, status=400)
        await self.join(link, by="macro")
        return web.json_response({"ok": True})

    async def _ipc_start(self, request):
        # the macro wants the game back after closing it
        self._held_until = 0
        self.poke()
        return web.json_response({"ok": True})

    async def _ipc_stop(self, request):
        # the macro closes the game to rejoin; keep it closed until it asks again
        self.events.add("roblox.stop", by="macro")
        self._held_until = time.time() + MACRO_HOLD_SECONDS
        await self.roblox.stop()
        self.control.forget()
        return web.json_response({"ok": True})

    async def _ipc_event(self, request):
        body = await _json(request)
        kind = str(body.get("kind", "macro.event"))[:64]
        self.events.add(kind, title=str(body.get("title", ""))[:200], text=str(body.get("text", ""))[:2000])
        return web.json_response({"ok": True})

    # ---- state ----

    def game(self):
        return dict(self.control.game)

    def processes(self):
        return {"desktop": self.desktop, "roblox": self.roblox, "macro": self.macro.proc, "screen": self.vnc,
                "audio": self.audio, "seat": self.seat, "capture": self.capture}

    async def status(self, stats):
        """The snapshot the dashboard shows. Built from what the loop already knows; asks nobody."""
        key, label = self.activity()
        macro = self.macro.state
        return {
            "name": self.name,
            "phase": self.phase,
            "activity": {"key": key, "label": label},
            "macro_on": self.macro_on,
            "problem": self.problem or self.roblox.halt_reason,
            "uptime_seconds": round(time.time() - self.started),
            "graphics": "cpu_fallback" if self.gpu_failed else "gpu" if render_node() else "cpu",
            "game": self.game(),
            "roblox": {"running": self.roblox.running, "restarts": self.roblox.restarts,
                       "pinned": self.pinned(), "join_link": self.join_link},
            "macro": {"run_state": self.macro.run_state(), "status": macro.get("status"),
                      "profile": macro.get("profile"), "version": macro.get("version"),
                      "running": self.macro.proc.running},
            "screen": {"viewers": self.vnc_viewers},
            "resources": {name: stats.process(p.state()["pid"]) for name, p in self.processes().items()
                          if p.running},
            "last_event": (self.events.since(0, 1) or [{"seq": 0}])[-1]["seq"],
        }


async def hover_while_loading(path, at, joined=lambda: False, seconds=HOVER_SECONDS, after=HOVER_AFTER_JOIN,
                              every=0.25):
    """Keep a mouse pointer moving over the game while it loads. Returns how many moves Cordial took.

    A game decides at spawn whether the player has a mouse and keyboard, from the input it has seen by
    then. On a desktop nobody touches, it has seen none and picks the phone controls; Bee Swarm's own
    controls then fail (MasterControl: "attempt to index nil with 'Current'") and it never leaves its
    loading screen. Cordial re-sends a hover while a game loads, but only once a pointer has been seen,
    so this is that first pointer, and a few more in case the game starts before Cordial's socket does.
    It keeps on until a little after the game has joined: a first load after a restart of the container
    (cold caches, assets to download) takes well over a minute, and a fixed 30 s ran out before it.
    """
    deadline = time.monotonic() + seconds
    seen_join = False
    moved = 0
    while time.monotonic() < deadline:
        if not seen_join and joined():
            seen_join = True
            deadline = min(deadline, time.monotonic() + after)
        if await devctl(path, f"move {at[0]} {at[1]}", timeout=1) == "ok":
            moved += 1
        await asyncio.sleep(every)
    return moved


async def devctl(path, line, timeout=5):
    """One command to Cordial's control socket. Its reply line, or None when the game is not there."""
    try:
        reader, writer = await asyncio.wait_for(asyncio.open_unix_connection(str(path)), timeout)
    except (OSError, asyncio.TimeoutError):
        return None
    try:
        writer.write((line + "\n").encode())
        await writer.drain()
        return (await asyncio.wait_for(reader.readline(), timeout)).decode(errors="replace").strip()
    except (OSError, asyncio.TimeoutError):
        return None
    finally:
        writer.close()


async def _wait_for(path, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            return True
        await asyncio.sleep(0.2)
    log.warning("timed out waiting for %s", path)
    return False


async def _port_open(host, port):
    try:
        _, writer = await asyncio.open_connection(host, port)
        writer.close()
        return True
    except OSError:
        return False


async def _json(request):
    try:
        body = await request.json()
    except ValueError:
        return {}
    return body if isinstance(body, dict) else {}
