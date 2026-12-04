"""Resource use of the container (cgroup v2 or v1) and of the processes in it."""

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


def _int(text):
    try:
        return int(text)
    except (TypeError, ValueError):
        return None


class Stats:
    def __init__(self):
        self._last_cpu = None  # (monotonic, usage_usec)
        self._last_proc = {}  # pid -> (monotonic, ticks)

    def container(self):
        """Usage and limits of this container's cgroup (v2, or v1 on older hosts)."""
        v2 = (CGROUP / "cgroup.controllers").exists()
        raw = self._cgroup_v2() if v2 else self._cgroup_v1()
        out = {k: v for k, v in raw.items() if k != "cpu_usage_usec" and v is not None}
        usage, now = raw.get("cpu_usage_usec"), time.monotonic()
        if usage is not None:
            if self._last_cpu and now > self._last_cpu[0]:
                out["cpu_cores_used"] = round((usage - self._last_cpu[1]) / 1e6 / (now - self._last_cpu[0]), 2)
            self._last_cpu = (now, usage)
        return out

    @staticmethod
    def _cgroup_v2():
        stat = _read(CGROUP / "cpu.stat") or ""
        usage = next((int(l.split()[1]) for l in stat.splitlines() if l.startswith("usage_usec")), None)
        mx = _read(CGROUP / "memory.max")
        cpu_max = (_read(CGROUP / "cpu.max") or "max").split()
        return {
            "memory_bytes": _int(_read(CGROUP / "memory.current")),
            "memory_limit_bytes": None if mx in (None, "max") else int(mx),
            "pids": _int(_read(CGROUP / "pids.current")),
            "cpu_limit_cores": None if cpu_max[0] == "max" else round(int(cpu_max[0]) / int(cpu_max[1]), 2),
            "cpu_usage_usec": usage,
        }

    @staticmethod
    def _cgroup_v1():
        quota = _int(_read(CGROUP / "cpu" / "cpu.cfs_quota_us"))
        period = _int(_read(CGROUP / "cpu" / "cpu.cfs_period_us"))
        limit = _int(_read(CGROUP / "memory" / "memory.limit_in_bytes"))
        usage_ns = _int(_read(CGROUP / "cpuacct" / "cpuacct.usage"))
        return {
            "memory_bytes": _int(_read(CGROUP / "memory" / "memory.usage_in_bytes")),
            "memory_limit_bytes": limit if limit and limit < 2 ** 60 else None,  # "unlimited" is a huge number
            "pids": _int(_read(CGROUP / "pids" / "pids.current")),
            "cpu_limit_cores": round(quota / period, 2) if quota and quota > 0 and period else None,
            "cpu_usage_usec": usage_ns // 1000 if usage_ns is not None else None,
        }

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
