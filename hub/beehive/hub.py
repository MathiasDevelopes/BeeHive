"""The hub: every account, the shared Roblox build, and one live snapshot of it all.

Accounts are kept in /data/hub/accounts.json. The snapshot is built only while
someone has the dashboard open, and pushed to every open tab over
Server-Sent Events, so ten tabs cost what one does.
"""

import asyncio
import json
import logging
import re
import shutil
import time

from .account import Account
from .procs import Events
from .roblox import Builds
from .stats import Stats

log = logging.getLogger("beehive.hub")

NAME = re.compile(r"^[a-z0-9][a-z0-9-]{0,23}$")
MAX_ACCOUNTS = 16
SNAPSHOT_SECONDS = 2.0


class Hub:
    def __init__(self, cfg):
        self.cfg = cfg
        self.events = Events()
        self.stats = Stats()
        self.builds = Builds(cfg, self.events, protected=self._pinned_versions)
        self.builds.on_new_build(lambda version: self._poke_all())
        self.accounts = {}
        self.snapshot_data = None
        self.listeners = set()
        self._task = None
        self._wake = asyncio.Event()

    # ---- accounts file ----

    @property
    def _accounts_file(self):
        return self.cfg.hub_dir / "accounts.json"

    def _load_records(self):
        try:
            records = json.loads(self._accounts_file.read_text())
        except (OSError, ValueError):
            return []
        return [r for r in records if isinstance(r, dict) and NAME.match(str(r.get("name", "")))]

    def save(self):
        self.cfg.hub_dir.mkdir(parents=True, exist_ok=True)
        tmp = self._accounts_file.with_suffix(".tmp")
        tmp.write_text(json.dumps([a.record for a in self.accounts.values()], indent=2))
        tmp.replace(self._accounts_file)

    # ---- lifecycle ----

    async def start(self):
        self.cfg.run.mkdir(parents=True, exist_ok=True, mode=0o700)
        for sub in ("hub", "home", "xdg/data", "xdg/config", "xdg/state", "xdg/cache", "accounts"):
            (self.cfg.data / sub).mkdir(parents=True, exist_ok=True)
        image_changed = self._note_cordial_version()
        for record in self._load_records():
            account = Account(self.cfg, record, self.builds, self.save)
            if image_changed:
                account.clear_auto_pin()
            self.accounts[account.name] = account
            await account.start()
        self.save()
        self.builds.start()

    def _note_cordial_version(self):
        """True when this image carries another Cordial than the last start did."""
        path = self.cfg.hub_dir / "cordial-version"
        before = path.read_text().strip() if path.exists() else None
        path.write_text(self.cfg.cordial_version)
        return before is not None and before != self.cfg.cordial_version

    async def shutdown(self):
        await asyncio.gather(*(a.shutdown() for a in self.accounts.values()), return_exceptions=True)

    def _pinned_versions(self):
        return [v for v in (a.pinned() for a in self.accounts.values()) if v]

    def _poke_all(self):
        for account in self.accounts.values():
            account.poke()

    # ---- commands ----

    async def add_account(self, name):
        name = (name or "").strip().lower()
        if not NAME.match(name):
            raise ValueError("Use 1-24 lowercase letters, digits or dashes, starting with a letter or digit.")
        if name in self.accounts:
            raise ValueError(f"There is already an account called {name}.")
        if len(self.accounts) >= MAX_ACCOUNTS:
            raise ValueError(f"BeeHive runs at most {MAX_ACCOUNTS} accounts.")
        used = {a.slot for a in self.accounts.values()}
        slot = next(i for i in range(MAX_ACCOUNTS) if i not in used)
        account = Account(self.cfg, {"name": name, "slot": slot, "enabled": True}, self.builds, self.save)
        self.accounts[name] = account
        self.save()
        await account.start()
        self.events.add("account.added", account=name)
        self.poke()
        return account

    async def remove_account(self, name):
        """Stop the account and delete everything BeeHive kept for it, its Roblox session included."""
        account = self.accounts.pop(name)
        self.save()
        await account.shutdown()
        loop = asyncio.get_running_loop()
        for path in (self.cfg.data / "accounts" / name, self.cfg.profile_dir(account.profile)):
            await loop.run_in_executor(None, shutil.rmtree, path, True)
        self.events.add("account.removed", account=name)
        self.poke()

    # ---- live snapshot ----

    async def snapshot(self):
        accounts = await asyncio.gather(*(a.status(self.stats) for a in self.accounts.values()))
        self.snapshot_data = {
            "ok": True,
            "time": time.time(),
            "accounts": list(accounts),
            "roblox": self.builds.snapshot(),
            "resources": self.stats.container(),
        }
        return self.snapshot_data

    def fresh(self):
        if self.snapshot_data and time.time() - self.snapshot_data["time"] < 2 * SNAPSHOT_SECONDS + 3:
            return self.snapshot_data
        return None

    def subscribe(self):
        queue = asyncio.Queue(maxsize=2)
        self.listeners.add(queue)
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._publish(), name="snapshots")
        return queue

    def unsubscribe(self, queue):
        self.listeners.discard(queue)

    def poke(self):
        """Publish again now (after a command) instead of at the next tick."""
        self._wake.set()

    async def _publish(self):
        while self.listeners:
            data = await self.snapshot()
            for queue in list(self.listeners):
                if queue.full():  # a slow tab only ever gets the newest snapshot
                    queue.get_nowait()
                queue.put_nowait(data)
            self._wake.clear()
            try:
                await asyncio.wait_for(self._wake.wait(), SNAPSHOT_SECONDS)
            except asyncio.TimeoutError:
                pass
