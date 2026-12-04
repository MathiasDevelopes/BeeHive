"""Hub pieces that need no display, Roblox or Docker."""

import asyncio
import json
import os
import stat
import tempfile
import time
import unittest
from pathlib import Path

from helpers import Events, config

from beehive import cordial, roblox
from beehive.account import Account
from beehive.auth import Auth
from beehive.cordial import normalize_join_link
from beehive.hub import Hub


class JoinLinks(unittest.TestCase):
    def test_desktop_place_link_becomes_android_form(self):
        self.assertEqual(normalize_join_link("roblox://placeID=1537690962"),
                         ("roblox://experiences/start?placeId=1537690962", 1537690962))

    def test_server_and_private_links_keep_their_server(self):
        link, _ = normalize_join_link("roblox://placeID=1537690962&gameInstanceId=3f1c-ab_12")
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


class ProfileFiles(unittest.TestCase):
    def test_flags_merge_keeps_user_flags_and_replaces_managed_ones(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "flags.lean.json").write_text(json.dumps({"FIntDebugForceMSAASamples": 0}))
            (tmp / "flags.aggressive.json").write_text(json.dumps({"DFFlagDebugPauseVoxelizer": True}))
            old, cordial.FLAG_PROFILES = cordial.FLAG_PROFILES, tmp
            try:
                profile = tmp / "profile"
                profile.mkdir()
                (profile / "flags.json").write_text(json.dumps({"MyOwnFlag": True}))
                cordial.apply_flags(profile, "lean", Events())
                self.assertEqual(json.loads((profile / "flags.json").read_text()),
                                 {"MyOwnFlag": True, "FIntDebugForceMSAASamples": 0})
                cordial.apply_flags(profile, "aggressive", Events())  # the old managed keys go
                self.assertEqual(json.loads((profile / "flags.json").read_text()),
                                 {"MyOwnFlag": True, "DFFlagDebugPauseVoxelizer": True})
            finally:
                cordial.FLAG_PROFILES = old

    def test_signed_in_means_a_saved_roblox_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp)
            self.assertFalse(cordial.signed_in(profile))
            (profile / "cookies").write_text("roblox.com\tRBXEventTrackerV2=1\n")
            self.assertFalse(cordial.signed_in(profile))
            (profile / "cookies").write_text("roblox.com\t.ROBLOSECURITY=xyz\n")
            self.assertTrue(cordial.signed_in(profile))

    def test_pins_are_versions_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp)
            cordial.set_pin(profile, "2.748.0.1234")
            self.assertEqual(cordial.read_version(profile / cordial.PIN_FILE), "2.748.0.1234")
            with self.assertRaises(ValueError):
                cordial.set_pin(profile, "../../etc")
            cordial.set_pin(profile, None)
            self.assertIsNone(cordial.read_version(profile / cordial.PIN_FILE))

    def test_builds_sort_by_version_not_text(self):
        with tempfile.TemporaryDirectory() as tmp:
            for v in ("2.748.0.9", "2.748.0.10", "2.701.1.5", ".fetching", "junk"):
                (Path(tmp) / v).mkdir()
            self.assertEqual(cordial.builds(Path(tmp)), ["2.701.1.5", "2.748.0.9", "2.748.0.10"])


