use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use super::*;
use crate::account::{Account, Phase};
use crate::config::Config;
use crate::ipc;
use crate::macros::MacroKind;
use crate::roblox::{Builds, OnNewBuild};
use crate::testing::fake_program;

fn natro(root: &Path) -> Natro {
    let paths = NatroPaths { image: root.join("natro"), wine: root.join("wine"), home: root.join("home") };
    let sockets = [
        ("BEEHIVE_CAPTURE_SOCKET", "/run/capture.sock".to_string()),
        ("BEEHIVE_DEVCTL_SOCKET", "/run/devctl.sock".to_string()),
        ("BEEHIVE_RESOLUTION", "1920x1080".to_string()),
    ];
    Natro::new(paths, BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]), sockets, Arc::default())
}

#[test]
fn the_bridges_lines_set_the_run_state_and_ask_for_the_game() {
    let tmp = tempfile::tempdir().unwrap();
    let n = natro(tmp.path());
    let seen = |line: &str| {
        let heard = n.heard(line);
        (heard, lock(&n.seen).run_state)
    };
    assert_eq!(seen("ready"), (Heard::Nothing, Some("stopped")));
    assert_eq!(seen("state starting"), (Heard::Nothing, Some("starting")));
    assert_eq!(seen("game join roblox://placeID=1537690962").0, Heard::Join("roblox://placeID=1537690962".into()));
    assert_eq!(seen("state running").1, Some("running"));
    assert_eq!(seen("state sideways").1, Some("running")); // not a state: ignored
    assert_eq!(seen("game stop").0, Heard::GameStopped);
    assert_eq!(seen("reload").1, Some("stopped")); // Natro's Stop reloads it
    n.heard("status Gathering: Sunflower");
    assert_eq!(lock(&n.seen).status, "Gathering: Sunflower");
    assert_eq!(n.run_state(), None); // nothing of that counts while the process isn't running
}

#[test]
fn wine_gets_the_prefix_and_the_sockets() {
    let tmp = tempfile::tempdir().unwrap();
    let env = natro(tmp.path()).env();
    assert_eq!(env["WINEPREFIX"], tmp.path().join("home/prefix").display().to_string());
    assert_eq!(env["BEEHIVE_CAPTURE_SOCKET"], "/run/capture.sock");
    assert_eq!(env["BEEHIVE_RESOLUTION"], "1920x1080");
    assert_eq!(env["WINEDEBUG"], "-all");
    assert_eq!(windows_path(Path::new("/data/accounts/main/natro/app")), r"Z:\data\accounts\main\natro\app");
}

#[test]
fn settings_are_read_and_written_as_natro_does() {
    let text =
        "[Gather]\r\nFieldName1=Sunflower\r\nFieldPatternReps1=3\r\n; a comment\r\n[Settings]\r\nPrivServer=\r\n";
    let read = read_ini(text);
    assert_eq!(read["FieldName1"], "Sunflower");
    assert_eq!(read["FieldPatternReps1"], 3);
    assert_eq!(read["PrivServer"], "");
    let text = set_ini(text, "FieldName1", "Pine Tree");
    let text = set_ini(&text, "HiveSlot", "3");
    let read = read_ini(&text);
    assert_eq!(read["FieldName1"], "Pine Tree");
    assert_eq!(read["HiveSlot"], 3);
    assert_eq!(read["FieldPatternReps1"], 3);
    assert!(text.contains("[Gather]\r\nFieldName1=Pine Tree\r\n"));
    assert_eq!(ini_value(&json!(true)).unwrap(), "1");
    assert_eq!(ini_value(&json!(12.5)).unwrap(), "12.5");
    assert!(ini_value(&json!("two\nlines")).is_err());
    assert!(ini_value(&json!({"a": 1})).is_err());
    assert!(is_key("FieldName1") && !is_key("1abc") && !is_key("a=b") && !is_key(""));
}

#[test]
fn a_setting_lands_in_the_accounts_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let n = natro(tmp.path());
    n.set("FieldName1", &json!("Rose")).unwrap();
    n.set("FieldDriftCheck1", &json!(false)).unwrap();
    assert!(n.set("Field\nName", &json!("x")).is_err());
    let settings = n.settings();
    assert_eq!(settings["FieldName1"], "Rose");
    assert_eq!(settings["FieldDriftCheck1"], 0);
}

#[test]
fn the_log_is_its_last_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let n = natro(tmp.path());
    let log = n.paths.app().join(LOG);
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let text: String = (1..=300).map(|i| format!("[12/05][10:00:00] line {i}\r\n")).collect();
    fs::write(&log, text).unwrap();
    let lines = n.log(200);
    assert_eq!(lines.len(), 200);
    assert_eq!(lines.last().unwrap(), "[12/05][10:00:00] line 300");
}

