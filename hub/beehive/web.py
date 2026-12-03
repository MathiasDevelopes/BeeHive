"""The dashboard and its API: the only port BeeHive opens.

Security
  * bind it to 127.0.0.1 (the default in compose) or put a TLS proxy/VPN in front;
  * one admin password (auth.py); server-side sessions in an HttpOnly,
    SameSite=Strict cookie; 8 failures per 10 minutes per address locks login;
  * state changes need a same-origin Origin and the X-Beehive header that only
    our own script sends, so another site cannot drive the API;
  * CSP `script-src 'self'`; the macro's own settings page is the one exception
    (inline script) and is served only framed, under /a/<account>/macro/.
"""

import asyncio
import json
import logging

import aiohttp
from aiohttp import web

from . import relay
from .cordial import normalize_join_link

log = logging.getLogger("beehive.web")

SESSION_COOKIE = "bh_session"

CSP_APP = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; "
           "connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; "
           "object-src 'none'")
CSP_MACRO = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; "
             "script-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors 'self'; base-uri 'self'; "
             "object-src 'none'")

HUB = web.AppKey("hub", object)
AUTH = web.AppKey("auth", object)
COOKIE_SECURE = web.AppKey("cookie_secure", bool)
HTTP = web.AppKey("http", object)

PUBLIC = {"/", "/healthz", "/api/state", "/api/login", "/api/setup"}


def _same_origin(request):
    origin = request.headers.get("Origin")
    if not origin:
        return True  # same-origin GETs and non-browser clients send none
    return origin in (f"{request.scheme}://{request.host}", f"https://{request.host}", f"http://{request.host}")


@web.middleware
async def security(request, handler):
    path = request.path
    public = path in PUBLIC or path.startswith("/static/")
    if not public and not request.app[AUTH].valid(request.cookies.get(SESSION_COOKIE)):
        return web.json_response({"ok": False, "error": "login required"}, status=401)
    if request.method not in ("GET", "HEAD", "OPTIONS"):
        if not _same_origin(request):
            return web.json_response({"ok": False, "error": "cross-origin request refused"}, status=403)
        # the macro's settings page posts its own requests; everything else must come from our script
        if not path.startswith("/a/") and request.headers.get("X-Beehive") != "1":
            return web.json_response({"ok": False, "error": "missing X-Beehive header"}, status=403)
    if relay.is_websocket(request) and not _same_origin(request):
        return web.json_response({"ok": False, "error": "cross-origin websocket refused"}, status=403)
    response = await handler(request)
    if not isinstance(response, web.WebSocketResponse):
        macro = path.startswith("/a/")
        response.headers["X-Content-Type-Options"] = "nosniff"
        response.headers["Referrer-Policy"] = "no-referrer"
        response.headers["Content-Security-Policy"] = CSP_MACRO if macro else CSP_APP
        if not macro:
            response.headers["X-Frame-Options"] = "DENY"
        if path.startswith("/api/"):
            response.headers["Cache-Control"] = "no-store"
    return response


# ---- pages, first start, login ----

async def index(request):
    return web.FileResponse(request.app["web_dir"] / "index.html")


async def healthz(request):
    return web.json_response({"ok": True})


async def state(request):
    auth = request.app[AUTH]
    return web.json_response({"ok": True, "password_set": auth.password_set,
                              "signed_in": auth.valid(request.cookies.get(SESSION_COOKIE))})


def _signed_in_response(request):
    resp = web.json_response({"ok": True})
    resp.set_cookie(SESSION_COOKIE, request.app[AUTH].new_session(), max_age=12 * 3600, httponly=True,
                    samesite="Strict", secure=request.app[COOKIE_SECURE], path="/")
    return resp


