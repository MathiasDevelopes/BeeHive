"""Fuzzy Macro (patched for Linux) as a supervised child, and a client for its control API."""

import asyncio
import json
import logging
import os
import shutil
import time
from pathlib import Path

import aiohttp

from .procs import Managed

log = logging.getLogger("beehive.macro")

# Paths inside Fuzzy's tree that hold the user's state. They live in the copy
# on /data and are never replaced when a newer image brings newer code.
PERSISTENT = ("settings", "src/data/user", "src/models", "src/.logs")


class Macro:
    def __init__(self, cfg, events):
        self.cfg = cfg
        self.events = events
        self.proc = Managed("fuzzy", events, max_backoff=120)
        self.base = f"http://127.0.0.1:{cfg.fuzzy_port}"
        self._session = None
        self.last_status = None

    # ---- install ----

    def prepare_app(self):
        """Copy the image's Fuzzy tree to /data on first start and after an image update.

        Fuzzy writes next to its own code (settings, models, reports), and the
        image's /opt is read-only, so it runs from a copy that keeps the
        PERSISTENT directories across updates.
        """
        src, dst = self.cfg.fuzzy_src, self.cfg.fuzzy_app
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
        env = {k: v for k, v in os.environ.items() if not k.startswith("BEEHIVE_") or k == "BEEHIVE_ROBLOX_WINDOW_HINTS"}
        env.update({
            "DISPLAY": self.cfg.display,
            "FUZZY_HEADLESS": "1",
            "FUZZY_BIND": "127.0.0.1",
            "FUZZY_PORT": str(self.cfg.fuzzy_port),
            "FUZZY_API_TOKEN": self.cfg.fuzzy_token,
            "FUZZY_DISABLE_SELF_UPDATE": "1",
            "BEEHIVE_AGENT_SOCKET": str(self.cfg.local_socket),
            "BEEHIVE_LOCAL_TOKEN": self.cfg.local_token,
            "PYTHONUNBUFFERED": "1",
        })
        return env

    async def start(self):
        self.prepare_app()
        python = os.environ.get("BEEHIVE_FUZZY_PYTHON", "/opt/fuzzy/venv/bin/python")
        self.proc.configure([python, "main.py"], env=self.env(), cwd=str(self.cfg.fuzzy_app / "src"))
        await self.proc.start()

    async def stop(self):
        if self.proc.running:
            await self.api("POST", "stop")
        await self.proc.stop()

    async def watchdog(self, interval=15, misses_allowed=4, grace=90):
        """Restart Fuzzy when its process is alive but its UI/API no longer answers
        (a crashed main thread takes the web server with it but can leave the process running)."""
        misses = 0
        while True:
            await asyncio.sleep(interval)
            state = self.proc.state()
            if not state["running"] or time.time() - (state["since"] or 0) < grace:
                misses = 0
                continue
            result = await self.api("GET", "status", timeout=5)
            if result.get("ok"):
                misses = 0
                continue
            misses += 1
            if misses >= misses_allowed:
                self.events.add("macro.unresponsive", restarting=True, error=result.get("error"))
                misses = 0
                await self.proc.restart_now()

    # ---- control API ----

    async def api(self, method, path, timeout=5):
        if self._session is None:
            self._session = aiohttp.ClientSession()
        try:
            async with self._session.request(
                method, f"{self.base}/beehive/api/{path}",
                headers={"X-Beehive-Token": self.cfg.fuzzy_token},
                timeout=aiohttp.ClientTimeout(total=timeout),
            ) as resp:
                return await resp.json(content_type=None)
        except (aiohttp.ClientError, asyncio.TimeoutError, ValueError) as e:
            return {"ok": False, "error": f"macro unreachable: {e.__class__.__name__}"}

    async def status(self):
        if not self.proc.running:
            return {"ok": False, "process": self.proc.state()}
        result = await self.api("GET", "status", timeout=3)
        result["process"] = self.proc.state()
        if result.get("ok"):
            self.last_status = result
        return result

    async def close(self):
        if self._session is not None:
            await self._session.close()
