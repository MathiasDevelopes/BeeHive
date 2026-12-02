"""The agent's two HTTP surfaces.

network  (BEEHIVE_LISTEN_HOST:PORT, the internal control network only)
         Every request needs `Authorization: Bearer <agent token>`. Used by the
         control plane, which is the only thing that knows the token.
local    (a 0600 Unix socket in /tmp/beehive)
         Every request needs X-Beehive-Local-Token, a random value made at
         start and given only to the macro process. Lets Fuzzy ask for client
         joins and restarts.
"""

import asyncio
import hmac
import io
import logging
import time

import aiohttp
from aiohttp import web

from beehive_common import relay

from .client import normalize_join_link

log = logging.getLogger("beehive.api")


def _eq(a, b):
    return hmac.compare_digest(a.encode(), b.encode())


def build_network_app(agent):
    @web.middleware
    async def auth(request, handler):
        if request.path == "/healthz":
            return await handler(request)
        header = request.headers.get("Authorization", "")
        token = header[7:] if header.startswith("Bearer ") else ""
        if not token or not _eq(token, agent.cfg.token):
            await asyncio.sleep(0.25)  # slow down guessing
            return web.json_response({"ok": False, "error": "unauthorized"}, status=401)
        response = await handler(request)
        if not isinstance(response, web.WebSocketResponse) and not request.path.startswith("/fuzzy/"):
            response.headers.setdefault("Cache-Control", "no-store")
        return response

    app = web.Application(middlewares=[auth], client_max_size=256 * 1024)
    app["agent"] = agent
    r = app.router
    r.add_get("/healthz", lambda req: web.json_response({"ok": True}))
    r.add_get("/api/status", status)
    r.add_get("/api/events", events)
    r.add_get("/api/logs", logs)
    r.add_get("/api/screenshot.jpg", screenshot)
    r.add_post("/api/client/{action:start|stop|restart}", client_action)
    r.add_post("/api/client/join", client_join)
    r.add_post("/api/macro/{action:start|stop|pause|resume}", macro_action)
    r.add_post("/api/macro/process/{action:start|stop|restart}", macro_process)
    r.add_post("/api/mode", set_mode)
    r.add_get("/api/vnc", vnc)
    r.add_route("*", "/fuzzy/{path:.*}", fuzzy_proxy)
    return app


def build_local_app(agent):
    @web.middleware
    async def auth(request, handler):
        if not _eq(request.headers.get("X-Beehive-Local-Token", ""), agent.cfg.local_token):
            return web.json_response({"ok": False, "error": "unauthorized"}, status=401)
        return await handler(request)

    app = web.Application(middlewares=[auth], client_max_size=64 * 1024)
    app["agent"] = agent
    app.router.add_post("/local/client/join", local_join)
    app.router.add_post("/local/client/start", local_start)
    app.router.add_post("/local/client/stop", local_stop)
    app.router.add_post("/local/event", local_event)
    return app


# ---- network handlers ----

async def status(request):
    agent = request.app["agent"]
    return web.json_response(await agent.status(), dumps=agent.dumps)


async def events(request):
    agent = request.app["agent"]
    try:
        after = int(request.query.get("after", "0"))
    except ValueError:
        after = 0
    return web.json_response({"ok": True, "events": agent.events.since(after)})


async def logs(request):
    agent = request.app["agent"]
    source = request.query.get("source", "cordial")
    procs = {"cordial": agent.client.cordial, "fuzzy": agent.macro.proc, "display": agent.client.display,
             "xwayland": agent.client.xwayland, "vnc": agent.client.vnc}
    proc = procs.get(source)
    if proc is None:
        return web.json_response({"ok": False, "error": f"source is one of {sorted(procs)}"}, status=400)
    try:
        limit = max(1, min(400, int(request.query.get("limit", "200"))))
    except ValueError:
        limit = 200
    return web.json_response({"ok": True, "source": source, "lines": list(proc.lines)[-limit:]})


async def screenshot(request):
    agent = request.app["agent"]
    if agent.client.mode != "run" or not agent.client.display.running:
        return web.json_response({"ok": False, "error": "no X display (setup mode or stopped)"}, status=409)
    try:
        width = max(120, min(1280, int(request.query.get("w", "480"))))
    except ValueError:
        width = 480
    data = await asyncio.get_running_loop().run_in_executor(None, _grab_jpeg, agent.cfg.display, width)
    if data is None:
        return web.json_response({"ok": False, "error": "capture failed"}, status=500)
    return web.Response(body=data, content_type="image/jpeg", headers={"Cache-Control": "no-store"})


