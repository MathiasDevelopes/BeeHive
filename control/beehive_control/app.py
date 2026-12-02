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
"""

import asyncio
import collections
import hmac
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

log = logging.getLogger("beehive.control")

WEB = Path(os.environ.get("BEEHIVE_WEB_DIR", Path(__file__).resolve().parent.parent / "web"))
SESSION_COOKIE = "bh_session"
SESSION_TTL = 12 * 3600
HOP = {"connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailers",
       "transfer-encoding", "upgrade", "host", "authorization", "cookie", "origin", "referer", "content-length",
       "x-beehive"}

CSP_APP = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; "
           "connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; "
           "object-src 'none'")
# Fuzzy's own UI (pinned, patched by us) uses inline scripts and styles; it only runs framed by the app.
CSP_FUZZY = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; "
             "script-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors 'self'; base-uri 'self'; "
             "object-src 'none'")


def _secret(path_env, value_env, required=True):
    path = os.environ.get(path_env)
    if path and Path(path).is_file():
        return Path(path).read_text().strip()
    value = os.environ.get(value_env, "")
    if required and not value:
        raise SystemExit(f"set {path_env} (a file) or {value_env}; `just secrets` makes them")
    return value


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


class Control:
    def __init__(self):
        self.workers = parse_workers(os.environ.get("BEEHIVE_WORKERS", ""))
        self.agent_token = _secret("BEEHIVE_AGENT_TOKEN_FILE", "BEEHIVE_AGENT_TOKEN")
        self.password_hash = _secret("BEEHIVE_ADMIN_HASH_FILE", "BEEHIVE_ADMIN_HASH")
        self.cookie_secure = os.environ.get("BEEHIVE_COOKIE_SECURE", "0") == "1"
        self.hasher = PasswordHasher()
        self.sessions = {}  # token -> expiry
        self.failures = collections.defaultdict(list)  # ip -> [times]
        self._http = None

    def http(self):
        if self._http is None:
            self._http = aiohttp.ClientSession(auto_decompress=False)
        return self._http

    def agent_headers(self):
        return {"Authorization": f"Bearer {self.agent_token}"}

    # ---- sessions ----

    def new_session(self):
        token = secrets.token_urlsafe(32)
        self.sessions[token] = time.time() + SESSION_TTL
        return token

    def valid(self, token):
        expiry = self.sessions.get(token or "")
        if not expiry:
            return False
        if expiry < time.time():
            self.sessions.pop(token, None)
            return False
        return True

    def throttled(self, ip):
        now = time.time()
        recent = [t for t in self.failures[ip] if now - t < 600]
        self.failures[ip] = recent
        return len(recent) >= 8


def _client_ip(request):
    return request.remote or "?"


def _same_origin(request):
    origin = request.headers.get("Origin")
    if not origin:
        return True  # same-origin GETs and non-browser clients send none
    return origin in (f"{request.scheme}://{request.host}", f"https://{request.host}", f"http://{request.host}")


@web.middleware
async def security(request, handler):
    ctl = request.app["ctl"]
    path = request.path
    public = path in ("/", "/login", "/api/login", "/healthz") or path.startswith("/static/")
    authed = ctl.valid(request.cookies.get(SESSION_COOKIE))
    if not public and not authed:
        if path.startswith("/api/") or path.startswith("/w/"):
            return web.json_response({"ok": False, "error": "login required"}, status=401)
        raise web.HTTPFound("/")
    if request.method not in ("GET", "HEAD", "OPTIONS"):
        if not _same_origin(request):
            return web.json_response({"ok": False, "error": "cross-origin request refused"}, status=403)
        # the Fuzzy UI posts its own forms; everything else must come from our script
        if not path.startswith("/w/") and request.headers.get("X-Beehive") != "1":
            return web.json_response({"ok": False, "error": "missing X-Beehive header"}, status=403)
    if request.headers.get("Upgrade", "").lower() == "websocket" and not _same_origin(request):
        return web.json_response({"ok": False, "error": "cross-origin websocket refused"}, status=403)
    response = await handler(request)
    if isinstance(response, web.StreamResponse) and not isinstance(response, web.WebSocketResponse):
        response.headers["X-Content-Type-Options"] = "nosniff"
        response.headers["Referrer-Policy"] = "no-referrer"
        response.headers["Cross-Origin-Opener-Policy"] = "same-origin"
        response.headers["Content-Security-Policy"] = CSP_FUZZY if "/fuzzy/" in path else CSP_APP
        if "/fuzzy/" not in path:
            response.headers["X-Frame-Options"] = "DENY"
        if path.startswith("/api/"):
            response.headers["Cache-Control"] = "no-store"
    return response


# ---- pages ----

async def index(request):
    return web.FileResponse(WEB / "index.html")


async def healthz(request):
    return web.json_response({"ok": True})


# ---- auth ----

async def login(request):
    ctl = request.app["ctl"]
    ip = _client_ip(request)
    if ctl.throttled(ip):
        return web.json_response({"ok": False, "error": "too many attempts; wait a few minutes"}, status=429)
    try:
        body = await request.json()
    except ValueError:
        body = {}
    password = str(body.get("password", ""))
    try:
        ok = ctl.hasher.verify(ctl.password_hash, password)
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
    ctl = request.app["ctl"]
    ctl.sessions.pop(request.cookies.get(SESSION_COOKIE, ""), None)
    resp = web.json_response({"ok": True})
    resp.del_cookie(SESSION_COOKIE, path="/")
    return resp


async def me(request):
    ctl = request.app["ctl"]
    return web.json_response({"ok": True, "workers": list(ctl.workers)})


# ---- workers ----

def _worker(request):
    ctl = request.app["ctl"]
    name = request.match_info["name"]
    if name not in ctl.workers:
        raise web.HTTPNotFound(text=json.dumps({"ok": False, "error": "no such worker"}), content_type="application/json")
    return ctl, name, ctl.workers[name]


async def _agent_json(ctl, url, method="GET", body=None, timeout=6):
    try:
        async with ctl.http().request(method, url, headers=ctl.agent_headers(), json=body,
                                      timeout=aiohttp.ClientTimeout(total=timeout)) as resp:
            data = await resp.json(content_type=None)
            return resp.status, data
    except (aiohttp.ClientError, asyncio.TimeoutError, ValueError) as e:
        return 502, {"ok": False, "error": f"worker unreachable ({e.__class__.__name__})"}


async def workers(request):
    ctl = request.app["ctl"]

    async def one(name, url):
        status, data = await _agent_json(ctl, f"{url}/api/status", timeout=4)
        data["name"] = name
        data["reachable"] = status == 200
        return data

    results = await asyncio.gather(*(one(n, u) for n, u in ctl.workers.items()))
    return web.json_response({"ok": True, "workers": results, "time": time.time()})


async def worker_get(request):
    ctl, name, url = _worker(request)
    sub = request.match_info["sub"]
    allowed = {"status", "events", "logs"}
    if sub not in allowed:
        raise web.HTTPNotFound()
    q = f"?{request.query_string}" if request.query_string else ""
    status, data = await _agent_json(ctl, f"{url}/api/{sub}{q}")
    return web.json_response(data, status=status)


async def worker_screenshot(request):
    ctl, name, url = _worker(request)
    q = f"?{request.query_string}" if request.query_string else ""
    try:
        async with ctl.http().get(f"{url}/api/screenshot.jpg{q}", headers=ctl.agent_headers(),
                                  timeout=aiohttp.ClientTimeout(total=8)) as resp:
            body = await resp.read()
            return web.Response(status=resp.status, body=body, content_type=resp.content_type)
    except (aiohttp.ClientError, asyncio.TimeoutError):
        return web.json_response({"ok": False, "error": "worker unreachable"}, status=502)


COMMANDS = {
    ("client", "start"), ("client", "stop"), ("client", "restart"), ("client", "join"),
    ("macro", "start"), ("macro", "stop"), ("macro", "pause"), ("macro", "resume"),
    ("macro/process", "start"), ("macro/process", "stop"), ("macro/process", "restart"),
}


async def _command(request, group, action):
    ctl, name, url = _worker(request)
    if (group, action) not in COMMANDS and (group, action) != ("", "mode"):
        raise web.HTTPNotFound()
    try:
        body = await request.json() if request.can_read_body else {}
    except ValueError:
        body = {}
    if not isinstance(body, dict):
        body = {}
    target = f"{url}/api/{group}/{action}" if group else f"{url}/api/{action}"
    status, data = await _agent_json(ctl, target, method="POST", body=body, timeout=30)
    return web.json_response(data, status=status)


async def worker_command(request):
    return await _command(request, request.match_info["group"], request.match_info["action"])


async def worker_mode(request):
    return await _command(request, "", "mode")


async def _relay_ws(request, upstream_url, headers, protocols=()):
    ctl = request.app["ctl"]
    ws = web.WebSocketResponse(protocols=protocols, max_msg_size=16 * 1024 * 1024, heartbeat=30)
    await ws.prepare(request)
    try:
        async with ctl.http().ws_connect(upstream_url, headers=headers, protocols=protocols,
                                         max_msg_size=16 * 1024 * 1024) as up:
            async def down():
                async for msg in up:
                    if msg.type == aiohttp.WSMsgType.BINARY:
                        await ws.send_bytes(msg.data)
                    elif msg.type == aiohttp.WSMsgType.TEXT:
                        await ws.send_str(msg.data)
                    else:
                        break
                await ws.close()
            task = asyncio.create_task(down())
            async for msg in ws:
                if msg.type == aiohttp.WSMsgType.BINARY:
                    await up.send_bytes(msg.data)
                elif msg.type == aiohttp.WSMsgType.TEXT:
                    await up.send_str(msg.data)
                else:
                    break
            task.cancel()
    except aiohttp.ClientError as e:
        log.info("websocket relay to %s failed: %s", upstream_url, e)
    await ws.close()
    return ws


async def worker_vnc(request):
    ctl, name, url = _worker(request)
    return await _relay_ws(request, f"{url.replace('http', 'ws', 1)}/api/vnc", ctl.agent_headers(), ("binary",))


async def worker_fuzzy(request):
    """Fuzzy's UI for one worker, same-origin under /w/<name>/fuzzy/."""
    ctl, name, url = _worker(request)
    path = request.match_info["path"]
    upstream = f"{url}/fuzzy/{path}" + (f"?{request.query_string}" if request.query_string else "")
    headers = {k: v for k, v in request.headers.items() if k.lower() not in HOP}
    headers.update(ctl.agent_headers())
    if request.headers.get("Upgrade", "").lower() == "websocket":
        return await _relay_ws(request, upstream.replace("http", "ws", 1), headers)
    body = await request.read() if request.can_read_body else None
    try:
        async with ctl.http().request(request.method, upstream, headers=headers, data=body, allow_redirects=False,
                                      timeout=aiohttp.ClientTimeout(total=60)) as resp:
            payload = await resp.read()
            out = {k: v for k, v in resp.headers.items() if k.lower() not in HOP}
            return web.Response(status=resp.status, body=payload, headers=out)
    except (aiohttp.ClientError, asyncio.TimeoutError):
        return web.json_response({"ok": False, "error": "worker unreachable"}, status=502)


