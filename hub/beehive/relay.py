"""The live screen: the browser's WebSocket (noVNC) joined to the account's VNC
server on loopback.

Nothing from the browser is passed on but the VNC bytes themselves: cookies,
Authorization, Origin and Referer stop at the hub that checked them.
"""

import asyncio
import logging

import aiohttp
from aiohttp import web

log = logging.getLogger("beehive.relay")

MAX_MSG = 16 * 1024 * 1024


def is_websocket(request: web.Request) -> bool:
    return request.headers.get("Upgrade", "").lower() == "websocket"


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
