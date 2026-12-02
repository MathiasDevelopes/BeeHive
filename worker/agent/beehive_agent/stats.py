"""Resource use of this container (cgroup v2) and of the processes in it."""

import os
import time
from pathlib import Path

CGROUP = Path("/sys/fs/cgroup")
_PAGE = os.sysconf("SC_PAGE_SIZE")
_TICKS = os.sysconf("SC_CLK_TCK")


def _read(path, default=None):
    try:
        return path.read_text().strip()
    except OSError:
        return default


class Stats:
    def __init__(self):
        self._last_cpu = None  # (monotonic, usage_usec)
        self._last_proc = {}  # pid -> (monotonic, ticks)

    def container(self):
        out = {}
        cur = _read(CGROUP / "memory.current")
        mx = _read(CGROUP / "memory.max")
        if cur is not None:
            out["memory_bytes"] = int(cur)
        if mx and mx != "max":
            out["memory_limit_bytes"] = int(mx)
        pids = _read(CGROUP / "pids.current")
        if pids is not None:
            out["pids"] = int(pids)
        cpu_max = _read(CGROUP / "cpu.max")
        if cpu_max and not cpu_max.startswith("max"):
            quota, period = cpu_max.split()
            out["cpu_limit_cores"] = round(int(quota) / int(period), 2)
        stat = _read(CGROUP / "cpu.stat")
        if stat:
            usage = next((int(line.split()[1]) for line in stat.splitlines() if line.startswith("usage_usec")), None)
            now = time.monotonic()
            if usage is not None and self._last_cpu:
                dt = now - self._last_cpu[0]
                if dt > 0:
                    out["cpu_cores_used"] = round((usage - self._last_cpu[1]) / 1e6 / dt, 2)
            if usage is not None:
                self._last_cpu = (now, usage)
        return out

    def process(self, pid):
        """RSS and CPU of a process and all its descendants."""
        if not pid:
            return None
        family = self._descendants(pid)
        rss = 0
        ticks = 0
        for p in family:
            stat = _read(Path(f"/proc/{p}/stat"))
            statm = _read(Path(f"/proc/{p}/statm"))
            if not stat or not statm:
                continue
            fields = stat.rsplit(")", 1)[1].split()
            ticks += int(fields[11]) + int(fields[12])  # utime + stime
            rss += int(statm.split()[1]) * _PAGE
        now = time.monotonic()
        out = {"rss_bytes": rss, "processes": len(family)}
        last = self._last_proc.get(pid)
        if last and now > last[0]:
            out["cpu_cores_used"] = round((ticks - last[1]) / _TICKS / (now - last[0]), 2)
        self._last_proc[pid] = (now, ticks)
        return out

    @staticmethod
    def _descendants(root):
        children = {}
        for entry in os.listdir("/proc"):
            if not entry.isdigit():
                continue
            stat = _read(Path(f"/proc/{entry}/stat"))
            if not stat:
                continue
            ppid = int(stat.rsplit(")", 1)[1].split()[1])
            children.setdefault(ppid, []).append(int(entry))
        found, stack = [], [root]
        while stack:
            pid = stack.pop()
            found.append(pid)
            stack.extend(children.get(pid, []))
        return found