def build_app():
    app = web.Application(middlewares=[security], client_max_size=1024 * 1024)
    app["ctl"] = Control()
    r = app.router
    r.add_get("/", index)
    r.add_get("/healthz", healthz)
    r.add_static("/static/", WEB / "static", show_index=False, follow_symlinks=False)
    r.add_post("/api/login", login)
    r.add_post("/api/logout", logout)
    r.add_get("/api/me", me)
    r.add_get("/api/workers", workers)
    r.add_get("/api/workers/{name}/{sub:status|events|logs}", worker_get)
    r.add_get("/api/workers/{name}/screenshot.jpg", worker_screenshot)
    r.add_post("/api/workers/{name}/mode", worker_mode)
    r.add_post("/api/workers/{name}/{group:client|macro|macro/process}/{action}", worker_command)
    r.add_get("/api/workers/{name}/vnc", worker_vnc)
    r.add_route("*", "/w/{name}/fuzzy/{path:.*}", worker_fuzzy)

    async def close(app):
        if app["ctl"]._http is not None:
            await app["ctl"]._http.close()
    app.on_cleanup.append(close)
    return app


def main():
    logging.basicConfig(level=os.environ.get("BEEHIVE_LOG_LEVEL", "INFO"),
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    host = os.environ.get("BEEHIVE_LISTEN_HOST", "0.0.0.0")
    port = int(os.environ.get("BEEHIVE_LISTEN_PORT", "8080"))
    web.run_app(build_app(), host=host, port=port, access_log=None)


if __name__ == "__main__":
    main()
