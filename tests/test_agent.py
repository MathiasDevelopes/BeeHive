"""Agent pieces that need no display, Roblox or Docker."""

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "worker" / "agent"))

from beehive_agent import client as client_mod  # noqa: E402
from beehive_agent.client import normalize_join_link  # noqa: E402


class JoinLinks(unittest.TestCase):
    def test_desktop_place_link_becomes_android_form(self):
        self.assertEqual(normalize_join_link("roblox://placeID=1537690962"),
                         ("roblox://experiences/start?placeId=1537690962", 1537690962))

    def test_server_and_private_links_keep_their_server(self):
        link, place = normalize_join_link("roblox://placeID=1537690962&gameInstanceId=3f1c-ab_12")
        self.assertEqual(link, "roblox://experiences/start?placeId=1537690962&gameInstanceId=3f1c-ab_12")
        link, _ = normalize_join_link("roblox://placeID=1537690962&linkCode=12345678901234")
        self.assertIn("linkCode=12345678901234", link)

    def test_share_links_pass_through(self):
        link = "roblox://navigation/share_links?code=abcDEF123&type=Server"
        self.assertEqual(normalize_join_link(link), (link, None))

    def test_refuses_anything_else(self):
        for bad in ["https://evil.example/", "roblox://placeID=0", "roblox://placeID=1&foo=bar",
                    "roblox://placeID=1;rm -rf /", "roblox://placeID=1&gameInstanceId=a b", "",
                    "roblox-player:1+launchmode:play", "roblox://experiences/start?placeId=1&x=%00"]:
            with self.assertRaises(ValueError, msg=bad):
                normalize_join_link(bad)


class Flags(unittest.TestCase):
    def test_merge_keeps_user_flags_and_replaces_managed_ones(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            profiles = tmp / "profiles"
            profiles.mkdir()
            (profiles / "flags.lean.json").write_text(json.dumps({"FIntDebugForceMSAASamples": 0}))
            (profiles / "flags.aggressive.json").write_text(json.dumps({"DFFlagDebugPauseVoxelizer": True}))
            os.environ["XDG_DATA_HOME"] = str(tmp / "data")
            old = client_mod.FLAG_PROFILES
            client_mod.FLAG_PROFILES = profiles
            try:
                cfg = _cfg(tmp, graphics="lean")
                c = client_mod.Client(cfg, _Events())
                flags = cfg.cordial_profile_dir / "flags.json"
                flags.parent.mkdir(parents=True)
                flags.write_text(json.dumps({"MyOwnFlag": True}))
                c.apply_flags()
                self.assertEqual(json.loads(flags.read_text()), {"MyOwnFlag": True, "FIntDebugForceMSAASamples": 0})
                cfg.graphics_profile = "aggressive"
                c.apply_flags()  # switching profiles drops the old managed keys
                self.assertEqual(json.loads(flags.read_text()), {"MyOwnFlag": True, "DFFlagDebugPauseVoxelizer": True})
            finally:
                client_mod.FLAG_PROFILES = old


class RunEnvironment(unittest.TestCase):
    def test_run_mode_sizes_the_game_to_the_display(self):
        with tempfile.TemporaryDirectory() as tmp:
            cfg = _cfg(Path(tmp))
            cfg.width, cfg.height = 1600, 900
            env = client_mod.Client(cfg, _Events()).base_env()
            self.assertEqual(env["CORDIAL_RESOLUTION"], "1600x900")
            self.assertEqual(env["CORDIAL_X11"], "1")
            self.assertNotIn("WAYLAND_DISPLAY", env)


class DisplayBackend(unittest.TestCase):
    def test_auto_picks_gpu_only_with_a_render_node(self):
        with tempfile.TemporaryDirectory() as tmp:
            c = client_mod.Client(_cfg(Path(tmp)), _Events())
            c.render_node = lambda: None
            self.assertEqual(c.backend(), "cpu")
            c.render_node = lambda: "/dev/dri/renderD128"
            self.assertEqual(c.backend(), "gpu")
            c.cfg.display_backend = "cpu"
            self.assertEqual(c.backend(), "cpu")

    def test_gpu_backend_renders_sway_on_the_node_and_runs_rootful_xwayland(self):
        with tempfile.TemporaryDirectory() as tmp:
            cfg = _cfg(Path(tmp))
            cfg.run_dir.mkdir(parents=True)
            c = client_mod.Client(cfg, _Events())
            c.render_node = lambda: "/dev/dri/renderD128"
            c.configure_display()
            self.assertEqual(c.display._argv[0], "sway")
            self.assertEqual(c.display._env["WLR_RENDER_DRM_DEVICE"], "/dev/dri/renderD128")
            self.assertEqual(c.display._env["WLR_RENDERER"], "gles2")
            self.assertIn("-geometry", c.xwayland._argv)
            self.assertIn("1920x1080", c.xwayland._argv)
            self.assertIn("resolution 1920x1080", (cfg.run_dir / "sway-run.config").read_text())


class _Events:
    def add(self, *a, **k):
        pass


def _cfg(tmp, graphics="lean"):
    from beehive_agent.config import Config
    return Config(name="t", profile="bee", place_id=1, width=1920, height=1080, fps=30, graphics_profile=graphics,
                  graphics_backend="auto", mode="run", display_backend="auto", wlr_renderer="gles2",
                  autostart_client=False, autostart_macro=False,
                  token="x" * 32, listen_host="127.0.0.1", listen_port=0, data=tmp, fuzzy_src=tmp / "src",
                  fuzzy_app=tmp / "app", fuzzy_port=0, run_dir=tmp / "run")


if __name__ == "__main__":
    unittest.main()
