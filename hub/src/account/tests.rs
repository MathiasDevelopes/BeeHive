use std::path::Path;
use std::time::SystemTime;

use serde_json::json;

use super::*;
use crate::roblox::OnNewBuild;
use crate::testing::{fake_program, fake_socket};

fn account(root: &Path, record: Value) -> Arc<Account> {
    account_with(Config::for_tests(root), record)
}

fn account_with(cfg: Config, record: Value) -> Arc<Account> {
    let cfg = Arc::new(cfg);
    let mut record = record;
    for (k, v) in [("name", json!("main")), ("slot", json!(0)), ("enabled", json!(true))] {
        record.as_object_mut().unwrap().entry(k).or_insert(v);
    }
    let on_new: OnNewBuild = Box::new(|_| {});
    let builds = Builds::new(Arc::clone(&cfg), Arc::default(), Box::new(Vec::new), on_new);
    Account::new(cfg, serde_json::from_value(record).unwrap(), builds, Box::new(|| {}))
}

fn ago(seconds: u64) -> Instant {
    before(Duration::from_secs(seconds))
}

fn before(time: Duration) -> Instant {
    Instant::now().checked_sub(time).unwrap()
}

#[test]
fn phase_follows_what_is_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    assert_eq!(a.wanted_phase(), Phase::Waiting);
    fs::create_dir_all(a.cfg.builds_dir().join("2.748.0.1")).unwrap();
    assert_eq!(a.wanted_phase(), Phase::SignIn);
    fs::create_dir_all(&a.profile_dir).unwrap();
    fs::write(a.profile_dir.join("cookies"), ".ROBLOSECURITY=x").unwrap();
    assert_eq!(a.wanted_phase(), Phase::Ready); // signed in, macro off: no game running
    a.state().record.macro_on = true;
    assert_eq!(a.wanted_phase(), Phase::Playing);
    a.state().sign_in_requested = true;
    assert_eq!(a.wanted_phase(), Phase::SignIn);
    a.state().problem = Some("needs an update".into());
    assert_eq!(a.wanted_phase(), Phase::Blocked);
    a.state().record.enabled = false;
    assert_eq!(a.wanted_phase(), Phase::Stopped);
}

#[test]
fn playing_opens_the_control_socket_and_hides_the_title_bar() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({"slot": 3}));
    let env = a.roblox_env(true);
    assert_eq!(env["WAYLAND_DISPLAY"], "wayland-1");
    assert_eq!(env["CORDIAL_TITLE_BAR"], "hidden");
    assert_eq!(env["CORDIAL_DEV_CONTROL_SOCKET"], a.run_dir.join("devctl.sock").display().to_string());
    assert!(!env.contains_key("DISPLAY"));
    let env = a.roblox_env(false);
    assert_eq!(env["WAYLAND_DISPLAY"], "wayland-1");
    assert!(!env.contains_key("CORDIAL_DEV_CONTROL")); // no input socket while the user signs in
    assert!(env["XDG_RUNTIME_DIR"].ends_with("/main/xdg"));
}

#[test]
fn the_game_gets_the_accounts_sound_server() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    let env = a.roblox_env(true);
    assert_eq!(env["CORDIAL_AUDIO_HOST"], "pulse");
    assert_eq!(env["PULSE_SERVER"], format!("unix:{}", a.run_dir.join("pulse.sock").display()));
}

#[test]
fn macro_gets_the_desktop_and_control_socket_but_no_hub_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_tests(tmp.path());
    cfg.child_env = crate::config::inheritable(
        [("LANG", "C.UTF-8"), ("BEEHIVE_SECRET_TEST", "x")].map(|(k, v)| (k.into(), v.into())),
    );
    let a = account_with(cfg, json!({}));
    let env = a.macros.fuzzy.env();
    assert!(!env.contains_key("BEEHIVE_SECRET_TEST"));
    assert!(!env.contains_key("DISPLAY"));
    assert_eq!(env["LANG"], "C.UTF-8");
    assert_eq!(env["BEEHIVE_DEVCTL_SOCKET"], a.run_dir.join("devctl.sock").display().to_string());
    assert_eq!(env["BEEHIVE_HUB_SOCKET"], a.run_dir.join("hub.sock").display().to_string());
    assert_eq!(env["XDG_RUNTIME_DIR"], a.run_dir.join("xdg").display().to_string());
    assert_eq!(env["BEEHIVE_RESOLUTION"], "1920x1080");
    assert_eq!(env["OMP_NUM_THREADS"], "2"); // its libraries do not take every core
    assert_eq!(env["OPENBLAS_NUM_THREADS"], "1"); // no spinning helper threads
    assert_eq!(env["FUZZY_OCR_THREADS"], "2");
}