class RobloxBuilds(unittest.IsolatedAsyncioTestCase):
    def fake_fetch(self, tmp, lines, code=0):
        script = tmp / "fetch"
        body = "\n".join(f"echo '{json.dumps(line)}'" for line in lines)
        script.write_text(f"#!/bin/sh\necho \"$@\" > {tmp / 'args'}\necho noise\n{body}\nexit {code}\n")
        script.chmod(script.stat().st_mode | stat.S_IEXEC)

    async def test_a_new_build_is_announced(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            cfg = config(tmp)
            self.fake_fetch(tmp, [{"event": "asking", "source": "apkpure"},
                                  {"event": "fetching", "file": "base.apk", "done": 50, "total": 100},
                                  {"event": "done", "version": "2.748.0.1"}])
            events, seen = Events(), []
            builds = roblox.Builds(cfg, events, protected=lambda: ["2.700.0.1"])
            builds.on_new_build(seen.append)
            await builds.update()
            self.assertEqual(builds.state, "idle")
            self.assertEqual(seen, ["2.748.0.1"])
            self.assertEqual((tmp / "args").read_text().split(), ["--protect", "2.700.0.1"])

    async def test_a_failure_is_said_in_plain_words(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            self.fake_fetch(tmp, [{"event": "failed", "kind": "network", "error": "CONNECT proxy failed"}], code=1)
            builds = roblox.Builds(config(tmp), Events())
            await builds.update()
            self.assertEqual(builds.state, "failed")
            self.assertIn("internet connection", builds.error)
            self.assertNotIn("CONNECT", builds.error)

    async def test_missing_fetcher(self):
        with tempfile.TemporaryDirectory() as tmp:
            builds = roblox.Builds(config(Path(tmp)), Events())
            await builds.update()
            self.assertEqual(builds.state, "failed")

    def test_parse_line_ignores_noise(self):
        self.assertIsNone(roblox.parse_line(b"warning: something"))
        self.assertIsNone(roblox.parse_line(b"[1, 2]"))
        self.assertEqual(roblox.parse_line(b'{"event": "done"}'), {"event": "done"})


class Phases(unittest.TestCase):
    def account(self, tmp, **record):
        cfg = config(tmp)
        builds = roblox.Builds(cfg, Events())
        return Account(cfg, {"name": "main", "slot": 0, "enabled": True, **record}, builds), cfg

    def test_phase_follows_what_is_on_disk(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, cfg = self.account(Path(tmp))
            self.assertEqual(a.wanted_phase(), "waiting")
            (cfg.builds_dir / "2.748.0.1").mkdir(parents=True)
            self.assertEqual(a.wanted_phase(), "sign_in")
            a.profile_dir.mkdir(parents=True)
            (a.profile_dir / "cookies").write_text(".ROBLOSECURITY=x")
            self.assertEqual(a.wanted_phase(), "ready")  # signed in, macro off: no game running
            a.record["macro_on"] = True
            self.assertEqual(a.wanted_phase(), "playing")
            a.sign_in_requested = True
            self.assertEqual(a.wanted_phase(), "sign_in")
            a.problem = "needs an update"
            self.assertEqual(a.wanted_phase(), "blocked")
            a.record["enabled"] = False
            self.assertEqual(a.wanted_phase(), "stopped")

    def test_playing_opens_the_control_socket_and_hides_the_title_bar(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = self.account(Path(tmp), slot=3)
            env = a._roblox_env(playing=True)
            self.assertEqual(env["WAYLAND_DISPLAY"], "wayland-1")
            self.assertEqual(env["CORDIAL_TITLE_BAR"], "hidden")
            self.assertEqual(env["CORDIAL_DEV_CONTROL_SOCKET"], str(a.run_dir / "devctl.sock"))
            self.assertNotIn("DISPLAY", env)
            env = a._roblox_env(playing=False)
            self.assertEqual(env["WAYLAND_DISPLAY"], "wayland-1")
            self.assertNotIn("CORDIAL_DEV_CONTROL", env)  # no input socket while the user signs in
            self.assertTrue(env["XDG_RUNTIME_DIR"].endswith("/main/xdg"))

    def test_macro_gets_the_desktop_and_control_socket_but_no_hub_settings(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = self.account(Path(tmp))
            os.environ["BEEHIVE_SECRET_TEST"] = "x"
            try:
                env = a.macro.env()
            finally:
                del os.environ["BEEHIVE_SECRET_TEST"]
            self.assertNotIn("BEEHIVE_SECRET_TEST", env)
            self.assertNotIn("DISPLAY", env)
            self.assertEqual(env["BEEHIVE_DEVCTL_SOCKET"], str(a.run_dir / "devctl.sock"))
            self.assertEqual(env["BEEHIVE_HUB_SOCKET"], str(a.run_dir / "hub.sock"))
            self.assertEqual(env["XDG_RUNTIME_DIR"], str(a.run_dir / "xdg"))
            self.assertEqual(env["BEEHIVE_RESOLUTION"], "1920x1080")
            self.assertEqual(env["OMP_NUM_THREADS"], "2")  # its libraries do not take every core
            self.assertEqual(env["OPENBLAS_NUM_THREADS"], "1")  # no spinning helper threads
            self.assertEqual(env["FUZZY_OCR_THREADS"], "2")

    def test_desktop_uses_the_gpu_only_when_there_is_one(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = self.account(Path(tmp))
            old = account_mod.render_node
            try:
                account_mod.render_node = lambda: None
                self.assertEqual(a._desktop_env()["WLR_RENDERER"], "pixman")
                account_mod.render_node = lambda: "/dev/dri/renderD128"
                env = a._desktop_env()
                self.assertEqual((env["WLR_RENDERER"], env["WLR_RENDER_DRM_DEVICE"]), ("gles2", "/dev/dri/renderD128"))
            finally:
                account_mod.render_node = old

    def test_gpu_driver_settings_reach_the_desktop_and_the_game(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = self.account(Path(tmp))
            os.environ["GBM_BACKEND"] = "nvidia-drm"
            try:
                self.assertEqual(a._desktop_env()["GBM_BACKEND"], "nvidia-drm")
                self.assertEqual(a._roblox_env(True)["GBM_BACKEND"], "nvidia-drm")
            finally:
                del os.environ["GBM_BACKEND"]

    def test_rollback_pins_the_last_build_that_ran(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, cfg = self.account(Path(tmp))
            for v in ("2.747.0.1", "2.748.0.1"):
                (cfg.builds_dir / v).mkdir(parents=True)
            a.profile_dir.mkdir(parents=True)
            (a.profile_dir / cordial.LAST_BUILD_FILE).write_text("2.747.0.1")
            asyncio.run(a._roll_back())
            self.assertEqual(a.pinned(), "2.747.0.1")
            self.assertTrue(a.record["auto_pinned"])
            self.assertIsNone(a.problem)
            asyncio.run(a._roll_back())  # the pinned build fails too: only an update helps
            self.assertIn("Update BeeHive", a.problem)
            a.clear_auto_pin()
            self.assertIsNone(a.pinned())


class Accounts(unittest.IsolatedAsyncioTestCase):
    async def test_names_are_checked_and_slots_reused(self):
        with tempfile.TemporaryDirectory() as tmp:
            hub = Hub(config(Path(tmp)))
            started = []

            async def fake_start(self):
                started.append(self.name)
            old = Account.start
            Account.start = fake_start
            try:
                for bad in ("", "my main", "../x", "a" * 30, "-x"):
                    with self.assertRaises(ValueError, msg=bad):
                        await hub.add_account(bad)
                a = await hub.add_account("main")
                b = await hub.add_account("alt-2")
                self.assertEqual((a.slot, b.slot), (0, 1))
                with self.assertRaises(ValueError):
                    await hub.add_account("main")
                saved = json.loads((hub.cfg.hub_dir / "accounts.json").read_text())
                self.assertEqual([r["name"] for r in saved], ["main", "alt-2"])
            finally:
                Account.start = old
            self.assertEqual(started, ["main", "alt-2"])


class FirstStart(unittest.TestCase):
    def test_setup_code_sets_the_password_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            hash_file = Path(tmp) / "hub" / "admin.hash"
            auth = Auth(hash_file)
            self.assertFalse(auth.password_set)
            with self.assertRaises(PermissionError):
                auth.set_password("wrong", "long enough password")
            with self.assertRaises(ValueError):
                auth.set_password(auth.setup_code, "short")
            auth.set_password(auth.setup_code.upper(), "long enough password")
            self.assertTrue(auth.check_password("long enough password"))
            self.assertFalse(auth.check_password("other"))
            self.assertEqual(stat.S_IMODE(os.stat(hash_file).st_mode), 0o600)
            with self.assertRaises(PermissionError):
                auth.set_password("anything", "another long password")
            self.assertIsNone(Auth(hash_file).setup_code)  # no code once a password exists



class FakeRoblox:
    def __init__(self):
        self.want = self.running = False
        self.halt_reason = self.problem = None
        self.started_at = None
        self.stops = 0

    def configure(self, argv, env=None, cwd=None):
        self.argv = argv

    async def start(self):
        self.want = self.running = True
        self.started_at = time.time()

    async def stop(self):
        self.want = self.running = False
        self.stops += 1


class Lifecycle(unittest.IsolatedAsyncioTestCase):
    """The macro decides what happens in the game; the hub decides which processes run."""

    def account(self, tmp):
        cfg = config(tmp)
        a = Account(cfg, {"name": "main", "slot": 0, "enabled": True, "macro_on": True}, roblox.Builds(cfg, Events()))
        a.phase = "playing"
        a.roblox = FakeRoblox()
        a.control.cordial = a.roblox
        a.control.watch = lambda: None
        a.calls = []

        async def call(cmd, timeout=10, **args):
            a.calls.append(cmd)
            return {"ok": True}
        a.macro.call = call
        return a

    def macro_is(self, a, state):
        a.macro.state = {"ok": True, "run_state": {"running": 2, "stopped": 3, "paused": 6}[state]}

    async def test_the_macro_opens_the_game_itself(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = self.account(Path(tmp))
            self.macro_is(a, "stopped")
            await a._drive_game()
            self.assertEqual(a.calls, ["start"])  # its first rejoin opens the game; we do not open it first
            self.assertFalse(a.roblox.running)
            await a._drive_game()
            self.assertEqual(a.calls, ["start"])  # not again while it is starting
            self.assertFalse(a.roblox.running)
            await a.join("roblox://experiences/start?placeId=1537690962", by="macro")
            await a._drive_game()
            self.assertTrue(a.roblox.running)

    async def test_the_game_opens_anyway_if_the_macro_does_not_ask(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = self.account(Path(tmp))
            self.macro_is(a, "stopped")
            await a._drive_game()
            a._held_until = time.time() - 1  # the macro had its minute
            await a._drive_game()
            self.assertTrue(a.roblox.running)
            self.assertEqual(a.activity()[0], "joining")
            a._start_sent = time.time() - 31
            a.control.apply("game.joined", {"place_id": 1537690962})
            await a._drive_game()
            self.assertEqual(a.calls, ["start", "start"])  # once the game is in, it is asked again

    async def test_a_macro_that_stops_itself_closes_the_game(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = self.account(Path(tmp))
            a.control.apply("game.joined", {"place_id": 1537690962})
            a._macro_was = "running"
            self.macro_is(a, "stopped")
            await a._drive_game()
            self.assertFalse(a.macro_on)
            self.assertTrue(a.record.get("macro_on") is False)  # persisted, so the next tick leaves "playing"

    async def test_the_game_stays_closed_while_the_macro_rejoins(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a = self.account(Path(tmp))
            await a._drive_game()
            a._held_until = time.time() + 60  # what the macro's "close Roblox" sets
            await a.roblox.stop()
            await a._drive_game()
            self.assertFalse(a.roblox.running)
            self.assertEqual(a.activity()[0], "rejoining")
            sent = []

            async def devctl(path, line, timeout=5):
                sent.append(line)
                return "ok queued"
            old, account_mod.devctl = account_mod.devctl, devctl
            try:
                await a.join("roblox://experiences/start?placeId=1537690962", by="macro")
            finally:
                account_mod.devctl = old
            self.assertEqual(sent, [])  # nothing running to send it into: the next start carries it
            await a._drive_game()
            self.assertTrue(a.roblox.running)
            self.assertIn("roblox://experiences/start?placeId=1537690962", a.roblox.argv)

    async def test_a_join_goes_into_the_running_game_and_restarts_it_only_if_it_does_not_land(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a = self.account(Path(tmp))
            await a._drive_game()
            sent = []

            async def devctl(path, line, timeout=5):
                sent.append(line)
                return "ok queued"
            old, account_mod.devctl = account_mod.devctl, devctl
            try:
                await a.join("roblox://experiences/start?placeId=1537690962&linkCode=abc", by="dashboard")
            finally:
                account_mod.devctl = old
            self.assertEqual(sent, ["join roblox://experiences/start?placeId=1537690962&linkCode=abc"])
            self.assertEqual(a.roblox.stops, 0)
            self.assertEqual(a.activity()[0], "joining")
            a._join["deadline"] = time.time() - 1
            await a._drive_game()
            self.assertEqual(a.roblox.stops, 1)  # it did not land in time: start again on the link
            await a._drive_game()
            self.assertTrue(a.roblox.running)
            await a.join("roblox://experiences/start?placeId=1537690962", by="dashboard")  # devctl unreachable
            self.assertEqual(a.roblox.stops, 2)

    async def test_a_join_that_lands_is_done(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a = self.account(Path(tmp))
            await a._drive_game()

            async def devctl(path, line, timeout=5):
                return "ok queued"
            old, account_mod.devctl = account_mod.devctl, devctl
            try:
                await a.join("roblox://experiences/start?placeId=1537690962", by="macro")
            finally:
                account_mod.devctl = old
            a.control.apply("game.joined", {"place_id": 1537690962})
            await a._drive_game()
            self.assertIsNone(a._join)
            self.assertEqual(a.roblox.stops, 0)


if __name__ == "__main__":
    unittest.main()


class ChildOutput(unittest.IsolatedAsyncioTestCase):
    async def test_a_process_that_dies_at_once_logs_why(self):
        from beehive.procs import Events, Managed
        proc = Managed("desktop", Events(), restart=False)
        proc.configure(["sh", "-c", "echo 'failed to create renderer' >&2; exit 1"])
        with self.assertLogs("beehive.procs", level="WARNING") as logs:
            await proc.start()
            for _ in range(100):
                if proc.last_exit:
                    break
                await asyncio.sleep(0.02)
        self.assertIn("failed to create renderer", "\n".join(logs.output))


class GpuFallback(unittest.IsolatedAsyncioTestCase):
    async def test_a_desktop_the_gpu_cannot_start_runs_on_the_cpu(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = Phases.account(None, Path(tmp))
            renderers = []

            class FakeDesktop:
                running = False
                lines = ["[sway/server.c:236] Failed to create renderer"]
                def configure(self, argv, env=None, cwd=None):
                    renderers.append(env["WLR_RENDERER"])
                async def start(self): pass
                async def stop(self): pass

            async def wait_once(path, *args, **kwargs):
                return len(renderers) > 1  # the GPU desktop never comes up; the CPU one does
            old = account_mod.render_node, account_mod._wait_for
            try:
                account_mod.render_node = lambda: "/dev/dri/renderD128"
                account_mod._wait_for = wait_once
                a.desktop = FakeDesktop()
                a.run_dir.mkdir(parents=True)
                a._configure_desktop()
                self.assertTrue(await a._ensure_desktop())
            finally:
                account_mod.render_node, account_mod._wait_for = old
            self.assertEqual(renderers, ["gles2", "pixman"])
            self.assertTrue(a.gpu_failed)
            self.assertIn("desktop.gpu_failed", [e["kind"] for e in a.events.since()])


class GameLog(unittest.TestCase):
    def test_shows_the_newest_engine_log(self):
        from beehive.web import game_log_tail
        with tempfile.TemporaryDirectory() as tmp:
            logs = Path(tmp) / "engine" / "files" / "appData" / "logs"
            self.assertEqual(game_log_tail(Path(tmp), 10), ["(the game has not written a log yet)"])
            logs.mkdir(parents=True)
            (logs / "old.log").write_text("old\n")
            os.utime(logs / "old.log", (1, 1))
            (logs / "new.log").write_text("a\nb\nwaiting for place\n")
            self.assertEqual(game_log_tail(Path(tmp), 2), ["b", "waiting for place"])


class Screenshot(unittest.TestCase):
    def test_grims_raw_frame_becomes_a_jpeg(self):
        from beehive.account import ppm_to_jpeg
        ppm = b"P6\n2 1\n255\n" + bytes([255, 0, 0, 0, 0, 255])
        self.assertTrue(ppm_to_jpeg(ppm).startswith(b"\xff\xd8"))


class CordialShell(unittest.TestCase):
    def test_title_bar_is_hidden_in_cordials_own_settings_and_the_rest_kept(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "cordial" / "shell.json"
            path.parent.mkdir(parents=True)
            path.write_text(json.dumps({"title_bar": "default", "theme": "dark"}))
            cordial.apply_shell_settings(Path(tmp))
            self.assertEqual(json.loads(path.read_text()), {"title_bar": "hidden", "theme": "dark"})

    def test_the_game_gets_the_accounts_sound_server(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = Phases.account(None, Path(tmp))
            env = a._roblox_env(True)
            self.assertEqual(env["CORDIAL_AUDIO_HOST"], "pulse")
            self.assertEqual(env["PULSE_SERVER"], f"unix:{a.run_dir / 'pulse.sock'}")


class Seat(unittest.IsolatedAsyncioTestCase):
    async def test_waits_until_the_keyboard_and_pointer_are_on_the_seat(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = Phases.account(None, Path(tmp))
            a.seat.configure(["sh", "-c", "sleep 0.3; echo 'beehive-seat: a keyboard and a pointer are on the seat'; sleep 5"])
            await a.seat.start()
            try:
                self.assertTrue(await a._ensure_seat())
            finally:
                await a.seat.stop()


class Capture(unittest.TestCase):
    def test_the_macro_reads_the_screen_through_its_accounts_capture_service(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = Phases.account(None, Path(tmp))
            env = a.macro.env()
            self.assertEqual(env["BEEHIVE_CAPTURE_SOCKET"], str(a.macro.capture_socket))
            self.assertEqual(a.macro.capture_socket.parent, a._xdg_runtime())
            self.assertIs(a.processes()["capture"], a.capture)


class Hover(unittest.IsolatedAsyncioTestCase):
    async def test_moves_the_pointer_over_the_game_once_cordial_listens(self):
        from beehive.account import hover_while_loading
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "devctl.sock"
            lines = []

            async def cordial(reader, writer):
                lines.append((await reader.readline()).decode().strip())
                writer.write(b"ok\n")
                await writer.drain()
                writer.close()

            async def listen_later():
                await asyncio.sleep(0.1)  # the game starts before its socket does
                return await asyncio.start_unix_server(cordial, path=str(path))
            server_task = asyncio.create_task(listen_later())
            moved = await hover_while_loading(path, (960, 540), seconds=0.5, every=0.05)
            server = await server_task
            server.close()
            self.assertGreater(moved, 2)
            self.assertEqual(set(lines), {"move 960 540"})

    async def test_hovers_until_a_little_after_the_game_has_joined(self):
        from beehive.account import hover_while_loading
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "devctl.sock"
            start = time.monotonic()
            # no game socket at all: it keeps trying until the join, then `after` more, not the full `seconds`
            await hover_while_loading(path, (960, 540), joined=lambda: time.monotonic() - start > 0.2,
                                      seconds=5, after=0.2, every=0.05)
            self.assertLess(time.monotonic() - start, 1.5)


class StuckLoading(unittest.IsolatedAsyncioTestCase):
    def write_log(self, profile_dir, text, age=0):
        logs = profile_dir / "data" / "files" / "appData" / "logs"
        logs.mkdir(parents=True, exist_ok=True)
        path = logs / f"Player_{len(list(logs.iterdir()))}_last.log"
        path.write_text(text)
        t = time.time() - age
        os.utime(path, (t, t))

    def test_reads_whether_this_start_loaded_a_game(self):
        from beehive import cordial
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp)
            start = time.time() - 60
            self.assertIsNone(cordial.game_loaded(profile, start))
            self.write_log(profile, "onGameLoaded: placeId:1537690962.\n", age=600)  # an earlier start's log
            self.assertIsNone(cordial.game_loaded(profile, start))
            self.write_log(profile, "onGameLoaded: placeId:0.\n! Joining game\nisDeeplinkToGame:false.\n")
            self.assertFalse(cordial.game_loaded(profile, start))  # placeId 0 is the app shell, not the game
            self.write_log(profile, "onGameLoaded: placeId:0.\nonGameLoaded: placeId:1537690962.\n")
            self.assertTrue(cordial.game_loaded(profile, start))

    async def test_a_game_stuck_joining_is_restarted_once(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = Phases.account(None, Path(tmp))
            a.roblox.configure(["sleep", "30"])
            await a.roblox.start()
            try:
                while not a.roblox.running:
                    await asyncio.sleep(0.01)
                a.roblox.started_at = time.time() - account_mod.LOAD_SECONDS - 1
                self.write_log(a.profile_dir, "! Joining game\nisDeeplinkToGame:false.\n")
                await a._check_loaded()
                self.assertFalse(a.roblox.running)
                self.assertTrue(any(e["kind"] == "roblox.stuck_loading" for e in a.events.since(0)))
            finally:
                await a.roblox.stop()

    async def test_a_loaded_game_is_left_alone(self):
        from beehive import account as account_mod
        with tempfile.TemporaryDirectory() as tmp:
            a, _ = Phases.account(None, Path(tmp))
            a.roblox.configure(["sleep", "30"])
            await a.roblox.start()
            try:
                while not a.roblox.running:
                    await asyncio.sleep(0.01)
                a.roblox.started_at = time.time() - account_mod.LOAD_SECONDS - 1
                self.write_log(a.profile_dir, "onGameLoaded: placeId:1537690962.\n")
                await a._check_loaded()
                self.assertTrue(a.roblox.running)
            finally:
                await a.roblox.stop()
