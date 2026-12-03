"""The dashboard's auth, request guards and headers, against a fake hub."""

import asyncio
import json
import tempfile
import time
import unittest
from pathlib import Path

from aiohttp import web
from aiohttp.test_utils import AioHTTPTestCase, TestServer

from helpers import Events

from beehive.auth import Auth
from beehive.web import build_app

PASSWORD = "correct horse battery staple"
WEB = Path(__file__).resolve().parents[1] / "hub" / "web"


class FakeMacro:
    def __init__(self, base):
        self.base = base
        self.calls = []

    async def api(self, method, path, timeout=5):
        self.calls.append((method, path))
        return {"ok": True}


class FakeAccount:
    def __init__(self, base):
        self.name = "main"
        self.phase = "playing"
        self.events = Events()
        self.events.since = lambda after, limit=200: []
        self.macro = FakeMacro(base)
        self.joined = None

    async def restart_roblox(self, link=None):
        self.joined = link

    def processes(self):
        return {}


class FakeHub:
    def __init__(self, base):
        self.accounts = {"main": FakeAccount(base)}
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
        async def echo(request):
            return web.json_response(dict(request.headers))
        macro_page = web.Application()
        macro_page.router.add_get("/echo", echo)
        self.macro_page = TestServer(macro_page)
        await self.macro_page.start_server()
        self.tmp = tempfile.TemporaryDirectory()
        self.auth = Auth(Path(self.tmp.name) / "admin.hash")
        self.hub = FakeHub(f"http://127.0.0.1:{self.macro_page.port}")
        return build_app(self.hub, self.auth, WEB)

    async def asyncTearDown(self):
        await self.macro_page.close()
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
        for path in ("/api/hive", "/api/stream", "/api/accounts/main/events", "/a/main/macro/echo"):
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
        self.assertEqual(self.hub.accounts["main"].macro.calls, [("POST", "start")])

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

    async def test_macro_page_never_sees_the_session(self):
        await self.first_start()
        headers = await (await self.client.get("/a/main/macro/echo")).json()
        self.assertNotIn("Cookie", headers)
        self.assertNotIn("Origin", headers)

    async def test_security_headers(self):
        r = await self.client.get("/")
        self.assertIn("script-src 'self'", r.headers["Content-Security-Policy"])
        self.assertNotIn("unsafe-inline", r.headers["Content-Security-Policy"])
        self.assertEqual(r.headers["X-Frame-Options"], "DENY")


if __name__ == "__main__":
    unittest.main()