def _grab_jpeg(display, width):
    try:
        from PIL import ImageGrab
        img = ImageGrab.grab(xdisplay=display)
        height = max(1, int(img.height * width / img.width))
        img = img.convert("RGB").resize((width, height))
        buf = io.BytesIO()
        img.save(buf, "JPEG", quality=70)
        return buf.getvalue()
    except Exception as e:
        log.warning("screenshot failed: %s", e)
        return None


async def client_action(request):
    agent = request.app["agent"]
    action = request.match_info["action"]
    if action == "stop":
        await agent.client.stop_client()
    else:
        await agent.client.start_client()
    return web.json_response({"ok": True})


async def client_join(request):
    agent = request.app["agent"]
    body = await _json(request)
    if "place_id" in body:
        try:
            place = int(body["place_id"])
        except (TypeError, ValueError):
            return web.json_response({"ok": False, "error": "place_id must be a number"}, status=400)
        link = f"roblox://experiences/start?placeId={place}"
    else:
        link = body.get("link", "")
    try:
        link, _ = normalize_join_link(link)
    except ValueError as e:
        return web.json_response({"ok": False, "error": str(e)}, status=400)
    agent.events.add("client.join", link=link, by="control")
    await agent.client.start_client(link)
    return web.json_response({"ok": True, "link": link})


async def macro_action(request):
    agent = request.app["agent"]
    action = request.match_info["action"]
    if action == "start" and not agent.macro.proc.running:
        await agent.macro.start()
        await asyncio.sleep(3)
    result = await agent.macro.api("POST", action)
    agent.events.add("macro.command", action=action, ok=bool(result.get("ok")))
    return web.json_response(result)


async def macro_process(request):
    agent = request.app["agent"]
    action = request.match_info["action"]
    if action == "stop":
        await agent.macro.stop()
    elif action == "restart":
        await agent.macro.proc.restart_now()
    else:
        await agent.macro.start()
    return web.json_response({"ok": True})


async def set_mode(request):
    agent = request.app["agent"]
    body = await _json(request)
    mode = body.get("mode")
    if mode not in ("run", "setup"):
        return web.json_response({"ok": False, "error": "mode is run or setup"}, status=400)
    if mode == "setup":
        await agent.macro.stop()  # nothing for it to drive while Roblox is in its launcher
    await agent.client.switch_mode(mode)
    if mode == "run" and not agent.macro.proc.running:
        await agent.macro.start()
    return web.json_response({"ok": True, "mode": mode})


async def vnc(request):
    """Relay a noVNC websocket to the local VNC server (x11vnc or wayvnc, 127.0.0.1 only)."""
    agent = request.app["agent"]
    await agent.client.vnc_attach()
    agent.events.add("vnc.attach", viewers=agent.client.vnc_clients)
    try:
        return await relay.pipe_ws_tcp(request, "127.0.0.1", agent.cfg.vnc_port)
    finally:
        agent.client.vnc_detach()


async def fuzzy_proxy(request):
    """Fuzzy's web UI and its eel websocket, behind this agent's auth."""
    agent = request.app["agent"]
    url = f"{agent.macro.base}/{request.match_info['path']}"
    if request.query_string:
        url += "?" + request.query_string
    headers = relay.forward_headers(request)  # drops Origin, so Fuzzy's own origin check passes
    if relay.is_websocket(request):
        return await relay.pipe_ws(request, agent.http(), url.replace("http", "ws", 1), headers)
    return await relay.forward_http(request, agent.http(), url, headers)


# ---- local handlers (from the macro) ----

async def local_join(request):
    agent = request.app["agent"]
    body = await _json(request)
    try:
        link, _ = normalize_join_link(body.get("link", ""))
    except ValueError as e:
        agent.events.add("client.join_refused", error=str(e))
        return web.json_response({"ok": False, "error": str(e)}, status=400)
    agent.events.add("client.join", link=link, by="macro")
    await agent.client.start_client(link)
    return web.json_response({"ok": True})


async def local_start(request):
    agent = request.app["agent"]
    await agent.client.start_client()
    return web.json_response({"ok": True})


async def local_stop(request):
    agent = request.app["agent"]
    agent.events.add("client.stop", by="macro")
    await agent.client.stop_client()
    return web.json_response({"ok": True})


async def local_event(request):
    agent = request.app["agent"]
    body = await _json(request)
    kind = str(body.get("kind", "fuzzy.event"))[:64]
    agent.events.add(kind, title=str(body.get("title", ""))[:200], text=str(body.get("text", ""))[:2000])
    return web.json_response({"ok": True})


async def _json(request):
    try:
        body = await request.json()
    except (ValueError, aiohttp.ContentTypeError):
        return {}
    return body if isinstance(body, dict) else {}
