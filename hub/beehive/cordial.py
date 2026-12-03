"""Everything BeeHive knows about Cordial: join links, FastFlags, profile files,
its log lines, and its runtime control socket (docs/runtime-spec.md upstream)."""

import asyncio
import json
import logging
import re
import urllib.parse
from pathlib import Path

from .procs import Managed

log = logging.getLogger("beehive.cordial")

FLAG_PROFILES = Path("/etc/beehive/cordial")

# Files Cordial keeps in a profile directory (cordial-shell/src/profile.rs, secrets.rs).
PIN_FILE = "roblox-version"             # a profile pinned to one build
LAST_BUILD_FILE = "last-roblox-version"  # the build the profile last started
COOKIES_FILE = "cookies"                 # the 0600 session jar with CORDIAL_SECRET_STORE=file

_VERSION = re.compile(r"^[0-9]{1,4}(\.[0-9]{1,9}){2,3}$")

# ---- join links ----

_PLACE = r"(?P<place>[1-9][0-9]{0,15})"
_LINK_PATTERNS = [
    re.compile(r"^roblox://place[Ii][Dd]=" + _PLACE + r"(?P<rest>(&[A-Za-z]+=[A-Za-z0-9_.\-]{1,128}){0,3})$"),
    re.compile(r"^roblox://experiences/start\?place[Ii]d=" + _PLACE + r"(?P<rest>(&[A-Za-z]+=[A-Za-z0-9_.\-]{1,128}){0,3})$"),
]
_SHARE = re.compile(r"^roblox://navigation/share_links\?code=[A-Za-z0-9_\-]{1,128}&type=(Server|ExperienceInvite|ExperienceDetails)$")
# What people copy from roblox.com: a game page, maybe with a private server's link code, or a share link.
_WEB_GAME = re.compile(r"^https://(www\.)?roblox\.com/games/" + _PLACE
                       + r"(/[A-Za-z0-9_\-]{0,100})?/?(\?privateServerLinkCode=(?P<code>[A-Za-z0-9_\-]{1,128}))?$")
_WEB_SHARE = re.compile(r"^https://(www\.)?roblox\.com/share\?code=(?P<code>[A-Za-z0-9_\-]{1,128})"
                        r"&type=(?P<type>Server|ExperienceInvite|ExperienceDetails)$")
_ALLOWED_PARAMS = {"gameInstanceId", "linkCode", "accessCode"}


def normalize_join_link(link: str):
    """A join link in the one shape the Android engine was measured to act on
    (Cordial's deeplink.rs): roblox://experiences/start?placeId=N[&...].
    Returns (link, place_id) or raises ValueError."""
    link = (link or "").strip()
    m = _WEB_GAME.match(link)
    if m:
        query = [("placeId", m.group("place"))] + ([("linkCode", m.group("code"))] if m.group("code") else [])
        return "roblox://experiences/start?" + urllib.parse.urlencode(query), int(m.group("place"))
    m = _WEB_SHARE.match(link)
    if m:
        link = f"roblox://navigation/share_links?code={m.group('code')}&type={m.group('type')}"
    if _SHARE.match(link):
        return link, None
    for pattern in _LINK_PATTERNS:
        m = pattern.match(link)
        if not m:
            continue
        params = urllib.parse.parse_qsl(m.group("rest").lstrip("&"))
        extra = [(k, v) for k, v in params if k in _ALLOWED_PARAMS]
        if len(extra) != len(params):
            raise ValueError("join link has parameters beehive does not pass on")
        query = urllib.parse.urlencode([("placeId", m.group("place"))] + extra)
        return f"roblox://experiences/start?{query}", int(m.group("place"))
    raise ValueError("not a Roblox join link beehive accepts")


# ---- profile files ----

def signed_in(profile_dir: Path) -> bool:
    """A saved Roblox session in the profile (the file store Cordial uses in a container)."""
    try:
        return ".ROBLOSECURITY" in (profile_dir / COOKIES_FILE).read_text(errors="replace")
    except OSError:
        return False


GAME_LOADED = re.compile(rb"onGameLoaded: placeId:[1-9]")


def game_loaded(profile_dir: Path, since: float):
    """Whether the engine's log for the start at `since` says a game finished loading. None: no log yet.

    Blocking (reads a file); call it in an executor.
    """
    logs = [p for p in profile_dir.glob("**/appData/logs/*") if p.is_file() and p.stat().st_mtime >= since]
    if not logs:
        return None
    newest = max(logs, key=lambda p: p.stat().st_mtime)
    with open(newest, "rb") as f:
        return GAME_LOADED.search(f.read(4 * 1024 * 1024)) is not None


def read_version(path: Path):
    try:
        text = path.read_text().strip()
    except OSError:
        return None
    return text if _VERSION.match(text) else None


def set_pin(profile_dir: Path, version):
    """Pin a profile to one Roblox build (Cordial's own rollback), or clear the pin with None."""
    path = profile_dir / PIN_FILE
    if version is None:
        path.unlink(missing_ok=True)
        return
    if not _VERSION.match(version):
        raise ValueError(f"{version!r} is not a Roblox version")
    profile_dir.mkdir(parents=True, exist_ok=True)
    path.write_text(version)


def builds(store: Path):
    """Versions in the shared build store, oldest first (dot-separated numbers)."""
    if not store.is_dir():
        return []
    found = [p.name for p in store.iterdir() if p.is_dir() and _VERSION.match(p.name)]
    return sorted(found, key=lambda v: tuple(int(x) for x in v.split(".")))


