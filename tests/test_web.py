"""The dashboard's auth, request guards and headers, against a fake hub."""

import asyncio
import json
import tempfile
import time
import unittest
from pathlib import Path

from aiohttp.test_utils import AioHTTPTestCase

from helpers import Events

from beehive.auth import Auth
from beehive.web import build_app

PASSWORD = "correct horse battery staple"
WEB = Path(__file__).resolve().parents[1] / "hub" / "web"


class FakeMacro:
    def __init__(self):
        self.calls = []

    async def call(self, cmd, timeout=10, **args):
        self.calls.append((cmd, args))
        if cmd == "set" and args.get("key") == "nonsense":
            return {"ok": False, "error": {"setting": "nonsense", "reason": "unknown setting"}}
        return {"ok": True}


class FakeAccount:
    def __init__(self):
        self.name = "main"
        self.phase = "ready"
        self.events = Events()
        self.events.since = lambda after, limit=200: []
        self.macro = FakeMacro()
        self.joined = None
        self.macro_on = False

    async def join(self, link, by):
        self.joined = link

    async def set_macro(self, on):
        self.macro_on = on

    def processes(self):
        return {}


class FakeHub:
    def __init__(self):
        self.accounts = {"main": FakeAccount()}
        self.snapshot_data = None
        self.queues = set()

    async def snapshot(self):
        self.snapshot_data = {"ok": True, "time": time.time(), "accounts": [{"name": "main"}], "roblox": {}}
        return self.snapshot_data

    def fresh(self):
        return None

    def subscribe(self):
        queue = asyncio.Queue()
        queue.put_nowait({"ok": True, "accounts": [{"name": "main"}]})
        self.queues.add(queue)
        return queue

    def unsubscribe(self, queue):
        self.queues.discard(queue)

    def poke(self):
        pass


