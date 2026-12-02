"""beehive control plane: one page and one API over every worker.

Security model
  * the only published port; bind it to 127.0.0.1 (default) or put it behind
    your own TLS reverse proxy / VPN;
  * one admin password, stored as an argon2 hash (`just secrets`);
  * server-side sessions in an HttpOnly, SameSite=Strict cookie; state changes
    also need a same-origin Origin and the X-Beehive header, so another site
    cannot drive the API from a browser;
  * workers are reached over an internal network with a bearer token the
    browser never sees.

Live data
  One background poller asks every worker for its status every couple of
  seconds, only while at least one browser is watching, and fans the snapshot
  out over Server-Sent Events. Ten open tabs cost the workers what one does.
"""

import asyncio
import collections
import json
import logging
import os
import secrets
import time
from pathlib import Path

import aiohttp
from aiohttp import web
from argon2 import PasswordHasher
from argon2.exceptions import InvalidHashError, VerificationError

from beehive_common import relay
from beehive_common.secret import read_secret

log = logging.getLogger("beehive.control")

WEB = Path(os.environ.get("BEEHIVE_WEB_DIR", Path(__file__).resolve().parent.parent / "web"))
SESSION_COOKIE = "bh_session"
SESSION_TTL = 12 * 3600
POLL_SECONDS = float(os.environ.get("BEEHIVE_POLL_SECONDS", "2"))

CSP_APP = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; "
           "connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; "
           "object-src 'none'")
# Fuzzy's own UI (pinned, patched by us) uses inline scripts and styles; it only runs framed by the app.
CSP_FUZZY = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; "
             "script-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors 'self'; base-uri 'self'; "
             "object-src 'none'")

CTL = web.AppKey("ctl", "Control")

# what the browser may ask a worker to do: (group, action)
COMMANDS = {
    ("client", "start"), ("client", "stop"), ("client", "restart"), ("client", "join"),
    ("macro", "start"), ("macro", "stop"), ("macro", "pause"), ("macro", "resume"),
    ("macro/process", "start"), ("macro/process", "stop"), ("macro/process", "restart"),
    ("", "mode"),
}


def parse_workers(spec):
    """BEEHIVE_WORKERS="alpha=http://alpha:7000,beta=http://beta:7000" """
    workers = collections.OrderedDict()
    for item in filter(None, (s.strip() for s in spec.split(","))):
        name, _, url = item.partition("=")
        name, url = name.strip(), url.strip().rstrip("/")
        if not name.replace("-", "").replace("_", "").isalnum() or not url.startswith("http"):
            raise SystemExit(f"bad BEEHIVE_WORKERS entry {item!r}")
        workers[name] = url
    if not workers:
        raise SystemExit("BEEHIVE_WORKERS is empty")
    return workers


class Fleet:
    """Polls the workers while anyone listens; keeps the latest snapshot for everyone."""

    def __init__(self, ctl):
        self.ctl = ctl
        self.snapshot = None
        self.listeners = set()  # asyncio.Queue per open stream
        self._task = None
        self._wake = asyncio.Event()

    def subscribe(self):
        queue = asyncio.Queue(maxsize=2)
        self.listeners.add(queue)
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._run(), name="fleet-poller")
        return queue

    def unsubscribe(self, queue):
        self.listeners.discard(queue)

    def fresh(self):
        """The cached snapshot, if the poller made it recently; else None."""
        if self.snapshot and time.time() - self.snapshot["time"] < 2 * POLL_SECONDS + 5:
            return self.snapshot
        return None

    def poke(self):
        """Poll again now (after a command), instead of waiting for the next tick."""
        self._wake.set()

    async def poll(self):
        async def one(name, url):
            status, data = await self.ctl.agent(f"{url}/api/status", timeout=4)
            data.update(name=name, reachable=status == 200)
            return data

        workers = await asyncio.gather(*(one(n, u) for n, u in self.ctl.workers.items()))
        self.snapshot = {"ok": True, "workers": workers, "time": time.time()}
        return self.snapshot

    async def _run(self):
        while self.listeners:
            snapshot = await self.poll()
            for queue in list(self.listeners):
                if queue.full():  # a slow client only ever gets the newest snapshot
                    queue.get_nowait()
                queue.put_nowait(snapshot)
            self._wake.clear()
            try:
                await asyncio.wait_for(self._wake.wait(), POLL_SECONDS)
            except asyncio.TimeoutError:
                pass