#[test]
fn the_macro_reads_the_screen_through_its_accounts_capture_service() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    let env = a.macros.fuzzy.env();
    assert_eq!(env["BEEHIVE_CAPTURE_SOCKET"], a.capture_socket.display().to_string());
    assert_eq!(a.capture_socket.parent(), Some(a.xdg_runtime().as_path()));
    assert_eq!(a.macros.natro.env()["BEEHIVE_CAPTURE_SOCKET"], a.capture_socket.display().to_string());
    assert!(Arc::ptr_eq(a.process("capture").unwrap(), &a.capture));
}

#[test]
fn desktop_uses_the_gpu_only_when_there_is_one() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    assert_eq!(a.desktop_env(None)["WLR_RENDERER"], "pixman");
    let env = a.desktop_env(Some("/dev/dri/renderD128".into()));
    assert_eq!((env["WLR_RENDERER"].as_str(), env["WLR_RENDER_DRM_DEVICE"].as_str()), ("gles2", "/dev/dri/renderD128"));
    assert_eq!(render_node(&tmp.path().join("dri")), None);
    fs::create_dir_all(tmp.path().join("dri")).unwrap();
    fs::write(tmp.path().join("dri/card0"), "").unwrap();
    fs::write(tmp.path().join("dri/renderD128"), "").unwrap();
    assert!(render_node(&tmp.path().join("dri")).unwrap().ends_with("renderD128"));
}

#[test]
fn on_windows_the_game_draws_through_directx_when_wsl_libraries_are_there() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    assert_eq!(graphics(&a.cfg, false), Graphics::Cpu);
    assert!(!a.roblox_env(true).contains_key("LD_LIBRARY_PATH"));
    fs::write(tmp.path().join("dxg"), "").unwrap();
    assert_eq!(graphics(&a.cfg, false), Graphics::Cpu); // the device alone: Mesa cannot reach it
    let libs = tmp.path().join("wsl/lib");
    fs::create_dir_all(&libs).unwrap();
    fs::write(libs.join("libdxcore.so"), "").unwrap();
    fs::write(libs.join("libd3d12.so"), "").unwrap();
    assert_eq!(graphics(&a.cfg, false), Graphics::DirectX);
    assert_eq!(a.roblox_env(true)["LD_LIBRARY_PATH"], libs.display().to_string());
    assert_eq!(a.roblox_env(true)["GALLIUM_DRIVER"], "d3d12"); // else Mesa picks llvmpipe, the CPU
    assert_eq!(a.roblox_env(false)["LD_LIBRARY_PATH"], libs.display().to_string()); // sign-in too
    assert_eq!(a.desktop_env(None)["WLR_RENDERER"], "pixman"); // the desktop itself stays on the CPU
    assert!(!a.desktop_env(None).contains_key("LD_LIBRARY_PATH"));
    // a render node, when there is one, wins
    fs::create_dir_all(tmp.path().join("dri")).unwrap();
    fs::write(tmp.path().join("dri/renderD128"), "").unwrap();
    assert_eq!(graphics(&a.cfg, false), Graphics::Gpu);
    assert!(!a.roblox_env(true).contains_key("LD_LIBRARY_PATH"));
    assert!(!a.roblox_env(true).contains_key("GALLIUM_DRIVER"));
}

