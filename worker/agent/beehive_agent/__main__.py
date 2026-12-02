"""beehive worker agent: supervises the display, Cordial and Fuzzy, and serves the worker API."""

import asyncio
import json
import logging
import os
import signal
import time

import aiohttp
from aiohttp import web

from . import api, config
from .client import Client
from .macro import Macro
from .procs import Events
from .stats import Stats

log = logging.getLogger("beehive.agent")


class Agent:
    def __init__(self, cfg):
        self.cfg = cfg
        self.events = Events()
        self.client = Client(cfg, self.events)
        self.macro = Macro(cfg, self.events)
        self.stats = Stats()
        self.started = time.time()
        self._http = None

    def http(self):
        if self._http is None:
            self._http = aiohttp.ClientSession(auto_decompress=False)
        return self._http

    @staticmethod
    def dumps(obj):
        return json.dumps(obj, default=str)

    async def status(self):
        macro = await self.macro.status()
        client = self.client.state()
        return {
            "ok": True,
            "worker": self.cfg.name,
            "uptime_seconds": round(time.time() - self.started),
            "client": client,
            "macro": macro,
            "resources": {
                "container": self.stats.container(),
                "cordial": self.stats.process(client["cordial"]["pid"]),
                "fuzzy": self.stats.process(macro.get("process", {}).get("pid")),
                "display": self.stats.process(client["display"]["pid"]),
                "xwayland": self.stats.process(client["xwayland"]["pid"]),
            },
            "last_event": self.events.since(0, 1)[-1]["seq"] if self.events.since(0, 1) else 0,
        }

    async def run(self):
        self.cfg.run_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        os.chmod(self.cfg.run_dir, 0o700)
        await self.client.start_all()
        asyncio.create_task(self.macro.watchdog(), name="macro-watchdog")
        if self.cfg.mode == "run":
            # the macro UI is always up so it can be configured; the macro itself starts on request
            await self.macro.start()
            if self.cfg.autostart_macro:
                asyncio.create_task(self._autostart_macro())

    async def _autostart_macro(self):
        for _ in range(60):
            await asyncio.sleep(5)
            if self.client.state()["game"].get("in_game") or self.client.cordial.running:
                result = await self.macro.api("POST", "start")
                if result.get("ok"):
                    self.events.add("macro.autostart")
                    return

    async def shutdown(self):
        await self.macro.stop()
        await self.client.shutdown()
        await self.macro.close()
        if self._http is not None:
            await self._http.close()


async def main():
    logging.basicConfig(level=os.environ.get("BEEHIVE_LOG_LEVEL", "INFO"),
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    cfg = config.load()
    agent = Agent(cfg)

    network = web.AppRunner(api.build_network_app(agent), access_log=None)
    local = web.AppRunner(api.build_local_app(agent), access_log=None)
    await network.setup()
    await local.setup()
    cfg.run_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    if cfg.local_socket.exists():
        cfg.local_socket.unlink()
    await web.TCPSite(network, cfg.listen_host, cfg.listen_port).start()
    await web.UnixSite(local, str(cfg.local_socket)).start()
    os.chmod(cfg.local_socket, 0o600)
    log.info("worker %s: API on %s:%d, mode %s", cfg.name, cfg.listen_host, cfg.listen_port, cfg.mode)

    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)
    await agent.run()
    await stop.wait()
    log.info("shutting down")
    await agent.shutdown()
    await network.cleanup()
    await local.cleanup()


if __name__ == "__main__":
    asyncio.run(main())
