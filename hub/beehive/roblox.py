"""The Roblox build, kept current for every account by running beehive-fetch.

beehive-fetch (fetch/ in this repo) is Cordial's own updater with no GUI: it
asks the mirror for the newest Android build, checks Roblox's signature, and
files it in the build store that every account's Cordial reads. One download
serves all accounts.
"""

import asyncio
import json
import logging
import time

from . import cordial

log = logging.getLogger("beehive.roblox")

# What a failure kind from beehive-fetch means to someone who doesn't know the tools.
_PLAIN = {
    "network": "Could not reach the Roblox download. Check the internet connection; BeeHive will try again.",
    "source": "The Roblox download source answered with something unexpected. BeeHive will try again later.",
    "refused": "A downloaded Roblox build failed its signature check and was thrown away.",
    "unavailable": "No Roblox build is available right now. BeeHive will try again later.",
    "cancelled": "The download was stopped.",
}


class Builds:
    def __init__(self, cfg, events, protected=lambda: []):
        self.cfg = cfg
        self.events = events
        self.protected = protected  # versions accounts are pinned to; never collected
        self.state = "idle"         # idle | checking | downloading | verifying | failed
        self.progress = None        # 0-100 while downloading, when the source says the size
        self.error = None
        self.checked_at = None
        self._task = None
        self._wake = asyncio.Event()
        self._listeners = []        # called when a new build lands

    def installed(self):
        return cordial.builds(self.cfg.builds_dir)

    def current(self):
        found = self.installed()
        return found[-1] if found else None

    def on_new_build(self, fn):
        self._listeners.append(fn)

    def snapshot(self):
        return {"version": self.current(), "state": self.state, "progress": self.progress,
                "error": self.error, "checked_at": self.checked_at}

    def start(self):
        self._task = asyncio.create_task(self._loop(), name="roblox-builds")

    def check_now(self):
        self._wake.set()

    async def _loop(self):
        while True:
            await self.update()
            # back off quickly after a failure, otherwise wait the configured interval
            wait = 600 if self.state == "failed" else self.cfg.update_hours * 3600
            self._wake.clear()
            try:
                await asyncio.wait_for(self._wake.wait(), wait)
            except asyncio.TimeoutError:
                pass

    async def update(self):
        before = self.current()
        self.state, self.progress, self.error = "checking", None, None
        argv = [self.cfg.fetch_bin]
        for version in sorted(set(self.protected())):
            argv += ["--protect", version]
        env = {"XDG_DATA_HOME": str(self.cfg.xdg_data), "XDG_CACHE_HOME": str(self.cfg.xdg_cache),
               "HOME": str(self.cfg.data / "home"), "PATH": "/usr/bin:/bin"}
        try:
            proc = await asyncio.create_subprocess_exec(*argv, env=env, stdout=asyncio.subprocess.PIPE,
                                                        stderr=asyncio.subprocess.STDOUT)
        except OSError as e:
            self._failed("unavailable", f"cannot run {argv[0]}: {e}")
            return
        last = None
        async for raw in proc.stdout:
            line = parse_line(raw)
            if line is None:
                continue
            last = line
            self._progress(line)
        await proc.wait()
        self.checked_at = time.time()
        if last and last.get("event") == "done":
            self.state, self.progress = "idle", None
            version = last.get("version")
            if version != before:
                self.events.add("roblox.updated", version=version, previous=before)
                for fn in self._listeners:
                    fn(version)
        else:
            last = last or {}
            self._failed(last.get("kind", "unavailable"), last.get("error", f"exit code {proc.returncode}"))

    def _progress(self, line):
        event = line.get("event")
        if event == "fetching":
            self.state = "downloading"
            total = line.get("total")
            self.progress = int(line["done"] * 100 / total) if total else None
        elif event == "verifying":
            self.state, self.progress = "verifying", None

    def _failed(self, kind, detail):
        self.state, self.progress = "failed", None
        self.error = _PLAIN.get(kind, _PLAIN["unavailable"])
        log.warning("roblox update failed (%s): %s", kind, detail)
        self.events.add("roblox.update_failed", reason=kind, detail=str(detail)[:300])


def parse_line(raw):
    """One JSON object from beehive-fetch, or None for anything else."""
    try:
        line = json.loads(raw)
    except (ValueError, TypeError):
        return None
    return line if isinstance(line, dict) and isinstance(line.get("event"), str) else None