#[tokio::test]
async fn a_game_directx_cannot_draw_runs_on_the_cpu() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("dxg"), "").unwrap();
    let libs = tmp.path().join("wsl/lib");
    fs::create_dir_all(&libs).unwrap();
    fs::write(libs.join("libdxcore.so"), "").unwrap();
    fs::write(libs.join("libd3d12.so"), "").unwrap();
    fake_program(
        tmp.path(),
        "cordial",
        r#"if [ "$GALLIUM_DRIVER" = d3d12 ]; then echo "libEGL warning: egl: failed to create dri2 screen"; fi
exec sleep 30"#,
    );
    let a = account(tmp.path(), json!({}));
    a.check_directx().await; // nothing to read yet
    assert!(!a.state().gpu_failed);
    a.roblox.configure(&["cordial"], a.roblox_env(true), None);
    a.roblox.start();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !a.roblox.any_line("dri2") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    a.check_directx().await;
    assert!(a.state().gpu_failed);
    assert!(!a.roblox.want()); // stopped, so the next reconcile starts it with the CPU's settings
    assert!(a.events.kinds().contains(&"roblox.gpu_failed".to_owned()));
    assert_eq!(graphics(&a.cfg, true), Graphics::CpuFallback);
    assert!(!a.roblox_env(true).contains_key("GALLIUM_DRIVER"));
}

#[test]
fn gpu_driver_settings_reach_the_desktop_and_the_game() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_tests(tmp.path());
    cfg.child_env.insert("GBM_BACKEND".into(), "nvidia-drm".into());
    cfg.child_env.insert("MESA_D3D12_DEFAULT_ADAPTER_NAME".into(), "NVIDIA".into());
    cfg.child_env.insert("SOMETHING_ELSE".into(), "x".into());
    let a = account_with(cfg, json!({}));
    assert_eq!(a.desktop_env(None)["GBM_BACKEND"], "nvidia-drm");
    assert_eq!(a.roblox_env(true)["GBM_BACKEND"], "nvidia-drm");
    assert_eq!(a.roblox_env(true)["MESA_D3D12_DEFAULT_ADAPTER_NAME"], "NVIDIA");
    assert!(!a.roblox_env(true).contains_key("SOMETHING_ELSE")); // only what the tools need
}

#[tokio::test]
async fn rollback_pins_the_last_build_that_ran() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    for v in ["2.747.0.1", "2.748.0.1"] {
        fs::create_dir_all(a.cfg.builds_dir().join(v)).unwrap();
    }
    fs::create_dir_all(&a.profile_dir).unwrap();
    fs::write(a.profile_dir.join(cordial::profile::LAST_BUILD_FILE), "2.747.0.1").unwrap();
    a.roll_back().await;
    assert_eq!(a.pinned().as_deref(), Some("2.747.0.1"));
    assert!(a.record().auto_pinned);
    assert_eq!(a.state().problem, None);
    a.roll_back().await; // the pinned build fails too: only an update helps
    assert!(a.state().problem.as_deref().unwrap().contains("Update BeeHive"));
    a.clear_auto_pin();
    assert_eq!(a.pinned(), None);
}

#[test]
fn grims_raw_frame_becomes_a_jpeg() {
    let mut ppm = b"P6\n2 1\n255\n".to_vec();
    ppm.extend([255, 0, 0, 0, 0, 255]);
    assert!(ppm_to_jpeg(&ppm).unwrap().starts_with(&[0xff, 0xd8]));
    assert!(ppm_to_jpeg(b"not a picture").is_err());
}

#[tokio::test]
async fn waits_until_the_keyboard_and_pointer_are_on_the_seat() {
    let tmp = tempfile::tempdir().unwrap();
    fake_program(
        tmp.path(),
        "beehive-seat",
        "sleep 0.3; echo 'beehive-seat: a keyboard and a pointer are on the seat'; exec sleep 5",
    );
    let a = account(tmp.path(), json!({}));
    assert!(a.ensure_seat().await);
    a.seat.stop().await;
}

