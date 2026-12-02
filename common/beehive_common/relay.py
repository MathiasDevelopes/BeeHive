"""Reverse proxying: plain HTTP requests and WebSockets, the same way in every hop.

browser ─▶ control plane ─▶ agent ─▶ Fuzzy / VNC

Each hop strips credentials and hop-by-hop headers before passing a request on,
so a session cookie or token never reaches the next service.
"""

import asyncio
import logging

import aiohttp
from aiohttp import web

log = logging.getLogger("beehive.relay")

HOP_HEADERS = frozenset({
    "connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailers",
    "transfer-encoding", "upgrade", "host", "content-length",
    # credentials and browser context stay at the hop that checked them
    "authorization", "cookie", "origin", "referer", "x-beehive",
})
MAX_MSG = 16 * 1024 * 1024


def is_websocket(request: web.Request) -> bool:
    return request.headers.get("Upgrade", "").lower() == "websocket"


def forward_headers(request: web.Request, extra: dict | None = None) -> dict:
    headers = {k: v for k, v in request.headers.items() if k.lower() not in HOP_HEADERS}
    headers.update(extra or {})
    return headers


async def forward_http(request: web.Request, session: aiohttp.ClientSession, url: str,
                       headers: dict, timeout: float = 60) -> web.Response:
    """Send the request on and return the reply. Bodies stay encoded as they came (the session
    must be made with auto_decompress=False)."""
    body = await request.read() if request.can_read_body else None
    try:
        async with session.request(request.method, url, headers=headers, data=body, allow_redirects=False,
                                   timeout=aiohttp.ClientTimeout(total=timeout)) as resp:
            payload = await resp.read()
            out = {k: v for k, v in resp.headers.items() if k.lower() not in HOP_HEADERS}
            return web.Response(status=resp.status, body=payload, headers=out)
    except (aiohttp.ClientError, asyncio.TimeoutError):
        return web.json_response({"ok": False, "error": "upstream unreachable"}, status=502)


async def pipe_ws(request: web.Request, session: aiohttp.ClientSession, url: str, headers: dict,
                  protocols: tuple = ()) -> web.WebSocketResponse:
    """Accept the browser's WebSocket and join it to an upstream one, both directions."""
    ws = web.WebSocketResponse(protocols=protocols, max_msg_size=MAX_MSG, heartbeat=30)
    await ws.prepare(request)
    try:
        async with session.ws_connect(url, headers=headers, protocols=protocols, max_msg_size=MAX_MSG) as up:
            await _join(ws, up)
    except aiohttp.ClientError as e:
        log.info("websocket to %s failed: %s", url, e)
    await ws.close()
    return ws


async def pipe_ws_tcp(request: web.Request, host: str, port: int) -> web.WebSocketResponse:
    """Accept a binary WebSocket (noVNC) and join it to a raw TCP socket (the VNC server)."""
    ws = web.WebSocketResponse(protocols=("binary",), max_msg_size=MAX_MSG, heartbeat=30)
    await ws.prepare(request)
    try:
        reader, writer = await asyncio.open_connection(host, port)
    except OSError as e:
        await ws.close(code=1011, message=f"unavailable: {e}".encode()[:120])
        return ws

    async def tcp_to_ws():
        while data := await reader.read(65536):
            await ws.send_bytes(data)
        await ws.close()

    task = asyncio.create_task(tcp_to_ws())
    try:
        async for msg in ws:
            if msg.type != aiohttp.WSMsgType.BINARY:
                break
            writer.write(msg.data)
            await writer.drain()
    finally:
        task.cancel()
        writer.close()
    await ws.close()
    return ws


async def _join(ws, up):
    async def down():
        async for msg in up:
            if not await _send(ws, msg):
                break
        await ws.close()

    task = asyncio.create_task(down())
    try:
        async for msg in ws:
            if not await _send(up, msg):
                break
    finally:
        task.cancel()


async def _send(target, msg) -> bool:
    if msg.type == aiohttp.WSMsgType.TEXT:
        await target.send_str(msg.data)
    elif msg.type == aiohttp.WSMsgType.BINARY:
        await target.send_bytes(msg.data)
    else:
        return False
    return True