async def setup(request):
    """First start: the setup code from the log, and the password to keep."""
    auth, address = request.app[AUTH], request.remote or "?"
    if auth.throttled(address):
        return web.json_response({"ok": False, "error": "Too many attempts. Wait a few minutes."}, status=429)
    body = await _json(request)
    try:
        auth.set_password(body.get("code", ""), str(body.get("password", "")))
    except PermissionError as e:
        auth.failed(address)
        await asyncio.sleep(1.0)
        return web.json_response({"ok": False, "error": str(e)}, status=403)
    except ValueError as e:
        return web.json_response({"ok": False, "error": str(e)}, status=400)
    auth.succeeded(address)
    return _signed_in_response(request)


async def login(request):
    auth, address = request.app[AUTH], request.remote or "?"
    if auth.throttled(address):
        return web.json_response({"ok": False, "error": "Too many attempts. Wait a few minutes."}, status=429)
    body = await _json(request)
    if not auth.check_password(body.get("password", "")):
        auth.failed(address)
        await asyncio.sleep(1.0)
        return web.json_response({"ok": False, "error": "Wrong password."}, status=401)
    auth.succeeded(address)
    return _signed_in_response(request)


async def logout(request):
    request.app[AUTH].end(request.cookies.get(SESSION_COOKIE))
    resp = web.json_response({"ok": True})
    resp.del_cookie(SESSION_COOKIE, path="/")
    return resp


# ---- the hive ----

async def hive(request):
    hub = request.app[HUB]
    return web.json_response(hub.fresh() or await hub.snapshot(), dumps=_dumps)


async def stream(request):
    """Server-Sent Events: a snapshot every couple of seconds, and right after commands."""
    hub = request.app[HUB]
    resp = web.StreamResponse(headers={"Content-Type": "text/event-stream", "Cache-Control": "no-store",
                                       "X-Accel-Buffering": "no"})
    await resp.prepare(request)
    queue = hub.subscribe()
    try:
        if hub.fresh():
            await resp.write(_sse(hub.snapshot_data))
        while True:
            try:
                await resp.write(_sse(await asyncio.wait_for(queue.get(), 15)))
            except asyncio.TimeoutError:
                await resp.write(b": keep-alive\n\n")
    except (ConnectionResetError, asyncio.CancelledError):
        pass
    finally:
        hub.unsubscribe(queue)
    return resp


async def check_roblox(request):
    request.app[HUB].builds.check_now()
    return web.json_response({"ok": True})


async def add_account(request):
    hub = request.app[HUB]
    body = await _json(request)
    try:
        account = await hub.add_account(body.get("name"))
    except ValueError as e:
        return web.json_response({"ok": False, "error": str(e)}, status=400)
    return web.json_response({"ok": True, "name": account.name})


# ---- one account ----

def _account(request):
    account = request.app[HUB].accounts.get(request.match_info["name"])
    if account is None:
        raise web.HTTPNotFound(text=json.dumps({"ok": False, "error": "no such account"}),
                               content_type="application/json")
    return account


async def remove_account(request):
    account = _account(request)
    await request.app[HUB].remove_account(account.name)
    return web.json_response({"ok": True})


async def account_events(request):
    try:
        after = int(request.query.get("after", "0"))
    except ValueError:
        after = 0
    return web.json_response({"ok": True, "events": _account(request).events.since(after)}, dumps=_dumps)


async def account_logs(request):
    account = _account(request)
    procs = account.processes()
    source = request.query.get("source", "roblox")
    if source not in procs:
        return web.json_response({"ok": False, "error": f"source is one of {sorted(procs)}"}, status=400)
    try:
        limit = max(1, min(400, int(request.query.get("limit", "200"))))
    except ValueError:
        limit = 200
    return web.json_response({"ok": True, "source": source, "lines": list(procs[source].lines)[-limit:]})


async def account_screenshot(request):
    try:
        width = max(120, min(1280, int(request.query.get("w", "480"))))
    except ValueError:
        width = 480
    data = await _account(request).screenshot(width)
    if data is None:
        return web.json_response({"ok": False, "error": "no picture right now"}, status=409)
    return web.Response(body=data, content_type="image/jpeg", headers={"Cache-Control": "no-store"})


