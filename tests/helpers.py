import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "hub"))


def config(tmp, **over):
    from beehive.config import Config
    values = dict(data=tmp / "data", run=tmp / "run", web=Path(__file__).resolve().parents[1] / "hub" / "web",
                  listen_host="127.0.0.1", listen_port=0, cookie_secure=False, width=1920, height=1080, fps=30,
                  graphics_profile="lean", graphics_backend="auto", place_id=1537690962, autostart_macro=False,
                  update_hours=6, fuzzy_src=tmp / "fuzzy", fuzzy_python=sys.executable,
                  fetch_bin=str(tmp / "fetch"), cordial_version="test")
    values.update(over)
    return Config(**values)


class Events:
    def __init__(self):
        self.items = []

    def add(self, kind, **data):
        self.items.append((kind, data))
