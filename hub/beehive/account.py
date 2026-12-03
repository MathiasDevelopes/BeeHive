"""One Roblox account: its own small Wayland desktop, its Roblox client, and its macro.

An account is always in one phase, worked out from what is on disk rather than
from a mode someone set:

  stopped   the user stopped it
  waiting   no Roblox build downloaded yet (the hub is fetching one)
  sign_in   no saved session: Roblox's launcher is on the screen for the user
            to sign in, over the live screen in the browser
  playing   signed in: Roblox runs fullscreen in Bee Swarm Simulator and the
            macro is ready
  blocked   something only a BeeHive update can fix; `problem` says what

The desktop (sway, headless, on the GPU when there is one) stays up through
every phase, so signing in and playing happen in the same session. While the
macro still reads the screen through X11, `playing` adds a rootful Xwayland
window that fills the desktop and Roblox draws into it.
"""

import asyncio
import glob
import hmac
import io
import logging
import os
import secrets
import time
from pathlib import Path

from aiohttp import web

from . import cordial
from .cordial import CordialProcess, RuntimeControl, normalize_join_link
from .macro import Macro
from .procs import Events, Managed

log = logging.getLogger("beehive.account")

PHASES = ("stopped", "waiting", "sign_in", "playing", "blocked")
TICK_SECONDS = 3