class Control:
    def __init__(self):
        self.workers = parse_workers(os.environ.get("BEEHIVE_WORKERS", ""))
        self.agent_token = read_secret("BEEHIVE_AGENT_TOKEN_FILE", "BEEHIVE_AGENT_TOKEN")
        self.password_hash = read_secret("BEEHIVE_ADMIN_HASH_FILE", "BEEHIVE_ADMIN_HASH")
        self.cookie_secure = os.environ.get("BEEHIVE_COOKIE_SECURE", "0") == "1"
        self.hasher = PasswordHasher()
        self.sessions = {}  # token -> expiry
        self.failures = collections.defaultdict(list)  # ip -> [times]
        self.fleet = Fleet(self)
        self._http = None

    def http(self):
        if self._http is None:
            self._http = aiohttp.ClientSession(auto_decompress=False)
        return self._http

    @property
    def auth(self):
        return {"Authorization": f"Bearer {self.agent_token}"}

    async def agent(self, url, method="GET", body=None, timeout=6):
        """Call a worker agent; returns (status, json)."""
        try:
            async with self.http().request(method, url, headers=self.auth, json=body,
                                           timeout=aiohttp.ClientTimeout(total=timeout)) as resp:
                return resp.status, await resp.json(content_type=None)
        except (aiohttp.ClientError, asyncio.TimeoutError, ValueError) as e:
            return 502, {"ok": False, "error": f"worker unreachable ({e.__class__.__name__})"}

    # ---- sessions ----

    def new_session(self):
        token = secrets.token_urlsafe(32)
        self.sessions[token] = time.time() + SESSION_TTL
        return token

    def valid(self, token):
        expiry = self.sessions.get(token or "")
        if expiry and expiry > time.time():
            return True
        self.sessions.pop(token or "", None)
        return False

    def throttled(self, ip):
        now = time.time()
        self.failures[ip] = [t for t in self.failures[ip] if now - t < 600]
        return len(self.failures[ip]) >= 8


def _same_origin(request):
    origin = request.headers.get("Origin")
    if not origin:
        return True  # same-origin GETs and non-browser clients send none
    return origin in (f"{request.scheme}://{request.host}", f"https://{request.host}", f"http://{request.host}")


@web.middleware
async def security(request, handler):
    ctl = request.app[CTL]
    path = request.path
    public = path in ("/", "/api/login", "/healthz") or path.startswith("/static/")
    if not public and not ctl.valid(request.cookies.get(SESSION_COOKIE)):
        return web.json_response({"ok": False, "error": "login required"}, status=401)
    if request.method not in ("GET", "HEAD", "OPTIONS"):
        if not _same_origin(request):
            return web.json_response({"ok": False, "error": "cross-origin request refused"}, status=403)
        # the Fuzzy UI posts its own forms; everything else must come from our script
        if not path.startswith("/w/") and request.headers.get("X-Beehive") != "1":
            return web.json_response({"ok": False, "error": "missing X-Beehive header"}, status=403)
    if relay.is_websocket(request) and not _same_origin(request):
        return web.json_response({"ok": False, "error": "cross-origin websocket refused"}, status=403)
    response = await handler(request)
    if not isinstance(response, web.WebSocketResponse):
        fuzzy = "/fuzzy/" in path
        response.headers["X-Content-Type-Options"] = "nosniff"
        response.headers["Referrer-Policy"] = "no-referrer"
        response.headers["Content-Security-Policy"] = CSP_FUZZY if fuzzy else CSP_APP
        if not fuzzy:
            response.headers["X-Frame-Options"] = "DENY"
        if path.startswith("/api/"):
            response.headers["Cache-Control"] = "no-store"
    return response


# ---- pages and auth ----

async def index(request):
    return web.FileResponse(WEB / "index.html")


async def healthz(request):
    return web.json_response({"ok": True})


async def login(request):
    ctl = request.app[CTL]
    ip = request.remote or "?"
    if ctl.throttled(ip):
        return web.json_response({"ok": False, "error": "too many attempts; wait a few minutes"}, status=429)
    body = await _json(request)
    try:
        ok = ctl.hasher.verify(ctl.password_hash, str(body.get("password", "")))
    except (VerificationError, InvalidHashError):
        ok = False
    if not ok:
        ctl.failures[ip].append(time.time())
        await asyncio.sleep(1.0)
        return web.json_response({"ok": False, "error": "wrong password"}, status=401)
    ctl.failures.pop(ip, None)
    resp = web.json_response({"ok": True})
    resp.set_cookie(SESSION_COOKIE, ctl.new_session(), max_age=SESSION_TTL, httponly=True,
                    samesite="Strict", secure=ctl.cookie_secure, path="/")
    return resp


async def logout(request):
    request.app[CTL].sessions.pop(request.cookies.get(SESSION_COOKIE, ""), None)
    resp = web.json_response({"ok": True})
    resp.del_cookie(SESSION_COOKIE, path="/")
    return resp


async def me(request):
    return web.json_response({"ok": True, "workers": list(request.app[CTL].workers)})


# ---- fleet ----

async def workers(request):
    """One snapshot, for scripts and the first paint."""
    fleet = request.app[CTL].fleet
    return web.json_response(fleet.fresh() or await fleet.poll())


