"""The dashboard and its API: the only port BeeHive opens.

Security
  * bind it to 127.0.0.1 (the default in compose) or put a TLS proxy/VPN in front;
  * one admin password (auth.py); server-side sessions in an HttpOnly,
    SameSite=Strict cookie; 8 failures per 10 minutes per address locks login;
  * state changes need a same-origin Origin and the X-Beehive header that only
    our own script sends, so another site cannot drive the API;
  * CSP `script-src 'self'` on every page, with no exceptions: the macro's
    settings are part of the dashboard, not a page of their own.
"""

import asyncio
import json
import logging

from aiohttp import web

from . import relay
from .cordial import normalize_join_link

log = logging.getLogger("beehive.web")

SESSION_COOKIE = "bh_session"

CSP_APP = ("default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; "
           "connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; "
           "object-src 'none'")

HUB = web.AppKey("hub", object)
AUTH = web.AppKey("auth", object)
COOKIE_SECURE = web.AppKey("cookie_secure", bool)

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
        if request.headers.get("X-Beehive") != "1":  # only our own script sends it
            return web.json_response({"ok": False, "error": "missing X-Beehive header"}, status=403)
    if relay.is_websocket(request) and not _same_origin(request):
        return web.json_response({"ok": False, "error": "cross-origin websocket refused"}, status=403)
    response = await handler(request)
    if not isinstance(response, web.WebSocketResponse):
        response.headers["X-Content-Type-Options"] = "nosniff"
        response.headers["Referrer-Policy"] = "no-referrer"
        response.headers["Content-Security-Policy"] = CSP_APP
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
    if source not in procs and source != "game":
        return web.json_response({"ok": False, "error": f"source is one of {sorted(procs) + ['game']}"}, status=400)
    try:
        limit = max(1, min(400, int(request.query.get("limit", "200"))))
    except ValueError:
        limit = 200
    if source == "game":  # the game engine's own log file, which says what a stuck loading screen waits on
        lines = await asyncio.get_running_loop().run_in_executor(None, game_log_tail, account.profile_dir, limit)
        return web.json_response({"ok": True, "source": source, "lines": lines})
    return web.json_response({"ok": True, "source": source, "lines": list(procs[source].lines)[-limit:]})


def game_log_tail(profile_dir, limit):
    """The last lines of the newest log the Roblox engine wrote for this profile."""
    files = [p for p in profile_dir.glob("**/appData/logs/*") if p.is_file()]
    if not files:
        return ["(the game has not written a log yet)"]
    newest = max(files, key=lambda p: p.stat().st_mtime)
    with open(newest, "rb") as f:
        f.seek(max(0, newest.stat().st_size - 256 * 1024))
        return f.read().decode("utf-8", "replace").splitlines()[-limit:]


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
        await account.join(link, by="dashboard")
    else:
        raise web.HTTPNotFound()
    hub.poke()
    return web.json_response({"ok": True})


async def macro_command(request):
    hub, account = request.app[HUB], _account(request)
    action = request.match_info["action"]
    if action in ("start", "stop"):
        if action == "start" and account.phase not in ("ready", "playing"):
            return web.json_response({"ok": False, "error": "Sign in to Roblox first."}, status=409)
        await account.set_macro(action == "start")
        result = {"ok": True}
    else:
        result = await account.macro_command(action)
    hub.poke()
    return web.json_response(result)


async def macro_settings(request):
    """Everything the Macro tab shows: the profile's settings, their defaults, fields and patterns."""
    result = await _account(request).macro.call("settings")
    return web.json_response(result, status=200 if result.get("ok") else 409, dumps=_dumps)


async def macro_change(request):
    """One change from the Macro tab, validated by the macro's own settings store."""
    account, body = _account(request), await _json(request)
    what = request.match_info["what"]
    if what == "setting":
        result = await account.macro.call("set", scope=body.get("scope"), key=body.get("key"), value=body.get("value"))
    elif what == "field":
        result = await account.macro.call("set_field", field=body.get("field"), settings=body.get("settings"))
    else:
        result = await account.macro.call("switch_profile", name=body.get("name"))
    return web.json_response(result, status=200 if result.get("ok") else 400, dumps=_dumps)


async def macro_logs(request):
    result = await _account(request).macro.call("logs", limit=200)
    return web.json_response(result, status=200 if result.get("ok") else 409, dumps=_dumps)


async def account_screen(request):
    """The live screen: noVNC in the browser, relayed to this account's desktop."""
    account = _account(request)
    await account.vnc_attach()
    try:
        return await relay.pipe_ws_tcp(request, "127.0.0.1", account.vnc_port)
    finally:
        account.vnc_detach()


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
    r.add_get("/api/accounts/{name}/macro/settings", macro_settings)
    r.add_post("/api/accounts/{name}/macro/{what:setting|field|profile}", macro_change)
    r.add_get("/api/accounts/{name}/macro/logs", macro_logs)
    return app