def render_node():
    nodes = sorted(glob.glob("/dev/dri/renderD*"))
    return next((n for n in nodes if os.access(n, os.R_OK | os.W_OK)), None)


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
        self.join_link = None
        self.sign_in_requested = False
        self.started = time.time()

        self.run_dir = cfg.run / self.name
        self.profile = self.name
        self.profile_dir = cfg.profile_dir(self.profile)
        self.x_display = f":{10 + self.slot}"
        self.vnc_port = 5900 + self.slot

        self.desktop = Managed("desktop", self.events)
        self.xwayland = Managed("xwayland", self.events)
        self.vnc = Managed("screen", self.events)
        self.roblox = CordialProcess(self.events)
        self.control = RuntimeControl(self.profile_dir, self.events, self.roblox)
        self.ipc_token = secrets.token_urlsafe(32)
        self.macro = Macro(
            src=cfg.fuzzy_src, app=cfg.data / "accounts" / self.name / "macro",
            port=8700 + self.slot, display=self.x_display,
            ipc_socket=self.run_dir / "hub.sock", ipc_token=self.ipc_token,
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

    def _xdg_runtime(self):
        return self.run_dir / "xdg"

    def _base_env(self):
        keep = ("PATH", "LANG", "TZ", "HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
                "CORDIAL_SECRET_STORE", "CORDIAL_THROTTLE", "GSK_RENDERER", "GTK_A11Y", "NO_AT_BRIDGE")
        env = {k: os.environ[k] for k in keep if k in os.environ}
        env["XDG_RUNTIME_DIR"] = str(self._xdg_runtime())
        return env

    def _desktop_env(self):
        env = self._base_env()
        node = render_node()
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
            "PIPEWIRE_REMOTE": "beehive-none",  # no sound server; fail fast instead of probing
        })
        if self.cfg.graphics_backend != "auto":
            env["CORDIAL_GRAPHICS"] = self.cfg.graphics_backend
        if playing:
            env.update({
                "DISPLAY": self.x_display, "CORDIAL_X11": "1", "CORDIAL_FULLSCREEN": "1",
                "CORDIAL_RESOLUTION": f"{self.cfg.width}x{self.cfg.height}",
                # patches/cordial: signed in, the cold-start join link is ignored; send it again after Home
                "CORDIAL_DEEPLINK_REPUBLISH_AFTER_HOME_MS": "3000",
            })
        else:
            env.update({
                "WAYLAND_DISPLAY": "wayland-1",
                # the sign-in web view; WebKit's own sandbox needs user namespaces the container doesn't grant
                "WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS": "1",
            })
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
        Path("/tmp/.X11-unix").mkdir(mode=0o1777, exist_ok=True)
        self.desktop.configure(["sway", "--unsupported-gpu", "-c", str(self._write_sway_config())],
                               env=self._desktop_env())
        self.vnc.configure(["wayvnc", "--output=HEADLESS-1", "--max-fps=15", "127.0.0.1", str(self.vnc_port)],
                           env=dict(self._base_env(), WAYLAND_DISPLAY="wayland-1"))
        self.xwayland.configure([
            "Xwayland", self.x_display, "-geometry", f"{self.cfg.width}x{self.cfg.height}",
            "-nolisten", "tcp", "-noreset", "+extension", "XTEST",
        ], env=dict(self._base_env(), WAYLAND_DISPLAY="wayland-1"))
        await self._start_ipc()
        self._task = asyncio.create_task(self._loop(), name=f"account:{self.name}")
        asyncio.create_task(self.macro.watchdog(), name=f"macro-watchdog:{self.name}")

    async def shutdown(self):
        if self._task:
            self._task.cancel()
        await self._stop_playing()
        for proc in (self.roblox, self.vnc, self.desktop):
            await proc.stop()
        await self.macro.close()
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
        return "playing"

    async def reconcile(self):
        if self.roblox.problem == "incompatible":
            await self._roll_back()
        phase = self.wanted_phase()
        if phase != self.phase:
            self.events.add("account.phase", phase=phase, previous=self.phase)
            await self._leave(self.phase)
            self.phase = phase
        if phase == "stopped":
            return
        if not await self._ensure_desktop():
            return
        if phase == "sign_in":
            await self._ensure_roblox(playing=False)
        elif phase == "playing":
            await self._ensure_playing()

    async def _leave(self, phase):
        if phase in ("sign_in", "playing"):
            await self._stop_playing()
            await self.roblox.stop()
            self.control.forget()
        if phase in ("sign_in", "playing", "waiting", "blocked") and self.wanted_phase() == "stopped":
            await self.vnc.stop()
            await self.desktop.stop()

    async def _ensure_desktop(self):
        if self.desktop.running:
            return True
        await self.desktop.start()
        return await _wait_for(self._xdg_runtime() / "wayland-1")

    async def _ensure_roblox(self, playing):
        if self.roblox.want:
            return
        self.roblox.problem = None
        cordial.apply_flags(self.profile_dir, self.cfg.graphics_profile, self.events)
        if playing:
            argv = ["cordial", "--profile", self.profile, "--play", "--fullscreen"]
            argv += [self.join_link] if self.join_link else ["--place-id", str(self.cfg.place_id)]
        else:
            argv = ["cordial", "--profile", self.profile]  # the launcher: sign in, settings
        self.roblox.configure(argv, env=self._roblox_env(playing), cwd=str(self.cfg.data))
        await self.roblox.start()
        self.control.watch()

    async def _ensure_playing(self):
        if not self.xwayland.running:
            await self.xwayland.start()
            if not await _wait_for(Path("/tmp/.X11-unix") / f"X{self.x_display.lstrip(':')}"):
                return
        await self._ensure_roblox(playing=True)
        if not self.macro.proc.want:
            await self.macro.start()
            if self.cfg.autostart_macro:
                asyncio.create_task(self._autostart_macro())

    async def _stop_playing(self):
        await self.macro.stop()
        await self.xwayland.stop()

    async def _autostart_macro(self):
        for _ in range(60):
            await asyncio.sleep(5)
            if self.phase != "playing":
                return
            if self.game().get("in_game"):
                if (await self.macro.api("POST", "start")).get("ok"):
                    self.events.add("macro.autostart")
                    return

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

    async def restart_roblox(self, link=None):
        if link is not None:
            self.join_link = link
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
        if self.phase != "playing" or not self.xwayland.running:
            return None
        return await asyncio.get_running_loop().run_in_executor(None, _grab_jpeg, self.x_display, width)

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
        self.events.add("roblox.join", link=link, by="macro")
        await self.restart_roblox(link)
        return web.json_response({"ok": True})

    async def _ipc_start(self, request):
        await self.restart_roblox()
        return web.json_response({"ok": True})

    async def _ipc_stop(self, request):
        self.events.add("roblox.stop", by="macro")
        await self.roblox.stop()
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
        return {"desktop": self.desktop, "roblox": self.roblox, "macro": self.macro.proc,
                "xwayland": self.xwayland, "screen": self.vnc}

    async def status(self, stats):
        macro = await self.macro.status() if self.phase == "playing" else {"ok": False}
        return {
            "name": self.name,
            "phase": self.phase,
            "problem": self.problem or self.roblox.halt_reason,
            "uptime_seconds": round(time.time() - self.started),
            "game": self.game(),
            "roblox": {"running": self.roblox.running, "restarts": self.roblox.restarts,
                       "pinned": self.pinned(), "join_link": self.join_link},
            "macro": {k: v for k, v in macro.items() if k != "process"} | {"running": self.macro.proc.running},
            "screen": {"viewers": self.vnc_viewers},
            "resources": {name: stats.process(p.state()["pid"]) for name, p in self.processes().items()
                          if p.running},
            "last_event": (self.events.since(0, 1) or [{"seq": 0}])[-1]["seq"],
        }


def _grab_jpeg(display, width):
    try:
        from PIL import ImageGrab
        img = ImageGrab.grab(xdisplay=display)
        height = max(1, int(img.height * width / img.width))
        img = img.convert("RGB").resize((width, height))
        buf = io.BytesIO()
        img.save(buf, "JPEG", quality=70)
        return buf.getvalue()
    except Exception as e:  # a dying display must not take the request handler with it
        log.warning("screenshot failed: %s", e)
        return None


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