def apply_flags(profile_dir: Path, graphics_profile: str, events):
    """Merge the managed FastFlag profile into the profile's flags.json; the user's own keys survive."""
    profile_dir.mkdir(parents=True, exist_ok=True)
    path = profile_dir / "flags.json"
    current = {}
    if path.exists():
        try:
            current = json.loads(path.read_text() or "{}")
        except ValueError:
            events.add("flags.unreadable", path=str(path))
            return
    managed_path = FLAG_PROFILES / f"flags.{graphics_profile}.json"
    state_path = profile_dir / ".beehive-managed-flags.json"
    previous = set(json.loads(state_path.read_text())) if state_path.exists() else set()
    for key in previous:
        current.pop(key, None)
    managed = json.loads(managed_path.read_text()) if managed_path.exists() else {}
    current.update(managed)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(current, indent=2, sort_keys=True))
    tmp.replace(path)
    state_path.write_text(json.dumps(sorted(managed)))


def apply_shell_settings(config_dir: Path):
    """Hide Cordial's title bar in its own settings file.

    CORDIAL_TITLE_BAR=hidden only sets the start: Cordial's launcher then pushes
    shell.json's choice into the running game, and its default puts a 46 px bar
    back over the game, so the game no longer fills the desktop the macro reads.
    """
    path = config_dir / "cordial" / "shell.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        current = json.loads(path.read_text() or "{}") if path.exists() else {}
    except ValueError:
        current = {}
    if not isinstance(current, dict) or current.get("title_bar") == "hidden":
        if isinstance(current, dict):
            return
        current = {}
    current["title_bar"] = "hidden"
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(current, indent=2))
    tmp.replace(path)


# ---- the process ----

class CordialProcess(Managed):
    """Cordial, plus the few lines it prints that change what BeeHive should do."""

    def __init__(self, events):
        super().__init__("roblox", events)
        self.problem = None  # "no_build" | "incompatible", read by the account

    def on_line(self, text):
        lowered = text.lower()
        if "there is no roblox build to run" in lowered:
            self.problem = "no_build"
            self.halt_reason = "Roblox is not downloaded yet"
        elif "load failed" in lowered and "cannot locate symbol" in lowered:
            # this Roblox build needs a newer Cordial; restarting the same build can't help
            self.problem = "incompatible"
            self.halt_reason = "this Roblox version is newer than BeeHive supports"


class RuntimeControl:
    """Game events from Cordial's runtime control socket, <profile>/runtime/<session>/ctl.sock.

    A new controller supersedes the launcher's connection; that is fine here,
    because the hub owns starting and stopping the client.
    """

    def __init__(self, profile_dir: Path, events, cordial: CordialProcess):
        self.profile_dir = profile_dir
        self.events = events
        self.cordial = cordial
        self.game = {}
        self.joins = 0  # counts every game joined, so a join request can tell when it landed
        self._task = None

    def watch(self):
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._run(), name="cordial-control")

    def forget(self):
        self.game = {}

    def _socket(self):
        runtime = self.profile_dir / "runtime"
        if not runtime.is_dir():
            return None
        socks = sorted(runtime.glob("*/ctl.sock"), key=lambda p: p.stat().st_mtime, reverse=True)
        return socks[0] if socks else None

    async def _run(self):
        while self.cordial.want:
            path = self._socket()
            if path is None or not self.cordial.running:
                await asyncio.sleep(2)
                continue
            try:
                await self._session(path)
            except (OSError, asyncio.IncompleteReadError, ValueError) as e:
                log.debug("control socket %s: %s", path, e)
            await asyncio.sleep(3)

    async def _session(self, path):
        reader, writer = await asyncio.open_unix_connection(str(path), limit=70000)
        try:
            hello = {"id": 1, "m": "hello", "p": {
                "protocol": {"major": 1, "minor": 0}, "cordial": "beehive",
                "session": path.parent.name, "reattach": True,
                "caps": {"lifecycle": 1, "events.core": 1, "state": 1},
            }}
            writer.write((json.dumps(hello) + "\n").encode())
            writer.write((json.dumps({"id": 2, "m": "state.get"}) + "\n").encode())
            await writer.drain()
            while self.cordial.running:
                line = await reader.readline()
                if not line:
                    return
                msg = json.loads(line)
                if msg.get("id") == 1 and msg.get("ok"):
                    client = (msg.get("p") or {}).get("client") or {}
                    self.game["client_version"] = client.get("version")
                elif msg.get("id") == 2 and msg.get("ok"):
                    p = msg.get("p") or {}
                    self.apply("game.joined", p.get("game_joined"))
                    self.apply("session.state", p.get("session_state"))
                    self.apply("engine.version", p.get("engine_version"))
                elif "ev" in msg:
                    self.apply(msg["ev"], msg.get("p"))
                    if msg["ev"] == "bye":
                        return
        finally:
            writer.close()

    def apply(self, event, p):
        if not p:
            return
        if event == "game.joined":
            self.joins += 1
            self.game.update({"in_game": True, "place_id": p.get("place_id"), "job_id": p.get("job_id"),
                              "joined_at": p.get("at")})
            self.events.add("game.joined", place_id=p.get("place_id"))
        elif event == "game.left":
            self.game.update({"in_game": False, "left_at": p.get("at")})
            self.events.add("game.left")
        elif event == "session.state":
            self.game.update({"signed_in": p.get("signed_in"), "user_id": p.get("user_id")})
        elif event == "engine.version":
            self.game["engine_version"] = p.get("version")