#[tokio::test]
async fn a_desktop_the_gpu_cannot_start_runs_on_the_cpu() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("dri")).unwrap();
    fs::write(tmp.path().join("dri/renderD128"), "").unwrap();
    fake_program(
        tmp.path(),
        "sway",
        r#"if [ "$WLR_RENDERER" = gles2 ]; then echo "[sway/server.c:236] Failed to create renderer"; exit 1; fi
touch "$XDG_RUNTIME_DIR/wayland-1"; exec sleep 30"#,
    );
    fake_program(tmp.path(), "beehive-seat", "echo 'a keyboard and a pointer are on the seat'; exec sleep 30");
    fake_program(tmp.path(), "beehive-capture", r#"touch "$1"; exec sleep 30"#);
    let a = account(tmp.path(), json!({}));
    make_private_dir(&a.xdg_runtime()).unwrap();
    a.configure_desktop();
    assert_eq!(a.desktop.env()["WLR_RENDERER"], "gles2");
    let started = Instant::now();
    assert!(a.ensure_desktop().await);
    assert!(started.elapsed() < Duration::from_secs(10)); // it read why, instead of waiting out the timeout
    assert_eq!(a.desktop.env()["WLR_RENDERER"], "pixman");
    assert!(a.state().gpu_failed);
    assert!(a.events.kinds().contains(&"desktop.gpu_failed".to_owned()));
    for proc in [&a.desktop, &a.seat, &a.capture] {
        proc.stop().await;
    }
}

#[tokio::test]
async fn moves_the_pointer_over_the_game_once_cordial_listens() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("devctl.sock");
    let listen = path.clone();
    let server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await; // the game starts before its socket does
        fake_socket(&listen, |_| "ok".into())
    });
    let ms = Duration::from_millis;
    let moved = hover_while_loading(
        &path,
        (960, 540),
        || false,
        HoverTimes { at_most: ms(500), after_join: ms(500), every: ms(50) },
    )
    .await;
    let lines = server.await.unwrap();
    assert!(moved > 2, "{moved}");
    assert!(lock(&lines).iter().all(|l| l == "move 960 540"));
}

#[tokio::test]
async fn hovers_until_a_little_after_the_game_has_joined() {
    let tmp = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let ms = Duration::from_millis;
    // no game socket at all: it keeps trying until the join, then `after_join` more, not `at_most`
    let joined = || start.elapsed() > ms(200);
    let times = HoverTimes { at_most: Duration::from_secs(5), after_join: ms(200), every: ms(50) };
    hover_while_loading(&tmp.path().join("devctl.sock"), (960, 540), joined, times).await;
    assert!(start.elapsed() < ms(1500));
}

// ---- the game's lifecycle: the macro decides what happens in the game, the hub which processes run ----

const BEE_SWARM: &str = "roblox://experiences/start?placeId=1537690962";

/// An account in `playing`, with a stand-in Cordial and a stand-in macro that records its commands.
fn playing(root: &Path) -> (Arc<Account>, Arc<Mutex<Vec<String>>>) {
    fake_program(root, "cordial", "exec sleep 60");
    let a = account(root, json!({"macro_on": true}));
    a.state().phase = Phase::Playing;
    let calls = fake_socket(&a.macros.fuzzy.socket, |_| r#"{"ok": true}"#.into());
    (a, calls)
}

fn macro_is(a: &Account, state: RunState) {
    let code = match state {
        RunState::Running => 2,
        RunState::Stopped => 3,
        _ => 6,
    };
    a.macros.fuzzy.set_state(&json!({"ok": true, "run_state": code}));
}

fn commands(calls: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    lock(calls).iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["cmd"].as_str().unwrap().to_owned()).collect()
}

fn joins_sent(lines: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    lock(lines).iter().filter(|l| l.starts_with("join ")).cloned().collect()
}

#[tokio::test]
async fn the_macro_opens_the_game_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, calls) = playing(tmp.path());
    macro_is(&a, RunState::Stopped);
    a.drive_game().await;
    assert_eq!(commands(&calls), ["start"]); // its first rejoin opens the game; we do not open it first
    assert!(!a.roblox.running());
    a.drive_game().await;
    assert_eq!(commands(&calls), ["start"]); // not again while it is starting
    assert!(!a.roblox.running());
    a.join(BEE_SWARM, "macro").await;
    a.drive_game().await;
    assert!(a.roblox.running());
    a.roblox.stop().await;
}

