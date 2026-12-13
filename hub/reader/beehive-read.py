"""BeeHive's text reader: reads a region of an account's game for the hub's statistics.

The hub starts one for all accounts and talks to it over stdin and stdout, one
JSON object per line:

    -> {"capture": "<account's beehive-capture socket>", "region": [x, y, w, h]}
    <- {"ok": true, "text": "123,456,789 (+1,234/sec)"}
    <- {"ok": false, "error": "..."}

It takes the picture itself from the account's capture service (the same one the
macros use) and reads it with RapidOCR, the text reader already in the image for
Fuzzy Macro. It only reads: what the text means is the hub's business.
"""

import json
import socket
import sys

import numpy as np
from rapidocr_onnxruntime import RapidOCR

# One thread: it reads one small region a minute per account, next to games and macros.
reader = RapidOCR(intra_op_num_threads=1, inter_op_num_threads=1)


# The desktop's pixel formats, by the number beehive-capture sends (a wl_shm format, which is the
# DRM fourcc but for the first two): bytes per pixel, and where blue, green and red are in a pixel.
# GPU desktops differ: an NVIDIA one sends BGR888, three bytes a pixel. Fuzzy's platformLinux.py
# reads the same formats.
LAYOUTS = {
    0: (4, (0, 1, 2)),  # ARGB8888: B G R A in memory
    1: (4, (0, 1, 2)),  # XRGB8888
    0x34324241: (4, (2, 1, 0)),  # ABGR8888 'AB24': R G B A
    0x34324258: (4, (2, 1, 0)),  # XBGR8888 'XB24'
    0x34324752: (3, (0, 1, 2)),  # RGB888 'RG24': B G R
    0x34324742: (3, (2, 1, 0)),  # BGR888 'BG24': R G B
}


def grab(path, x, y, w, h):
    """The region as BGR pixels, as RapidOCR takes an array. beehive-capture's protocol is in
    fetch/src/bin/beehive-capture.rs."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(5)
        s.connect(path)
        s.sendall(f"{x} {y} {w} {h}\n".encode())
        stream = s.makefile("rb")
        head = stream.readline(256).decode().split()
        if not head or head[0] != "ok":
            raise RuntimeError(" ".join(head[1:]) or "the capture service did not answer")
        _, _, rw, rh, stride, fmt, y_invert = (int(v) for v in head[1:])
        data = stream.read(stride * rh)
        if len(data) != stride * rh:
            raise RuntimeError("the picture was cut short")
    return pixels(data, rw, rh, stride, fmt, y_invert)


def pixels(data, w, h, stride, fmt, y_invert):
    """BGR pixels of a picture in the desktop's format."""
    if fmt not in LAYOUTS:
        raise RuntimeError(f"the desktop sends pixel format {fmt:#x}, which the reader does not know")
    size, bgr = LAYOUTS[fmt]
    if w * size > stride:
        raise RuntimeError("the picture's rows are shorter than its width")
    rows = np.frombuffer(data, np.uint8).reshape(h, stride)[:, : w * size].reshape(h, w, size)
    if y_invert:
        rows = rows[::-1]
    return np.ascontiguousarray(rows[:, :, list(bgr)])


def gold_text(image):
    """The part of the honey counter that holds the number. The counter is one line, `Honey`
    in white, the number in gold, the rate `(+1,234/sec)` in grey; read whole, the recogniser
    squeezes that long line and runs the label, number and bracket together ("Honey4059,").
    So keep the columns from the first gold one to the last before a wide gap, with a margin.
    A region with no gold (another font, the counter hidden) is read whole."""
    b, g, r = (image[:, :, i].astype(np.int16) for i in range(3))
    gold = ((r > 150) & (g > 120) & (r - b > 60)).sum(axis=0) > 0
    columns = np.flatnonzero(gold)
    if len(columns) < 4:
        return image
    gap = max(6, image.shape[0] // 4)  # wider than the space between two digits or a comma
    end = columns[0]
    for x in columns[1:]:
        if x - end > gap:
            break
        end = x
    margin = image.shape[0] // 6
    return np.ascontiguousarray(image[:, max(0, columns[0] - margin) : end + margin + 1])


def answer(line):
    try:
        request = json.loads(line)
        x, y, w, h = (int(v) for v in request["region"])
        image = gold_text(grab(str(request["capture"]), x, y, w, h))
        # The region holds one line, so only the recognition model runs: about 20 ms. Finding
        # text boxes first split a counter like 12,345,678 into overlapping pieces.
        result, _ = reader(image, use_det=False, use_cls=False, use_rec=True)
        return {"ok": True, "text": " ".join(str(r[0]) for r in result or [])}
    except Exception as e:  # noqa: BLE001  # why: one bad read must not end the reader
        return {"ok": False, "error": str(e)[:200]}


def main():
    print(json.dumps({"ok": True, "ready": True}), flush=True)
    for line in sys.stdin:
        if line.strip():
            print(json.dumps(answer(line)), flush=True)


if __name__ == "__main__":
    main()
