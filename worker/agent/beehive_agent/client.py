"""The display server and the Roblox client (Cordial), in run or setup mode.

run    An X display at the game resolution; Cordial `--play` fullscreen on X11.
       This is what the macro drives (X11 capture and XTEST input). X11 has no
       web views, so it cannot sign in. Two ways to provide that X display:
         cpu  Xvfb. Roblox renders in software (lavapipe), which needs many
              cores and still struggles at 1080p.
         gpu  sway, headless but rendering on the GPU's render node, with a
              rootful Xwayland in it as the X display. Roblox's Vulkan then
              runs on the GPU and presents to Xwayland. Chosen automatically
              when a /dev/dri render node is passed into the container.
setup  sway (headless Wayland) + wayvnc; Cordial's normal launcher window, so
       you can download the Roblox build and sign in over noVNC. The session
       is saved in the profile (CORDIAL_SECRET_STORE=file) for run mode.
"""

import asyncio
import glob
import json
import logging
import os
import re
import shutil
import time
import urllib.parse
from pathlib import Path

from .procs import Managed

log = logging.getLogger("beehive.client")

FLAG_PROFILES = Path("/etc/beehive/cordial")

# Join links Fuzzy (or the control plane) may ask for. Everything else is refused.
_PLACE = r"(?P<place>[1-9][0-9]{0,15})"
_LINK_PATTERNS = [
    re.compile(r"^roblox://place[Ii][Dd]=" + _PLACE + r"(?P<rest>(&[A-Za-z]+=[A-Za-z0-9_.\-]{1,128}){0,3})$"),
    re.compile(r"^roblox://experiences/start\?place[Ii]d=" + _PLACE + r"(?P<rest>(&[A-Za-z]+=[A-Za-z0-9_.\-]{1,128}){0,3})$"),
]
_SHARE = re.compile(r"^roblox://navigation/share_links\?code=[A-Za-z0-9_\-]{1,128}&type=(Server|ExperienceInvite|ExperienceDetails)$")
_ALLOWED_PARAMS = {"gameInstanceId", "linkCode", "accessCode"}


def normalize_join_link(link: str):
    """A join link in the one shape the Android engine was measured to act on
    (Cordial's deeplink.rs): roblox://experiences/start?placeId=N[&...].
    Returns (link, place_id) or raises ValueError."""
    link = (link or "").strip()
    if _SHARE.match(link):
        return link, None
    for pattern in _LINK_PATTERNS:
        m = pattern.match(link)
        if not m:
            continue
        params = urllib.parse.parse_qsl(m.group("rest").lstrip("&"))
        extra = [(k, v) for k, v in params if k in _ALLOWED_PARAMS]
        if len(extra) != len(params):
            raise ValueError("join link has parameters beehive does not pass on")
        query = urllib.parse.urlencode([("placeId", m.group("place"))] + extra)
        return f"roblox://experiences/start?{query}", int(m.group("place"))
    raise ValueError("not a Roblox join link beehive accepts")


class CordialProcess(Managed):
    """Cordial, plus what it prints that is worth knowing."""

    def __init__(self, events):
        super().__init__("cordial", events)
        self.game = {}

    def on_line(self, text):
        # cheap signals from the launcher/runtime output; the control socket gives the exact ones
        lowered = text.lower()
        if "there is no roblox build to run" in lowered:
            # restarting won't help: Roblox has to be downloaded in setup mode first
            self.halt_reason = "needs setup: no Roblox build downloaded yet"
        if "[secrets]" in lowered and "plaintext" in lowered:
            self.game["secret_store"] = "file"
        if "signed out" in lowered or "landing page" in lowered:
            self.game["signed_in"] = False