class Dashboard(AioHTTPTestCase):
    async def get_application(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.auth = Auth(Path(self.tmp.name) / "admin.hash")
        self.hub = FakeHub()
        return build_app(self.hub, self.auth, WEB)

    async def asyncTearDown(self):
        self.tmp.cleanup()
        await super().asyncTearDown()

    async def first_start(self):
        r = await self.client.post("/api/setup", json={"code": self.auth.setup_code, "password": PASSWORD},
                                   headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 200)

    async def test_first_start_then_login(self):
        state = await (await self.client.get("/api/state")).json()
        self.assertEqual((state["password_set"], state["signed_in"]), (False, False))
        r = await self.client.post("/api/setup", json={"code": "nope", "password": PASSWORD}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 403)
        await self.first_start()
        state = await (await self.client.get("/api/state")).json()
        self.assertEqual((state["password_set"], state["signed_in"]), (True, True))
        r = await self.client.post("/api/setup", json={"code": "x", "password": PASSWORD}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 403)  # only once
        r = await self.client.post("/api/login", json={"password": "wrong"}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 401)
        r = await self.client.post("/api/login", json={"password": PASSWORD}, headers={"X-Beehive": "1"})
        self.assertIn("HttpOnly", r.headers["Set-Cookie"])
        self.assertIn("SameSite=Strict", r.headers["Set-Cookie"])

    async def test_api_needs_login(self):
        for path in ("/api/hive", "/api/stream", "/api/accounts/main/events", "/api/accounts/main/macro/settings"):
            r = await self.client.get(path)
            self.assertEqual(r.status, 401, path)

    async def test_state_change_needs_header_and_same_origin(self):
        await self.first_start()
        path = "/api/accounts/main/macro/start"
        self.assertEqual((await self.client.post(path, json={})).status, 403)
        r = await self.client.post(path, json={}, headers={"X-Beehive": "1", "Origin": "https://evil.example"})
        self.assertEqual(r.status, 403)
        r = await self.client.post(path, json={}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 200)
        self.assertTrue(self.hub.accounts["main"].macro_on)  # the hub opens the game, then starts the macro

    async def test_unknown_account_and_command(self):
        await self.first_start()
        h = {"X-Beehive": "1"}
        self.assertEqual((await self.client.post("/api/accounts/nobody/macro/start", json={}, headers=h)).status, 404)
        self.assertEqual((await self.client.post("/api/accounts/main/macro/format-disk", json={}, headers=h)).status, 404)

    async def test_join_links_are_checked(self):
        await self.first_start()
        h = {"X-Beehive": "1"}
        r = await self.client.post("/api/accounts/main/join", json={"link": "https://evil.example"}, headers=h)
        self.assertEqual(r.status, 400)
        r = await self.client.post("/api/accounts/main/join", json={"place_id": 1537690962}, headers=h)
        self.assertEqual(r.status, 200)
        self.assertEqual(self.hub.accounts["main"].joined, "roblox://experiences/start?placeId=1537690962")
        link = "https://www.roblox.com/games/1537690962/Bee-Swarm-Simulator?privateServerLinkCode=abc123"
        r = await self.client.post("/api/accounts/main/join", json={"link": link}, headers=h)
        self.assertEqual(r.status, 200)
        self.assertEqual(self.hub.accounts["main"].joined,
                         "roblox://experiences/start?placeId=1537690962&linkCode=abc123")

    async def test_macro_settings_go_to_the_macro_and_its_refusals_come_back(self):
        await self.first_start()
        h = {"X-Beehive": "1"}
        body = {"scope": "profile", "key": "wealth_clock", "value": True}
        r = await self.client.post("/api/accounts/main/macro/setting", json=body, headers=h)
        self.assertEqual(r.status, 200)
        body = {"scope": "profile", "key": "nonsense", "value": 1}
        r = await self.client.post("/api/accounts/main/macro/setting", json=body, headers=h)
        self.assertEqual(r.status, 400)
        self.assertEqual((await r.json())["error"]["reason"], "unknown setting")
        self.assertEqual(self.hub.accounts["main"].macro.calls[0],
                         ("set", {"scope": "profile", "key": "wealth_clock", "value": True}))

    async def test_stream_pushes_snapshots(self):
        await self.first_start()
        async with self.client.get("/api/stream") as r:
            self.assertEqual(r.headers["Content-Type"], "text/event-stream")
            seen = b""
            while b"\n\n" not in seen:
                seen += await r.content.readany()
        event, data = seen.split(b"\n", 1)
        self.assertEqual(event, b"event: hive")
        self.assertEqual(json.loads(data.split(b"data: ", 1)[1])["accounts"][0]["name"], "main")

    async def test_security_headers(self):
        r = await self.client.get("/")
        self.assertIn("script-src 'self'", r.headers["Content-Security-Policy"])
        self.assertNotIn("unsafe-inline", r.headers["Content-Security-Policy"])
        self.assertEqual(r.headers["X-Frame-Options"], "DENY")


if __name__ == "__main__":
    unittest.main()


class MacroLayout(unittest.TestCase):
    """The Macro tab's layout, written by scripts/macro-layout.mjs from Fuzzy's pages."""

    def setUp(self):
        path = Path(__file__).resolve().parent.parent / "hub/web/static/macro/layout.json"
        self.layout = json.loads(path.read_text())

    def test_has_every_section_the_tab_shows(self):
        ids = [c["id"] for c in self.layout["categories"]]
        for wanted in ("gather", "collect", "kill", "boost", "quests", "planters", "config"):
            self.assertIn(wanted, ids)

    def test_every_setting_says_what_it_is(self):
        kinds = {"checkbox", "dropdown", "textbox", "multicheck", "heading", "button", "keybind", "color", "textbox_with_button"}
        count = 0
        for c in self.layout["categories"]:
            for p in c["pages"]:
                for g in p["groups"]:
                    self.assertTrue(g["title"])
                    for s in g["settings"]:
                        self.assertIn(s["kind"], kinds)
                        if s["kind"] != "heading":
                            self.assertTrue(s.get("id"), s)
                            count += 1
                        for o in s.get("options", []):
                            self.assertIn("value", o)
                            self.assertNotIn("<", str(o["label"]))  # markup is gone: shown as text
        self.assertGreater(count, 200)

    def test_has_the_hand_built_pages(self):
        x = self.layout["extras"]
        self.assertTrue(x["hotbar_items"] and x["hotbar_use_when"] and x["hotbar_use_every"])
        self.assertTrue(x["planters"] and x["nectars"] and x["planters_manual"] and x["planters_auto"])
