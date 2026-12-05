"""Stand-ins for beehive-capture and Cordial's control socket, for the Natro-on-Wine spike.

Usage: python3 -I fakes.py <dir>   (creates capture.sock, devctl.sock, cordial.log and magenta.bmp in <dir>)

capture: a 1920x1080 picture where pixel (x, y) is B = x % 256, G = y % 256, R = (x // 256) * 16 + (y // 256)
         plus a 40x40 pure-magenta square at (1500, 700) for ImageSearch.
cordial: logs every line to cordial.log and answers "ok".
"""
import os, socket, sys, threading

W, H = 1920, 1080

def pixel(x, y):
    if 1500 <= x < 1540 and 700 <= y < 740:
        return bytes((255, 0, 255, 255))
    return bytes((x % 256, y % 256, (x // 256) * 16 + (y // 256), 255))

ROWS = [b"".join(pixel(x, y) for x in range(W)) for y in range(H)]

def capture_client(conn):
    f = conn.makefile("rb")
    for line in f:
        x, y, w, h = map(int, line.split())
        x0, y0, x1, y1 = max(x, 0), max(y, 0), min(x + w, W), min(y + h, H)
        cw, ch = max(x1 - x0, 0), max(y1 - y0, 0)
        conn.sendall(f"ok {x0 - x} {y0 - y} {cw} {ch} {cw * 4} 1 0\n".encode())
        conn.sendall(b"".join(ROWS[r][x0 * 4:x1 * 4] for r in range(y0, y1)))

def cordial_client(conn, log):
    line = conn.makefile("rb").readline().decode().strip()
    log.write(line + "\n"); log.flush()
    conn.sendall(b"ok\n"); conn.close()

def serve(path, handler, *args):
    if os.path.exists(path): os.unlink(path)
    s = socket.socket(socket.AF_UNIX); s.bind(path); s.listen(16)
    while True:
        c, _ = s.accept()
        threading.Thread(target=handler, args=(c, *args), daemon=True).start()

def write_needle(path):
    """The 20x20 magenta BMP test.ahk looks for."""
    import struct
    row = bytes((255, 0, 255)) * 20
    data = (row + b"\0" * (-len(row) % 4)) * 20
    header = struct.pack("<2sIHHI", b"BM", 54 + len(data), 0, 0, 54)
    header += struct.pack("<IiiHHIIiiII", 40, 20, 20, 1, 24, 0, len(data), 2835, 2835, 0, 0)
    open(path, "wb").write(header + data)

if __name__ == "__main__":
    d = sys.argv[1]
    write_needle(os.path.join(d, "magenta.bmp"))
    log = open(os.path.join(d, "cordial.log"), "a")
    threading.Thread(target=serve, args=(os.path.join(d, "capture.sock"), capture_client), daemon=True).start()
    serve(os.path.join(d, "devctl.sock"), cordial_client, log)
