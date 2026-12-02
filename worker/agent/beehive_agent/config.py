"""Worker settings, all from the environment (see .env.example)."""

import os
import re
import secrets
from dataclasses import dataclass, field
from pathlib import Path

from beehive_common.secret import read_secret

BEE_SWARM_PLACE_ID = 1537690962


def _env(name, default=None):
    value = os.environ.get(name)
    return default if value is None or value == "" else value


def _bool(name, default=False):
    value = _env(name)
    if value is None:
        return default
    return value.strip().lower() in ("1", "true", "yes", "on")


@dataclass
class Config:
    name: str
    profile: str
    place_id: int
    width: int
    height: int
    fps: int
    graphics_profile: str
    graphics_backend: str
    mode: str
    display_backend: str
    wlr_renderer: str
    autostart_client: bool
    autostart_macro: bool
    token: str
    listen_host: str
    listen_port: int
    data: Path
    fuzzy_src: Path
    fuzzy_app: Path
    fuzzy_port: int
    run_dir: Path
    display: str = ":1"
    vnc_port: int = 5900
    local_token: str = field(default_factory=lambda: secrets.token_urlsafe(32))
    fuzzy_token: str = field(default_factory=lambda: secrets.token_urlsafe(32))

    @property
    def local_socket(self) -> Path:
        return self.run_dir / "agent.sock"

    @property
    def cordial_profile_dir(self) -> Path:
        data_home = Path(os.environ.get("XDG_DATA_HOME", str(self.data / "xdg" / "data")))
        return data_home / "cordial" / "profiles" / self.profile


def load() -> Config:
    resolution = _env("BEEHIVE_RESOLUTION", "1920x1080")
    m = re.fullmatch(r"(\d{3,4})x(\d{3,4})", resolution)
    if not m:
        raise SystemExit(f"BEEHIVE_RESOLUTION must look like 1920x1080, not {resolution!r}")
    profile = _env("BEEHIVE_PROFILE", "bee")
    if not re.fullmatch(r"[A-Za-z0-9_-]{1,40}", profile):
        raise SystemExit("BEEHIVE_PROFILE may only use letters, digits, - and _")
    token = read_secret("BEEHIVE_AGENT_TOKEN_FILE", "BEEHIVE_AGENT_TOKEN", required=False)
    if len(token) < 24:
        raise SystemExit("The agent token is missing or shorter than 24 characters (run `just secrets`).")
    display_backend = _env("BEEHIVE_DISPLAY_BACKEND", "auto")
    if display_backend not in ("auto", "cpu", "gpu"):
        raise SystemExit("BEEHIVE_DISPLAY_BACKEND is auto, cpu or gpu")
    mode = _env("BEEHIVE_MODE", "run")
    if mode not in ("run", "setup"):
        raise SystemExit("BEEHIVE_MODE is run or setup")
    data = Path(_env("BEEHIVE_DATA", "/data"))
    return Config(
        name=_env("BEEHIVE_WORKER_NAME", os.uname().nodename),
        profile=profile,
        place_id=int(_env("BEEHIVE_PLACE_ID", str(BEE_SWARM_PLACE_ID))),
        width=int(m.group(1)),
        height=int(m.group(2)),
        fps=max(5, min(240, int(_env("BEEHIVE_FPS", "30")))),
        graphics_profile=_env("BEEHIVE_GRAPHICS", "lean"),
        graphics_backend=_env("BEEHIVE_GRAPHICS_BACKEND", "auto"),
        mode=mode,
        display_backend=display_backend,
        wlr_renderer=_env("BEEHIVE_WLR_RENDERER", "gles2"),
        autostart_client=_bool("BEEHIVE_AUTOSTART_CLIENT", True),
        autostart_macro=_bool("BEEHIVE_AUTOSTART_MACRO", False),
        token=token,
        listen_host=_env("BEEHIVE_LISTEN_HOST", "0.0.0.0"),
        listen_port=int(_env("BEEHIVE_LISTEN_PORT", "7000")),
        data=data,
        fuzzy_src=Path(_env("BEEHIVE_FUZZY_SRC", "/opt/fuzzy/app")),
        fuzzy_app=data / "fuzzy" / "app",
        fuzzy_port=int(_env("BEEHIVE_FUZZY_PORT", "8765")),
        run_dir=Path(_env("BEEHIVE_RUN_DIR", "/tmp/beehive")),
    )
