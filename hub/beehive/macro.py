"""The macro (Fuzzy Macro, patched for Linux) as a supervised child of one account.

Both directions are Unix sockets in the account's 0700 run directory: the hub
drives the macro over macro.sock (JSON lines: status, start, settings, ...),
and the macro asks the hub for Roblox over hub.sock (see Account._start_ipc).
Fuzzy writes next to its own code, so each account runs its own copy under
/data that keeps the user's state across image updates.
"""

import asyncio
import json
import logging
import os
import shutil
import time

from .procs import Managed

log = logging.getLogger("beehive.macro")

# Paths inside Fuzzy's tree that hold the user's state. They live in the copy
# on /data and are never replaced when a newer image brings newer code.
PERSISTENT = ("settings", "src/data/user", "src/models", "src/.logs")

# Fuzzy's run states, in the words the dashboard uses
MACRO_THREADS = 2  # threads each library under the macro may use (see Macro.env)
RUN_STATES = {0: "stopping", 1: "starting", 2: "running", 3: "stopped", 4: "disconnected", 6: "paused"}


class Macro:
    def __init__(self, *, src, app, run_dir, resolution, xdg_runtime, devctl_socket, ipc_token, python, events):
        self.src, self.app = src, app
        self.socket = run_dir / "macro.sock"
        self.hub_socket = run_dir / "hub.sock"
        self.resolution = resolution
        self.xdg_runtime, self.devctl_socket = xdg_runtime, devctl_socket
        self.capture_socket = xdg_runtime / "capture.sock"
        self.ipc_token = ipc_token
        self.python = python
        self.events = events
        self.proc = Managed("macro", events, max_backoff=120)
        self.state = {}      # the last status the macro gave; refreshed by the account's loop
        self._lock = asyncio.Lock()

    # ---- install ----

    def prepare_app(self):
        """Copy the image's Fuzzy tree to /data on first start and after an image update.

        Fuzzy writes next to its own code (settings, models, reports), and the
        image's /opt is read-only, so it runs from a copy that keeps the
        PERSISTENT directories across updates.
        """
        src, dst = self.src, self.app
        stamp = (src / ".beehive-build").read_text().strip() if (src / ".beehive-build").exists() else "dev"
        marker = dst / ".beehive-build"
        if marker.exists() and marker.read_text().strip() == stamp:
            return
        self.events.add("macro.install", build=stamp)
        dst.mkdir(parents=True, exist_ok=True)
        keep = {dst / p for p in PERSISTENT}
        for path in PERSISTENT:
            if not (dst / path).exists() and (src / path).exists():
                shutil.copytree(src / path, dst / path)
        for entry in src.iterdir():
            target = dst / entry.name
            if entry.is_dir():
                self._sync_dir(entry, target, keep)
            else:
                shutil.copy2(entry, target)
        marker.write_text(stamp)

    def _sync_dir(self, src, dst, keep):
        if dst in keep:
            return
        if any(k.is_relative_to(dst) for k in keep):
            dst.mkdir(parents=True, exist_ok=True)
            for entry in src.iterdir():
                target = dst / entry.name
                if entry.is_dir():
                    self._sync_dir(entry, target, keep)
                else:
                    shutil.copy2(entry, target)
            return
        if dst.exists():
            shutil.rmtree(dst)
        shutil.copytree(src, dst, symlinks=True)

    # ---- process ----

    def env(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith("BEEHIVE_")}
        env.update({
            # eyes: beehive-capture reads the account's desktop; hands: Cordial's control socket
            "XDG_RUNTIME_DIR": str(self.xdg_runtime),
            "WAYLAND_DISPLAY": "wayland-1",
            "BEEHIVE_DEVCTL_SOCKET": str(self.devctl_socket),
            "BEEHIVE_CAPTURE_SOCKET": str(self.capture_socket),
            "BEEHIVE_RESOLUTION": f"{self.resolution[0]}x{self.resolution[1]}",
            "BEEHIVE_MACRO_SOCKET": str(self.socket),
            "BEEHIVE_HUB_SOCKET": str(self.hub_socket),
            "BEEHIVE_LOCAL_TOKEN": self.ipc_token,
            "FUZZY_HEADLESS": "1",
            "FUZZY_DISABLE_SELF_UPDATE": "1",
            "PYTHONUNBUFFERED": "1",
        })
        # The libraries under the macro (ONNX Runtime for reading text, OpenCV, NumPy's BLAS) each start a
        # thread per core. One macro then spikes to every core, and several fight each other.
        for var in ("OMP_NUM_THREADS", "MKL_NUM_THREADS", "NUMEXPR_NUM_THREADS",
                    "OPENCV_FOR_THREADS_NUM", "FUZZY_OCR_THREADS"):
            env[var] = str(MACRO_THREADS)
        # The macro does no linear algebra, but OpenBLAS's idle helper threads still spin after each
        # NumPy call: about 0.6 ms of CPU per screen picture, measured. One thread has none.
        env["OPENBLAS_NUM_THREADS"] = "1"
        return env

    async def start(self):
        if self.proc.want:
            return
        await asyncio.get_running_loop().run_in_executor(None, self.prepare_app)
        self.proc.configure([self.python, "main.py"], env=self.env(), cwd=str(self.app / "src"))
        await self.proc.start()

    async def stop(self):
        if self.proc.running:
            await self.call("stop")
        await self.proc.stop()
        self.state = {}

    def run_state(self):
        """running | paused | starting | stopping | stopped, or None while the macro can't be asked."""
        return RUN_STATES.get(self.state.get("run_state")) if self.state.get("ok") else None

    async def refresh(self):
        """Ask the macro how it is. Called by the account's one loop, never per request."""
        if not self.proc.running:
            self.state = {}
            return
        result = await self.call("status", timeout=3)
        if result.get("ok"):
            self.state = result
        elif time.time() - (self.proc.state()["since"] or 0) > 90:
            # alive but not answering: its main thread is gone; a restart is the only fix
            self.events.add("macro.unresponsive", error=result.get("error"))
            self.state = {}
            await self.proc.restart_now()

    # ---- the socket ----

    async def call(self, cmd, timeout=10, **args):
        """One command over macro.sock. Always returns a dict with "ok"."""
        async with self._lock:  # one request at a time keeps the protocol one line in, one line out
            try:
                reader, writer = await asyncio.wait_for(
                    asyncio.open_unix_connection(str(self.socket), limit=4 * 1024 * 1024), timeout)
            except (OSError, asyncio.TimeoutError):
                return {"ok": False, "error": "the macro is starting"}
            try:
                writer.write((json.dumps({"cmd": cmd, "args": args}) + "\n").encode())
                await writer.drain()
                line = await asyncio.wait_for(reader.readline(), timeout)
                reply = json.loads(line)
                return reply if isinstance(reply, dict) else {"ok": False, "error": "bad reply"}
            except (OSError, asyncio.TimeoutError, ValueError) as e:
                return {"ok": False, "error": f"the macro did not answer ({e.__class__.__name__})"}
            finally:
                writer.close()
