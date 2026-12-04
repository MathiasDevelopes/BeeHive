"""Supervised child processes with bounded log buffers and restart back-off."""

import asyncio
import collections
import logging
import os
import signal
import time

log = logging.getLogger("beehive.procs")


class Events:
    """A small ring of things worth showing in the control plane."""

    def __init__(self, size=500):
        self._items = collections.deque(maxlen=size)
        self._seq = 0

    def add(self, kind, **data):
        self._seq += 1
        item = {"seq": self._seq, "time": time.time(), "kind": kind, **data}
        self._items.append(item)
        log.info("event %s %s", kind, {k: v for k, v in data.items() if k != "text"})
        return item

    def since(self, seq=0, limit=200):
        return [e for e in self._items if e["seq"] > seq][-limit:]


class Managed:
    """One child process. `want` says whether it should be running; the loop restarts it with back-off."""

    def __init__(self, name, events, *, restart=True, max_backoff=60.0, log_lines=400):
        self.name = name
        self.events = events
        self.restart = restart
        self.max_backoff = max_backoff
        self.lines = collections.deque(maxlen=log_lines)
        self.proc = None
        self.want = False
        self.started_at = None
        self.restarts = 0
        self.last_exit = None
        self._argv = None
        self._env = None
        self._cwd = None
        self._task = None
        self._wake = asyncio.Event()
        self._backoff = 1.0
        # set (e.g. from on_line) when restarting can't help; the loop then stops until start()
        self.halt_reason = None

    def configure(self, argv, env=None, cwd=None):
        self._argv, self._env, self._cwd = list(argv), env, cwd

    @property
    def running(self):
        return self.proc is not None and self.proc.returncode is None

    def state(self):
        return {
            "name": self.name,
            "want": self.want,
            "running": self.running,
            "pid": self.proc.pid if self.running else None,
            "since": self.started_at if self.running else None,
            "restarts": self.restarts,
            "last_exit": self.last_exit,
            "halted": self.halt_reason,
        }

    def ensure_loop(self):
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._loop(), name=f"managed:{self.name}")

    async def start(self):
        self.halt_reason = None
        self.want = True
        self.ensure_loop()
        self._wake.set()

    async def stop(self, grace=8.0):
        self.want = False
        self._wake.set()
        await self._terminate(grace)

    async def restart_now(self):
        await self._terminate(8.0)
        self.halt_reason = None
        self.want = True
        self.ensure_loop()
        self._wake.set()

    async def _terminate(self, grace):
        proc = self.proc
        if proc is None or proc.returncode is not None:
            return
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            return
        try:
            await asyncio.wait_for(proc.wait(), grace)
        except asyncio.TimeoutError:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            await proc.wait()

    async def _pump(self, stream):
        while True:
            line = await stream.readline()
            if not line:
                return
            text = line.decode("utf-8", "replace").rstrip()
            self.lines.append(text)
            self.on_line(text)

    def on_line(self, text):
        """Hook for subclasses that react to output."""

    async def _loop(self):
        while True:
            if not self.want:
                self._wake.clear()
                await self._wake.wait()
                continue
            if self._argv is None:
                raise RuntimeError(f"{self.name}: start() before configure()")
            try:
                self.proc = await asyncio.create_subprocess_exec(
                    *self._argv, env=self._env, cwd=self._cwd,
                    stdin=asyncio.subprocess.DEVNULL,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
                    start_new_session=True,  # own process group, so stop() reaches its children
                )
            except OSError as e:
                self.events.add("process.failed", process=self.name, error=str(e))
                self.want = False
                continue
            self.started_at = time.time()
            self.events.add("process.started", process=self.name, pid=self.proc.pid)
            pump = asyncio.create_task(self._pump(self.proc.stdout))
            code = await self.proc.wait()
            await asyncio.gather(pump, return_exceptions=True)
            ran = time.time() - self.started_at
            self.last_exit = {"code": code, "time": time.time(), "ran_seconds": round(ran, 1)}
            self.events.add("process.exited", process=self.name, code=code, ran_seconds=round(ran, 1))
            if code != 0 and ran < 10:
                # a process that dies at once says why in its last lines; without them the log only shows a loop
                tail = list(self.lines)[-15:]
                log.warning("%s exited with %s after %.1fs:\n  %s", self.name, code, ran,
                            "\n  ".join(tail) or "(no output)")
            if self.halt_reason:
                self.events.add("process.halted", process=self.name, reason=self.halt_reason)
                self.want = False
                continue
            if not (self.want and self.restart):
                self.want = False
                continue
            # a process that ran a while starts again at once; a crash loop slows down
            self._backoff = 1.0 if ran > 120 else min(self.max_backoff, self._backoff * 2)
            self.restarts += 1
            self._wake.clear()
            try:
                await asyncio.wait_for(self._wake.wait(), self._backoff)
            except asyncio.TimeoutError:
                pass
