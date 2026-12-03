"""Hub settings, read once from the environment (documented in .env.example)."""

import os
import re
from dataclasses import dataclass
from pathlib import Path

BEE_SWARM_PLACE_ID = 1537690962


def _env(name, default):
    value = os.environ.get(name)
    return default if value is None or value == "" else value


def _bool(name, default):
    return _env(name, "1" if default else "0").strip().lower() in ("1", "true", "yes", "on")


@dataclass(frozen=True)
class Config:
    data: Path            # the one volume: accounts, Roblox builds, settings, sessions
    run: Path             # tmpfs: sockets, compositor runtime dirs
    web: Path             # the UI's static files
    listen_host: str
    listen_port: int
    cookie_secure: bool
    width: int
    height: int
    fps: int
    graphics_profile: str   # lean | aggressive | off
    graphics_backend: str   # auto | vulkan | gles
    place_id: int
    update_hours: float     # how often to look for a new Roblox build
    fuzzy_src: Path
    fuzzy_python: str
    fetch_bin: str
    cordial_version: str    # the Cordial this image carries; a change clears automatic rollbacks

    @property
    def hub_dir(self) -> Path:
        return self.data / "hub"

    @property
    def xdg_data(self) -> Path:
        return self.data / "xdg" / "data"

    @property
    def xdg_config(self) -> Path:
        return self.data / "xdg" / "config"

    @property
    def xdg_cache(self) -> Path:
        return self.data / "xdg" / "cache"

    @property
    def builds_dir(self) -> Path:
        """Cordial's store of verified Roblox builds, shared by every account."""
        return self.xdg_data / "cordial" / "builds"

    def profile_dir(self, profile: str) -> Path:
        return self.xdg_data / "cordial" / "profiles" / profile


def load() -> Config:
    resolution = _env("BEEHIVE_RESOLUTION", "1920x1080")
    m = re.fullmatch(r"(\d{3,4})x(\d{3,4})", resolution)
    if not m:
        raise SystemExit(f"BEEHIVE_RESOLUTION must look like 1920x1080, not {resolution!r}")
    graphics = _env("BEEHIVE_GRAPHICS", "lean")
    if graphics not in ("lean", "aggressive", "off"):
        raise SystemExit("BEEHIVE_GRAPHICS is lean, aggressive or off")
    backend = _env("BEEHIVE_GRAPHICS_BACKEND", "auto")
    if backend not in ("auto", "vulkan", "gles"):
        raise SystemExit("BEEHIVE_GRAPHICS_BACKEND is auto, vulkan or gles")
    here = Path(__file__).resolve().parent.parent
    return Config(
        data=Path(_env("BEEHIVE_DATA", "/data")),
        run=Path(_env("BEEHIVE_RUN_DIR", "/tmp/beehive")),
        web=Path(_env("BEEHIVE_WEB_DIR", str(here / "web"))),
        listen_host=_env("BEEHIVE_LISTEN_HOST", "0.0.0.0"),
        listen_port=int(_env("BEEHIVE_LISTEN_PORT", "8080")),
        cookie_secure=_bool("BEEHIVE_COOKIE_SECURE", False),
        width=int(m.group(1)),
        height=int(m.group(2)),
        fps=max(5, min(240, int(_env("BEEHIVE_FPS", "30")))),
        graphics_profile=graphics,
        graphics_backend=backend,
        place_id=int(_env("BEEHIVE_PLACE_ID", str(BEE_SWARM_PLACE_ID))),
        update_hours=max(1.0, float(_env("BEEHIVE_UPDATE_HOURS", "6"))),
        fuzzy_src=Path(_env("BEEHIVE_FUZZY_SRC", "/opt/fuzzy/app")),
        fuzzy_python=_env("BEEHIVE_PYTHON", "/opt/beehive/venv/bin/python"),
        fetch_bin=_env("BEEHIVE_FETCH", "/usr/local/bin/beehive-fetch"),
        cordial_version=_env("BEEHIVE_CORDIAL_VERSION", "dev"),
    )