async def account_command(request):
    hub, account = request.app[HUB], _account(request)
    action = request.match_info["action"]
    body = await _json(request)
    if action == "start":
        await account.set_enabled(True)
    elif action == "stop":
        await account.set_enabled(False)
    elif action == "restart":
        await account.restart_roblox()
    elif action == "sign-in":
        await account.request_sign_in(bool(body.get("open", True)))
    elif action == "join":
        try:
            link, _ = normalize_join_link(body.get("link") or f"roblox://placeId={int(body.get('place_id', 0))}")
        except (TypeError, ValueError) as e:
            return web.json_response({"ok": False, "error": str(e)}, status=400)
        account.events.add("roblox.join", link=link, by="dashboard")
        await account.restart_roblox(link)
    else:
        raise web.HTTPNotFound()
    hub.poke()
    return web.json_response({"ok": True})


async def macro_command(request):
    hub, account = request.app[HUB], _account(request)
    action = request.match_info["action"]
    if account.phase != "playing":
        return web.json_response({"ok": False, "error": "The game is not running yet."}, status=409)
    result = await account.macro.api("POST", action)
    account.events.add("macro.command", action=action, ok=bool(result.get("ok")))
    hub.poke()
    return web.json_response(result)


async def account_screen(request):
    """The live screen: noVNC in the browser, relayed to this account's desktop."""
    account = _account(request)
    await account.vnc_attach()
    try:
        return await relay.pipe_ws_tcp(request, "127.0.0.1", account.vnc_port)
    finally:
        account.vnc_detach()


async def account_macro_page(request):
    """The macro's own settings page, same-origin under /a/<name>/macro/ (until the dashboard has its own)."""
    account = _account(request)
    url = f"{account.macro.base}/{request.match_info['path']}"
    if request.query_string:
        url += "?" + request.query_string
    headers = relay.forward_headers(request)  # drops cookies and Origin
    if relay.is_websocket(request):
        return await relay.pipe_ws(request, request.app[HTTP](), url.replace("http", "ws", 1), headers)
    return await relay.forward_http(request, request.app[HTTP](), url, headers)


# ---- plumbing ----

def _dumps(obj):
    return json.dumps(obj, default=str)


def _sse(data):
    return f"event: hive\ndata: {_dumps(data)}\n\n".encode()


async def _json(request):
    try:
        body = await request.json() if request.can_read_body else {}
    except ValueError:
        body = {}
    return body if isinstance(body, dict) else {}


def build_app(hub, auth, web_dir, cookie_secure=False):
    app = web.Application(middlewares=[security], client_max_size=1024 * 1024)
    app[HUB], app[AUTH], app[COOKIE_SECURE] = hub, auth, cookie_secure
    app["web_dir"] = web_dir
    session = {}

    def http():
        if "s" not in session:
            session["s"] = aiohttp.ClientSession(auto_decompress=False)
        return session["s"]
    app[HTTP] = http

    r = app.router
    r.add_get("/", index)
    r.add_get("/healthz", healthz)
    r.add_static("/static/", web_dir / "static", show_index=False, follow_symlinks=False)
    r.add_get("/api/state", state)
    r.add_post("/api/setup", setup)
    r.add_post("/api/login", login)
    r.add_post("/api/logout", logout)
    r.add_get("/api/hive", hive)
    r.add_get("/api/stream", stream)
    r.add_post("/api/roblox/check", check_roblox)
    r.add_post("/api/accounts", add_account)
    r.add_delete("/api/accounts/{name}", remove_account)
    r.add_get("/api/accounts/{name}/events", account_events)
    r.add_get("/api/accounts/{name}/logs", account_logs)
    r.add_get("/api/accounts/{name}/screenshot.jpg", account_screenshot)
    r.add_get("/api/accounts/{name}/screen", account_screen)
    r.add_post("/api/accounts/{name}/{action:start|stop|restart|sign-in|join}", account_command)
    r.add_post("/api/accounts/{name}/macro/{action:start|stop|pause|resume}", macro_command)
    r.add_route("*", "/a/{name}/macro/{path:.*}", account_macro_page)

    async def close(app):
        if "s" in session:
            await session["s"].close()
    app.on_cleanup.append(close)
    return app
