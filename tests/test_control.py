"""Control plane auth and request guards, against a fake worker."""

import os
import sys
import unittest
from pathlib import Path

from aiohttp import web
from aiohttp.test_utils import AioHTTPTestCase, TestServer
from argon2 import PasswordHasher

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "control"))

PASSWORD = "correct horse battery staple"
TOKEN = "t" * 40


class ControlPlane(AioHTTPTestCase):
    async def get_application(self):
        # a fake worker agent that checks the bearer token like the real one
        seen = self.seen = []

        async def status(request):
            seen.append(request.headers.get("Authorization"))
            if request.headers.get("Authorization") != f"Bearer {TOKEN}":
                return web.json_response({"ok": False}, status=401)
            return web.json_response({"ok": True, "client": {"mode": "run"}, "macro": {}})

        async def command(request):
            return web.json_response({"ok": True, "path": request.path})

        worker = web.Application()
        worker.router.add_get("/api/status", status)
        worker.router.add_post("/api/macro/start", command)

        async def echo(request):
            return web.json_response(dict(request.headers))
        worker.router.add_get("/fuzzy/echo", echo)
        self.worker = TestServer(worker)
        await self.worker.start_server()

        os.environ["BEEHIVE_WORKERS"] = f"alpha=http://127.0.0.1:{self.worker.port}"
        os.environ["BEEHIVE_AGENT_TOKEN"] = TOKEN
        os.environ["BEEHIVE_ADMIN_HASH"] = PasswordHasher().hash(PASSWORD)
        from beehive_control.app import build_app
        return build_app()

    async def asyncTearDown(self):
        await self.worker.close()
        await super().asyncTearDown()

    async def login(self):
        r = await self.client.post("/api/login", json={"password": PASSWORD}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 200)

    async def test_api_needs_login(self):
        r = await self.client.get("/api/workers")
        self.assertEqual(r.status, 401)

    async def test_wrong_password(self):
        r = await self.client.post("/api/login", json={"password": "nope"}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 401)

    async def test_session_cookie_flags(self):
        r = await self.client.post("/api/login", json={"password": PASSWORD}, headers={"X-Beehive": "1"})
        cookie = r.headers["Set-Cookie"]
        self.assertIn("HttpOnly", cookie)
        self.assertIn("SameSite=Strict", cookie)

    async def test_workers_aggregate_uses_agent_token(self):
        await self.login()
        r = await self.client.get("/api/workers")
        data = await r.json()
        self.assertTrue(data["workers"][0]["reachable"])
        self.assertEqual(self.seen[-1], f"Bearer {TOKEN}")

    async def test_state_change_needs_header_and_same_origin(self):
        await self.login()
        r = await self.client.post("/api/workers/alpha/macro/start", json={})
        self.assertEqual(r.status, 403)  # no X-Beehive
        r = await self.client.post("/api/workers/alpha/macro/start", json={},
                                   headers={"X-Beehive": "1", "Origin": "https://evil.example"})
        self.assertEqual(r.status, 403)
        r = await self.client.post("/api/workers/alpha/macro/start", json={}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 200)
        self.assertEqual((await r.json())["path"], "/api/macro/start")

    async def test_unknown_worker_and_command(self):
        await self.login()
        r = await self.client.post("/api/workers/nobody/macro/start", json={}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 404)
        r = await self.client.post("/api/workers/alpha/macro/format-disk", json={}, headers={"X-Beehive": "1"})
        self.assertEqual(r.status, 404)

    async def test_stream_pushes_fleet_snapshots(self):
        await self.login()
        async with self.client.get("/api/stream") as r:
            self.assertEqual(r.headers["Content-Type"], "text/event-stream")
            seen = b""
            while b"\n\n" not in seen:
                seen += await r.content.readany()
        event, data = seen.split(b"\n", 1)
        self.assertEqual(event, b"event: fleet")
        import json
        snapshot = json.loads(data.split(b"data: ", 1)[1])
        self.assertEqual(snapshot["workers"][0]["name"], "alpha")

    async def test_proxy_strips_session_cookie(self):
        await self.login()
        r = await self.client.get("/w/alpha/fuzzy/echo")
        headers = await r.json()
        self.assertNotIn("Cookie", headers)
        self.assertEqual(headers.get("Authorization"), f"Bearer {TOKEN}")

    async def test_security_headers(self):
        r = await self.client.get("/")
        self.assertIn("default-src 'self'", r.headers["Content-Security-Policy"])
        self.assertEqual(r.headers["X-Frame-Options"], "DENY")


if __name__ == "__main__":
    unittest.main()