#[tokio::test]
async fn the_game_opens_anyway_if_the_macro_does_not_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, calls) = playing(tmp.path());
    macro_is(&a, RunState::Stopped);
    a.drive_game().await;
    a.state().held_until = Some(ago(1)); // the macro had its minute
    a.drive_game().await;
    assert!(a.roblox.running());
    assert_eq!(a.activity().key, Doing::Joining);
    a.state().start_sent = Some(ago(31));
    a.control.apply("game.joined", &json!({"place_id": 1_537_690_962}));
    a.drive_game().await;
    assert_eq!(commands(&calls), ["start", "start"]); // once the game is in, it is asked again
    a.roblox.stop().await;
}

#[tokio::test]
async fn a_macro_that_stops_itself_closes_the_game() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _calls) = playing(tmp.path());
    a.control.apply("game.joined", &json!({"place_id": 1_537_690_962}));
    a.state().macro_was = Some(RunState::Running);
    macro_is(&a, RunState::Stopped);
    a.drive_game().await;
    assert!(!a.macro_on()); // and the record says so, so the next tick leaves "playing"
    assert!(!a.record().macro_on);
}

#[tokio::test]
async fn the_game_stays_closed_while_the_macro_rejoins() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _calls) = playing(tmp.path());
    a.drive_game().await;
    assert!(a.roblox.running());
    a.hold_game().await; // what the macro's "close Roblox" does
    a.drive_game().await;
    assert!(!a.roblox.running());
    assert_eq!(a.activity().key, Doing::Rejoining);
    let sent = fake_socket(&a.devctl_socket(), |_| "ok queued".into());
    a.join(BEE_SWARM, "macro").await;
    assert!(joins_sent(&sent).is_empty()); // nothing running to send it into: the next start carries it
    a.drive_game().await;
    assert!(a.roblox.running());
    assert!(a.roblox.argv().contains(&BEE_SWARM.to_owned()));
    a.roblox.stop().await;
}

#[tokio::test]
async fn a_join_goes_into_the_running_game_and_restarts_it_only_if_it_does_not_land() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _calls) = playing(tmp.path());
    a.drive_game().await;
    a.control.apply("game.joined", &json!({"place_id": 1_537_690_962}));
    let sent = fake_socket(&a.devctl_socket(), |line| if line.starts_with("join") { "ok queued" } else { "ok" }.into());
    let private = format!("{BEE_SWARM}&linkCode=abc");
    a.join(&private, "dashboard").await;
    assert_eq!(joins_sent(&sent), [format!("join {private}")]);
    assert!(a.roblox.running());
    assert_eq!(a.activity().key, Doing::Joining);
    a.state().join.as_mut().unwrap().deadline = ago(1);
    a.drive_game().await;
    assert!(!a.roblox.running()); // it did not land in time: start again on the link
    a.drive_game().await;
    assert!(a.roblox.running());
    a.control.apply("game.joined", &json!({"place_id": 1_537_690_962}));
    fs::remove_file(a.devctl_socket()).unwrap(); // the game does not answer
    a.join(BEE_SWARM, "dashboard").await;
    assert!(!a.roblox.running());
}

#[tokio::test]
async fn a_join_that_lands_is_done() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _calls) = playing(tmp.path());
    a.drive_game().await;
    a.control.apply("game.joined", &json!({"place_id": 1_537_690_962}));
    let _sent = fake_socket(&a.devctl_socket(), |_| "ok queued".into());
    a.join(BEE_SWARM, "macro").await;
    a.control.apply("game.joined", &json!({"place_id": 1_537_690_962}));
    a.drive_game().await;
    assert!(a.state().join.is_none());
    assert!(a.roblox.running());
    a.roblox.stop().await;
}