async def stream(request):
    """Server-Sent Events: a fleet snapshot every POLL_SECONDS (and right after commands)."""
    fleet = request.app[CTL].fleet
    resp = web.StreamResponse(headers={"Content-Type": "text/event-stream", "Cache-Control": "no-store",
                                       "X-Accel-Buffering": "no"})
    await resp.prepare(request)
    queue = fleet.subscribe()
    try:
        if fleet.fresh():
            await resp.write(_sse(fleet.snapshot))
        while True:
            try:
                snapshot = await asyncio.wait_for(queue.get(), 15)
                await resp.write(_sse(snapshot))
            except asyncio.TimeoutError:
                await resp.write(b": keep-alive\n\n")
    except (ConnectionResetError, asyncio.CancelledError):
        pass
    finally:
        fleet.unsubscribe(queue)
    return resp


def _sse(data):
    return f"event: fleet\ndata: {json.dumps(data, default=str)}\n\n".encode()


# ---- one worker ----

def _worker(request):
    ctl = request.app[CTL]
    name = request.match_info["name"]
    if name not in ctl.workers:
        raise web.HTTPNotFound(text=json.dumps({"ok": False, "error": "no such worker"}), content_type="application/json")
    return ctl, ctl.workers[name]


async def worker_get(request):
    ctl, url = _worker(request)
    query = f"?{request.query_string}" if request.query_string else ""
    status, data = await ctl.agent(f"{url}/api/{request.match_info['sub']}{query}")
    return web.json_response(data, status=status)


async def worker_screenshot(request):
    ctl, url = _worker(request)
    query = f"?{request.query_string}" if request.query_string else ""
    return await relay.forward_http(request, ctl.http(), f"{url}/api/screenshot.jpg{query}", ctl.auth, timeout=8)


async def worker_command(request):
    ctl, url = _worker(request)
    group, action = request.match_info.get("group", ""), request.match_info["action"]
    if (group, action) not in COMMANDS:
        raise web.HTTPNotFound()
    target = f"{url}/api/{group}/{action}" if group else f"{url}/api/{action}"
    status, data = await ctl.agent(target, method="POST", body=await _json(request), timeout=30)
    ctl.fleet.poke()
    return web.json_response(data, status=status)


async def worker_vnc(request):
    ctl, url = _worker(request)
    return await relay.pipe_ws(request, ctl.http(), f"{url.replace('http', 'ws', 1)}/api/vnc", ctl.auth, ("binary",))


async def worker_fuzzy(request):
    """Fuzzy's UI for one worker, same-origin under /w/<name>/fuzzy/."""
    ctl, url = _worker(request)
    upstream = f"{url}/fuzzy/{request.match_info['path']}" + (f"?{request.query_string}" if request.query_string else "")
    headers = relay.forward_headers(request, ctl.auth)
    if relay.is_websocket(request):
        return await relay.pipe_ws(request, ctl.http(), upstream.replace("http", "ws", 1), headers)
    return await relay.forward_http(request, ctl.http(), upstream, headers)


async def _json(request):
    try:
        body = await request.json() if request.can_read_body else {}
    except ValueError:
        body = {}
    return body if isinstance(body, dict) else {}


def build_app():
    app = web.Application(middlewares=[security], client_max_size=1024 * 1024)
    app[CTL] = Control()
    r = app.router
    r.add_get("/", index)
    r.add_get("/healthz", healthz)
    r.add_static("/static/", WEB / "static", show_index=False, follow_symlinks=False)
    r.add_post("/api/login", login)
    r.add_post("/api/logout", logout)
    r.add_get("/api/me", me)
    r.add_get("/api/workers", workers)
    r.add_get("/api/stream", stream)
    r.add_get("/api/workers/{name}/{sub:status|events|logs}", worker_get)
    r.add_get("/api/workers/{name}/screenshot.jpg", worker_screenshot)
    r.add_post("/api/workers/{name}/{action:mode}", worker_command)
    r.add_post("/api/workers/{name}/{group:client|macro|macro/process}/{action}", worker_command)
    r.add_get("/api/workers/{name}/vnc", worker_vnc)
    r.add_route("*", "/w/{name}/fuzzy/{path:.*}", worker_fuzzy)

    async def close(app):
        if app[CTL]._http is not None:
            await app[CTL]._http.close()
    app.on_cleanup.append(close)
    return app


def main():
    logging.basicConfig(level=os.environ.get("BEEHIVE_LOG_LEVEL", "INFO"),
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    web.run_app(build_app(), host=os.environ.get("BEEHIVE_LISTEN_HOST", "0.0.0.0"),
                port=int(os.environ.get("BEEHIVE_LISTEN_PORT", "8080")), access_log=None)


if __name__ == "__main__":
    main()