class Client:
    def __init__(self, cfg, events):
        self.cfg = cfg
        self.events = events
        self.display = Managed("display", events)
        self.xwayland = Managed("xwayland", events)
        self.vnc = Managed("vnc", events)
        self.compositor_vnc = None
        self.cordial = CordialProcess(events)
        self.mode = cfg.mode
        self.join_link = None
        self.vnc_clients = 0
        self._vnc_idle_task = None
        self.control = RuntimeControl(cfg, events, self.cordial)

    # ---- environment ----

    def base_env(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith("BEEHIVE_") and k not in ("FUZZY_API_TOKEN",)}
        env.update({
            "XDG_RUNTIME_DIR": str(self.cfg.run_dir / "xdg"),
            "CORDIAL_SECRET_STORE": "file",
            "CORDIAL_THROTTLE": "off",
            "CORDIAL_FRAME_RATE_LIMIT": str(self.cfg.fps),
            "SDL_AUDIODRIVER": "dummy",
            "PIPEWIRE_REMOTE": "beehive-none",  # no sound server; fail fast instead of probing
        })
        if self.cfg.graphics_backend in ("vulkan", "gles"):
            env["CORDIAL_GRAPHICS"] = self.cfg.graphics_backend
        if self.mode == "run":
            env.update({
                "DISPLAY": self.cfg.display, "CORDIAL_X11": "1", "CORDIAL_FULLSCREEN": "1",
                # with no window manager, Cordial's X11 "fullscreen" keeps the requested size
                # (1280x720 by default), so ask for exactly the display's size
                "CORDIAL_RESOLUTION": f"{self.cfg.width}x{self.cfg.height}",
                # patches/cordial: signed in, the cold-start join link is ignored; send it again after Home
                "CORDIAL_DEEPLINK_REPUBLISH_AFTER_HOME_MS": "3000",
            })
            env.pop("WAYLAND_DISPLAY", None)
        else:
            env.update({
                "WAYLAND_DISPLAY": "wayland-1",
                # the sign-in web view; WebKit's own sandbox needs user namespaces the container doesn't grant
                "WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS": "1",
            })
            env.pop("DISPLAY", None)
        return env

    def prepare_dirs(self):
        (self.cfg.run_dir / "xdg").mkdir(parents=True, exist_ok=True, mode=0o700)
        for sub in ("home", "xdg/data", "xdg/config", "xdg/state", "xdg/cache"):
            (self.cfg.data / sub).mkdir(parents=True, exist_ok=True)

    def apply_flags(self):
        """Merge the managed FastFlag profile into the Cordial profile's flags.json; user keys survive."""
        profile_dir = self.cfg.cordial_profile_dir
        profile_dir.mkdir(parents=True, exist_ok=True)
        path = profile_dir / "flags.json"
        current = {}
        if path.exists():
            try:
                current = json.loads(path.read_text() or "{}")
            except ValueError:
                self.events.add("flags.unreadable", path=str(path))
                return
        managed_path = FLAG_PROFILES / f"flags.{self.cfg.graphics_profile}.json"
        state_path = profile_dir / ".beehive-managed-flags.json"
        previous = set(json.loads(state_path.read_text())) if state_path.exists() else set()
        for key in previous:
            current.pop(key, None)
        managed = json.loads(managed_path.read_text()) if managed_path.exists() else {}
        current.update(managed)
        tmp = path.with_suffix(".tmp")
        tmp.write_text(json.dumps(current, indent=2, sort_keys=True))
        tmp.replace(path)
        state_path.write_text(json.dumps(sorted(managed)))

    # ---- display ----

    def render_node(self):
        nodes = sorted(glob.glob("/dev/dri/renderD*"))
        return next((n for n in nodes if os.access(n, os.R_OK | os.W_OK)), None)

    def backend(self):
        """cpu or gpu, for run mode."""
        if self.cfg.display_backend != "auto":
            return self.cfg.display_backend
        return "gpu" if self.render_node() else "cpu"

    def _sway_env(self, renderer):
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.cfg.run_dir / "xdg"))
        env.update({
            "WLR_BACKENDS": "headless", "WLR_RENDERER": renderer, "WLR_LIBINPUT_NO_DEVICES": "1",
            "WLR_HEADLESS_OUTPUTS": "1", "WLR_NO_HARDWARE_CURSORS": "1",
        })
        node = self.render_node()
        if renderer != "pixman" and node:
            env["WLR_RENDER_DRM_DEVICE"] = node
        return env

    def _write_run_sway_config(self):
        """One headless output exactly the game's size; the rootful Xwayland fills it."""
        path = self.cfg.run_dir / "sway-run.config"
        path.write_text(
            f"output HEADLESS-1 resolution {self.cfg.width}x{self.cfg.height} position 0,0 bg #000000 solid_color\n"
            "default_border none\nfocus_follows_mouse no\nxwayland disable\nbar {\n    mode invisible\n}\n"
        )
        return path

    def configure_display(self):
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.cfg.run_dir / "xdg"))
        x11vnc = [
            "x11vnc", "-display", self.cfg.display, "-localhost", "-rfbport", str(self.cfg.vnc_port),
            "-shared", "-forever", "-nopw", "-noxdamage", "-quiet", "-noipv6",
        ]
        if self.mode == "run" and self.backend() == "cpu":
            self.display.configure([
                "Xvfb", self.cfg.display, "-screen", "0", f"{self.cfg.width}x{self.cfg.height}x24",
                "-nolisten", "tcp", "-noreset", "+extension", "RECORD", "+extension", "XTEST",
                "-dpi", "96",
            ], env=env)
            self.vnc.configure(x11vnc, env=env)
        elif self.mode == "run":
            sway_env = self._sway_env(self.cfg.wlr_renderer)
            self.display.configure(["sway", "--unsupported-gpu", "-c", str(self._write_run_sway_config())],
                                   env=sway_env)
            self.xwayland.configure([
                "Xwayland", self.cfg.display, "-geometry", f"{self.cfg.width}x{self.cfg.height}",
                "-nolisten", "tcp", "-noreset", "+extension", "RECORD", "+extension", "XTEST",
            ], env=dict(sway_env, WAYLAND_DISPLAY="wayland-1"))
            self.vnc.configure(x11vnc, env=env)
        else:
            self.display.configure(["sway", "--unsupported-gpu", "-c", "/etc/beehive/sway.config"],
                                   env=self._sway_env("pixman"))
            self.vnc.configure([
                "wayvnc", "--output=HEADLESS-1", "--max-fps=15", "127.0.0.1", str(self.cfg.vnc_port),
            ], env=dict(env, WAYLAND_DISPLAY="wayland-1"))

    async def _wait_for(self, sock, what, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if sock.exists():
                return True
            await asyncio.sleep(0.2)
        self.events.add("display.timeout", mode=self.mode, waiting_for=what)
        return False

    async def start_display(self):
        # X servers put their socket here; on the tmpfs it may not exist yet, and they won't make it as non-root
        Path("/tmp/.X11-unix").mkdir(mode=0o1777, exist_ok=True)
        x_socket = Path("/tmp/.X11-unix") / f"X{self.cfg.display.lstrip(':')}"
        wayland = self.cfg.run_dir / "xdg" / "wayland-1"
        await self.display.start()
        if self.mode == "run" and self.backend() == "cpu":
            return await self._wait_for(x_socket, "Xvfb")
        if not await self._wait_for(wayland, "sway"):
            return False
        if self.mode == "run":
            await self.xwayland.start()
            return await self._wait_for(x_socket, "Xwayland")
        return True

    # ---- cordial ----

    def cordial_argv(self):
        if self.mode == "setup":
            # the launcher window: Download Roblox, Sign In, Settings
            return ["cordial", "--profile", self.cfg.profile]
        argv = ["cordial", "--profile", self.cfg.profile, "--play", "--fullscreen"]
        if self.join_link:
            argv.append(self.join_link)
        else:
            argv += ["--place-id", str(self.cfg.place_id)]
        return argv

    async def start_all(self):
        self.prepare_dirs()
        self.apply_flags()
        self.configure_display()
        if self.mode == "run":
            self.events.add("display.backend", backend=self.backend(), render_node=self.render_node(),
                            renderer=self.cfg.wlr_renderer if self.backend() == "gpu" else "software")
        await self.start_display()
        if self.mode == "setup":
            await self.vnc.start()  # setup is only useful while someone is looking
        if self.cfg.autostart_client or self.mode == "setup":
            await self.start_client()

    async def start_client(self, link=None):
        if link is not None:
            self.join_link = link
        self.apply_flags()
        self.cordial.configure(self.cordial_argv(), env=self.base_env(), cwd=str(self.cfg.data))
        if self.cordial.running:
            await self.cordial.restart_now()
        else:
            await self.cordial.start()
        self.control.watch()

    async def stop_client(self):
        await self.cordial.stop()
        self.control.forget()

    async def switch_mode(self, mode):
        if mode == self.mode:
            return
        self.events.add("mode.switch", to=mode)
        if self._vnc_idle_task:  # a run-mode idle timer must not stop setup mode's VNC
            self._vnc_idle_task.cancel()
            self._vnc_idle_task = None
        await self.cordial.stop()
        await self.vnc.stop()
        await self.xwayland.stop()
        await self.display.stop()
        self.mode = mode
        self.join_link = None
        await self.start_all()

    async def shutdown(self):
        await self.cordial.stop()
        await self.vnc.stop()
        await self.xwayland.stop()
        await self.display.stop()

    # ---- on-demand VNC (run mode polls the framebuffer, so only run it while watched) ----

    async def vnc_attach(self):
        self.vnc_clients += 1
        if self._vnc_idle_task:
            self._vnc_idle_task.cancel()
            self._vnc_idle_task = None
        if not self.vnc.running:
            await self.vnc.start()
            for _ in range(50):
                if await _port_open("127.0.0.1", self.cfg.vnc_port):
                    break
                await asyncio.sleep(0.1)

    def vnc_detach(self):
        self.vnc_clients = max(0, self.vnc_clients - 1)
        if self.vnc_clients == 0 and self.mode == "run":
            self._vnc_idle_task = asyncio.create_task(self._vnc_idle_stop())

    async def _vnc_idle_stop(self):
        await asyncio.sleep(60)
        if self.vnc_clients == 0 and self.mode == "run":
            await self.vnc.stop()

    # ---- setup state ----

    def setup_state(self):
        data_home = Path(os.environ.get("XDG_DATA_HOME", str(self.cfg.data / "xdg" / "data")))
        builds = data_home / "cordial" / "builds"
        build_present = builds.is_dir() and any(builds.iterdir())
        profile = self.cfg.cordial_profile_dir
        # the 0600 session file Cordial keeps with CORDIAL_SECRET_STORE=file
        session_files = [p.name for p in profile.glob("*") if p.name in ("cookies", "identity", "session")] if profile.is_dir() else []
        return {"build_present": build_present, "session_saved": bool(session_files), "profile": self.cfg.profile}

    def state(self):
        return {
            "mode": self.mode,
            "resolution": f"{self.cfg.width}x{self.cfg.height}",
            "display_backend": self.backend() if self.mode == "run" else "setup",
            "fps_cap": self.cfg.fps,
            "graphics": self.cfg.graphics_profile,
            "join_link": self.join_link,
            "display": self.display.state(),
            "xwayland": self.xwayland.state(),
            "vnc": {**self.vnc.state(), "viewers": self.vnc_clients},
            "cordial": self.cordial.state(),
            "game": {**self.cordial.game, **self.control.game},
            "setup": self.setup_state(),
        }


class RuntimeControl:
    """Reads game events from Cordial's runtime control socket (docs/runtime-spec.md).

    The runtime listens on <profile>/runtime/<session>/ctl.sock. A new controller
    supersedes the launcher's connection; the launcher then stops sending, which
    is fine here because the agent owns starting and stopping the client.
    """

    def __init__(self, cfg, events, cordial):
        self.cfg = cfg
        self.events = events
        self.cordial = cordial
        self.game = {}
        self._task = None

    def watch(self):
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._run(), name="cordial-control")

    def forget(self):
        self.game = {}

    def _socket(self):
        runtime = self.cfg.cordial_profile_dir / "runtime"
        if not runtime.is_dir():
            return None
        socks = sorted(runtime.glob("*/ctl.sock"), key=lambda p: p.stat().st_mtime, reverse=True)
        return socks[0] if socks else None

    async def _run(self):
        while self.cordial.want:
            path = self._socket()
            if path is None or not self.cordial.running:
                await asyncio.sleep(2)
                continue
            try:
                await self._session(path)
            except (OSError, asyncio.IncompleteReadError, ValueError) as e:
                log.debug("control socket %s: %s", path, e)
            await asyncio.sleep(3)

    async def _session(self, path):
        reader, writer = await asyncio.open_unix_connection(str(path), limit=70000)
        try:
            hello = {"id": 1, "m": "hello", "p": {
                "protocol": {"major": 1, "minor": 0}, "cordial": "beehive-agent",
                "session": path.parent.name, "reattach": True,
                "caps": {"lifecycle": 1, "events.core": 1, "state": 1},
            }}
            writer.write((json.dumps(hello) + "\n").encode())
            writer.write((json.dumps({"id": 2, "m": "state.get"}) + "\n").encode())
            await writer.drain()
            while self.cordial.running:
                line = await reader.readline()
                if not line:
                    return
                msg = json.loads(line)
                if msg.get("id") == 1 and msg.get("ok"):
                    client = (msg.get("p") or {}).get("client") or {}
                    self.game["client_version"] = client.get("version")
                elif msg.get("id") == 2 and msg.get("ok"):
                    p = msg.get("p") or {}
                    self._apply("game.joined", p.get("game_joined"))
                    self._apply("session.state", p.get("session_state"))
                    self._apply("engine.version", p.get("engine_version"))
                elif "ev" in msg:
                    self._apply(msg["ev"], msg.get("p"))
                    if msg["ev"] == "bye":
                        return
        finally:
            writer.close()

    def _apply(self, event, p):
        if not p:
            return
        if event == "game.joined":
            self.game.update({"in_game": True, "place_id": p.get("place_id"), "job_id": p.get("job_id"),
                              "joined_at": p.get("at")})
            self.events.add("game.joined", place_id=p.get("place_id"), job_id=p.get("job_id"))
        elif event == "game.left":
            self.game.update({"in_game": False, "left_at": p.get("at")})
            self.events.add("game.left")
        elif event == "session.state":
            self.game.update({"signed_in": p.get("signed_in"), "user_id": p.get("user_id")})
        elif event == "engine.version":
            self.game["engine_version"] = p.get("version")


async def _port_open(host, port):
    try:
        _, writer = await asyncio.open_connection(host, port)
        writer.close()
        return True
    except OSError:
        return False