#[tokio::test]
async fn a_join_before_the_game_is_in_restarts_it_on_the_link() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _calls) = playing(tmp.path());
    a.drive_game().await;
    assert!(a.roblox.running());
    let sent = fake_socket(&a.devctl_socket(), |_| "ok queued".into());
    let private = format!("{BEE_SWARM}&linkCode=abc");
    a.join(&private, "macro").await;
    assert!(joins_sent(&sent).is_empty()); // a loading client or its home screen would not act on it
    assert!(!a.roblox.running());
    a.drive_game().await;
    assert!(a.roblox.argv().contains(&private));
    a.roblox.stop().await;
}

// ---- a game stuck on its loading screen ----

fn write_log(profile: &Path, text: &str) {
    let logs = profile.join("data/files/appData/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("Player_last.log"), text).unwrap();
}

fn long_running_game(root: &Path) -> Arc<Account> {
    let a = account(root, json!({}));
    a.roblox.configure(&["sleep", "30"], BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]), None);
    a.roblox.start();
    a.roblox.set_started_at(before(LOAD_TIME + Duration::from_secs(1)));
    a
}

#[tokio::test]
async fn a_game_stuck_joining_is_restarted_once() {
    let tmp = tempfile::tempdir().unwrap();
    let a = long_running_game(tmp.path());
    write_log(&a.profile_dir, "! Joining game\nisDeeplinkToGame:false.\n");
    a.check_loaded().await;
    assert!(!a.roblox.running());
    assert!(a.events.kinds().contains(&"roblox.stuck_loading".to_owned()));
}

#[tokio::test]
async fn a_join_the_engine_dropped_is_restarted_within_seconds() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    a.roblox.configure(&["sleep", "30"], BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]), None);
    a.roblox.start();
    write_log(&a.profile_dir, cordial::engine_log::tests::DROPPED_JOIN);
    a.check_loaded().await;
    assert!(a.roblox.running()); // too early to read anything into the log
    a.roblox.set_started_at(before(DROP_CHECK_AFTER + Duration::from_secs(1)));
    a.check_loaded().await;
    assert!(!a.roblox.running());
    assert!(a.events.kinds().contains(&"roblox.stuck_loading".to_owned()));
}

#[tokio::test]
async fn a_start_that_froze_is_restarted_within_seconds() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    a.roblox.configure(&["sleep", "30"], BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]), None);
    a.roblox.start();
    a.roblox.set_started_at(before(DROP_CHECK_AFTER + Duration::from_secs(5)));
    write_log(&a.profile_dir, cordial::engine_log::tests::FROZEN_START);
    let log = a.profile_dir.join("data/files/appData/logs/Player_last.log");
    let quiet = SystemTime::now() - cordial::engine_log::QUIET_FOR - Duration::from_secs(1);
    fs::File::options().write(true).open(log).unwrap().set_modified(quiet).unwrap();
    fs::write(a.profile_dir.join(".lock"), "").unwrap();
    let mut client = cordial::control::tests::client_holding(&a.profile_dir, false);
    cordial::control::tests::wait_for_holder(&a.profile_dir).await;
    a.check_loaded().await;
    assert!(!a.roblox.running());
    assert!(a.events.kinds().contains(&"roblox.stuck_loading".to_owned()));
    assert!(client.wait().is_ok(), "the client outside the launcher's group is closed too");
    assert!(cordial::control::profile_holders(&a.profile_dir).is_empty());
}

#[tokio::test]
async fn a_game_still_loading_early_on_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    a.roblox.configure(&["sleep", "30"], BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]), None);
    a.roblox.start();
    a.roblox.set_started_at(before(DROP_CHECK_AFTER + Duration::from_secs(1)));
    write_log(&a.profile_dir, "! Joining game\n");
    a.check_loaded().await;
    assert!(a.roblox.running());
    assert_eq!(a.state().load_checked, None); // and it is looked at again on the next tick
    a.roblox.stop().await;
}

#[tokio::test]
async fn a_loaded_game_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let a = long_running_game(tmp.path());
    write_log(&a.profile_dir, "onGameLoaded: placeId:1537690962.\n");
    a.check_loaded().await;
    assert!(a.roblox.running());
    a.roblox.stop().await;
}