// ---- Natro in an account, with stand-ins for Wine and the bridge ----

/// A `wine` that sets up a prefix as wineboot would and otherwise plays beehive-natro.exe.
fn fake_wine(root: &Path) {
    let bin = root.join("wine/bin");
    fs::create_dir_all(&bin).unwrap();
    let script = r#"#!/bin/sh
echo "$*" >> "${WINEPREFIX%/prefix}/wine-calls"
case "$1" in
  wineboot) mkdir -p "$WINEPREFIX/drive_c"; exit 0 ;;
  reg) exit 0 ;;
esac
echo ready
while read cmd; do
  case "$cmd" in
    start) echo "state starting"; echo "status Begin: Macro"
           echo "game join roblox://placeID=1537690962&linkcode=abc"; echo "state running" ;;
    pause) echo "state paused" ;;
    stop) echo "state stopped"; echo reload ;;
  esac
done
"#;
    for (name, text) in [
        ("wine", script),
        ("wineserver", "#!/bin/sh\necho \"wineserver $*\" >> \"${WINEPREFIX%/prefix}/wine-calls\"\n"),
    ] {
        fs::write(bin.join(name), text).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let app = root.join("natro/app/submacros");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("natro_macro.ahk"), "").unwrap();
    fs::create_dir_all(root.join("natro/bin")).unwrap();
    fs::write(root.join("natro/bin/beehive-natro.exe"), "").unwrap();
}

fn account(root: &Path, record: Value) -> Arc<Account> {
    let cfg = Arc::new(Config::for_tests(root));
    let on_new: OnNewBuild = Box::new(|_| {});
    let builds = Builds::new(cfg.clone(), Arc::default(), Box::new(Vec::new), on_new);
    let mut record = record;
    for (k, v) in [("name", json!("main")), ("slot", json!(0)), ("enabled", json!(true))] {
        record.as_object_mut().unwrap().entry(k).or_insert(v);
    }
    Account::new(cfg, serde_json::from_value(record).unwrap(), builds, Box::new(|| {}))
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "waited too long for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn natro_opens_the_game_through_the_hub_and_its_wine_ends_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    fake_wine(tmp.path());
    fake_program(tmp.path(), "cordial", "exec sleep 60");
    let a = account(tmp.path(), json!({"macro": "natro", "macro_on": true}));
    a.state().phase = Phase::Playing;
    let _lines = ipc::natro_lines(&a).unwrap();

    a.natro.start().await;
    let home = a.natro.paths.home.clone();
    assert!(home.join("prefix").join(PREFIX_READY).exists());
    assert!(home.join("prefix/drive_c/beehive/RobloxPlayerBeta.exe").is_symlink());
    assert!(home.join("app/submacros/natro_macro.ahk").exists());
    until("Natro's window", || a.macro_run_state() == Some("stopped")).await;

    a.drive_game().await; // Natro is waiting: start it, and it opens the game itself
    assert!(!a.roblox.running());
    let private = "roblox://experiences/start?placeId=1537690962&linkCode=abc";
    until("the join", || a.state().join_link.as_deref() == Some(private)).await;
    until("running", || a.macro_run_state() == Some("running")).await;
    assert_eq!(a.status(&crate::stats::Stats::default())["macro"]["status"], "Begin: Macro");
    a.drive_game().await;
    assert!(a.roblox.running());
    assert!(a.roblox.argv().contains(&private.to_string()));

    assert_eq!(a.macro_command("pause").await["ok"], true);
    until("paused", || a.macro_run_state() == Some("paused")).await;
    assert!(a.use_macro(MacroKind::Fuzzy).await.is_err()); // one macro per game: not while it plays

    a.natro.stop().await;
    a.roblox.stop().await;
    let calls = fs::read_to_string(home.join("wine-calls")).unwrap();
    assert!(calls.contains("wineboot -i") && calls.contains("reg import"));
    assert!(calls.lines().last().unwrap().contains("wineserver -k"));
}

#[tokio::test]
async fn switching_and_resetting_keep_each_macros_own_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let a = account(tmp.path(), json!({}));
    assert_eq!(a.macro_kind(), MacroKind::Fuzzy);
    let fuzzy = tmp.path().join("data/accounts/main/macro");
    fs::create_dir_all(fuzzy.join("settings")).unwrap();
    a.use_macro(MacroKind::Natro).await.unwrap();
    assert_eq!(a.record().macro_kind, MacroKind::Natro);
    a.natro.set("HiveSlot", &json!(3)).unwrap();
    a.reset_macro().await.unwrap();
    assert!(!a.natro.paths.home.exists());
    assert!(fuzzy.exists()); // Fuzzy's settings stay
    assert_eq!(serde_json::to_value(a.record()).unwrap()["macro"], "natro");
}
