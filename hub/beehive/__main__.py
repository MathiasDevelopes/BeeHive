"""Start the hub: the accounts, the Roblox build keeper, and the dashboard on one port."""

import asyncio
import logging
import os
import signal

from aiohttp import web

from . import config
from .auth import Auth
from .hub import Hub
from .web import build_app

log = logging.getLogger("beehive")


async def main():
    logging.basicConfig(level=os.environ.get("BEEHIVE_LOG_LEVEL", "INFO"),
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    cfg = config.load()
    hub = Hub(cfg)
    auth = Auth(cfg.hub_dir / "admin.hash")
    runner = web.AppRunner(build_app(hub, auth, cfg.web, cfg.cookie_secure), access_log=None)
    await runner.setup()
    await hub.start()
    await web.TCPSite(runner, cfg.listen_host, cfg.listen_port).start()
    log.info("BeeHive is up on port %d with %d account(s)", cfg.listen_port, len(hub.accounts))

    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)
    await stop.wait()
    log.info("shutting down")
    await hub.shutdown()
    await runner.cleanup()


if __name__ == "__main__":
    asyncio.run(main())