// ---- the macro's socket ----

async fn ask_hub(a: &Account, path: &str, token: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(&a.macros.fuzzy.hub_socket).await.unwrap();
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: hub\r\nX-Beehive-Local-Token: {token}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn the_macro_asks_whether_its_own_game_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _calls) = playing(tmp.path());
    let server = ipc::serve(&a).unwrap();
    let token = a.ipc_token.clone();
    assert!(ask_hub(&a, "/local/client", &token).await.contains(r#""running":false"#));
    a.drive_game().await;
    a.state().held_until = Some(ago(1));
    a.drive_game().await;
    assert!(a.roblox.running());
    assert!(ask_hub(&a, "/local/client", &token).await.contains(r#""running":true"#));
    assert!(ask_hub(&a, "/local/client", "wrong").await.starts_with("HTTP/1.1 401"));
    server.abort();
    a.roblox.stop().await;
}

#[tokio::test]
async fn the_macros_report_goes_into_the_next_sample() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({"macro_on": true}));
    fs::create_dir_all(&a.run_dir).unwrap();
    let server = ipc::serve(&a).unwrap();
    let body = r#"{"totals": {"bugs": 4, "quests": 1}, "backpack": 63, "done": {"wealth_clock": 1799999000},
        "planters": [{"name": "plastic", "field": "sunflower", "ready_at": 1800003600}]}"#;
    let request = format!(
        "POST /local/stats HTTP/1.1\r\nHost: hub\r\nX-Beehive-Local-Token: {}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        a.ipc_token,
        body.len()
    );
    let mut stream = tokio::net::UnixStream::connect(&a.macros.fuzzy.hub_socket).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let sample = a.sample(1_800_000_000, Some(12_345)).await;
    assert_eq!((sample.honey, sample.backpack, sample.on), (Some(12_345), Some(63), true));
    assert_eq!(sample.totals.get("bugs"), Some(&4));
    assert!(sample.done.is_empty()); // the first time seen only says when it was
    assert_eq!(a.game_now()["planters"][0]["field"], "sunflower");
    // the clock again: done once more
    a.macros.fuzzy.reported(Report::from_json(&json!({"done": {"wealth_clock": 1_800_000_030u64}})));
    assert_eq!(a.sample(1_800_000_060, None).await.done, ["wealth_clock"]);
    // a report goes stale when the macro stops sending
    a.macros.fuzzy.age_report(Duration::from_secs(600));
    assert!(a.sample(1_800_000_120, None).await.totals.is_empty());
    server.abort();
}

#[test]
fn a_sample_keeps_the_word_the_dashboard_shows() {
    let all = [
        Doing::Stopped,
        Doing::Blocked,
        Doing::Waiting,
        Doing::SignIn,
        Doing::Ready,
        Doing::Opening,
        Doing::Joining,
        Doing::Rejoining,
        Doing::Starting,
        Doing::Running,
        Doing::Paused,
    ];
    for doing in all {
        assert_eq!(json!(doing), doing.as_str());
    }
}

#[test]
fn the_dashboard_reads_graphics_by_the_words_it_knows() {
    let all = [Graphics::Gpu, Graphics::DirectX, Graphics::Cpu, Graphics::CpuFallback];
    assert_eq!(json!(all), json!(["gpu", "directx", "cpu", "cpu_fallback"])); // app.js names them so
}

#[tokio::test]
async fn a_missed_hive_is_an_event_even_when_the_screen_cannot_be_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    let lost = ipc::MacroRequest::KeepScreen { title: "Natro missed its hive".into(), text: "walked back".into() };
    a.on_macro(lost).await; // no desktop here, so no picture
    let events = a.events.since(0, 10);
    let event = events.iter().find(|e| e.kind == "macro.screen").unwrap();
    assert_eq!(event.data["title"], "Natro missed its hive");
    assert!(event.data.get("picture").is_none());
    assert!(a.kept_screen("../../hub/accounts.json").is_none());
}
