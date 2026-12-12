use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use super::*;
use crate::account::Account;
use crate::account::ipc;
use crate::config::Config;
use crate::macros::MacroKind;
use crate::roblox::{Builds, OnNewBuild};
use crate::state::Phase;
use crate::state::RunState;
use crate::testing::fake_program;

fn natro(root: &Path) -> Natro {
    let paths = NatroPaths {
        image: root.join("natro"),
        wine: root.join("wine"),
        home: root.join("home"),
        library: root.join("library"),
    };
    let sockets = [
        ("BEEHIVE_CAPTURE_SOCKET", "/run/capture.sock".to_owned()),
        ("BEEHIVE_DEVCTL_SOCKET", "/run/devctl.sock".to_owned()),
        ("BEEHIVE_RESOLUTION", "1920x1080".to_owned()),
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
    assert_eq!(seen("ready"), (Heard::Nothing, None)); // Natro's window up is not Natro ready: a Start is dropped
    assert_eq!(seen("state ready"), (Heard::Nothing, Some(RunState::Stopped)));
    assert_eq!(seen("state starting"), (Heard::Nothing, Some(RunState::Starting)));
    assert_eq!(seen("game join roblox://placeID=1537690962").0, Heard::Join("roblox://placeID=1537690962".into()));
    assert_eq!(seen("state running").1, Some(RunState::Running));
    assert_eq!(seen("state sideways").1, Some(RunState::Running)); // not a state: ignored
    assert_eq!(seen("game stop").0, Heard::GameStopped);
    assert_eq!(seen("lost walk").0, Heard::Lost(Lost::Walk));
    assert_eq!(seen("lost reset").0, Heard::Lost(Lost::Reset));
    assert_eq!(seen("lost somewhere").0, Heard::Nothing);
    assert_eq!(seen("reload").1, Some(RunState::Stopped)); // Natro's Stop reloads it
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
fn the_statistics_come_from_natros_settings_file() {
    let tmp = tempfile::tempdir().unwrap();
    let n = natro(tmp.path());
    assert_eq!(report(&n.paths.app()), Report::default()); // no file yet
    fs::create_dir_all(n.paths.app().join("settings")).unwrap();
    let ini = "[Status]\r\nSessionBugKills=12\r\nTotalBugKills=500\r\nSessionGatherTime=3600\r\nSessionDisconnects=-1\r\n\
        [Collect]\r\nLastClock=1765000000\r\nLastKingBeetle=1\r\n\
        [Quests]\r\nPolarQuestProgress=Polar Bear Quest 4|Kill 10 Ladybugs: Complete|Collect Pollen: 45%\r\nHoneyQuestProgress=Unknown\r\n\
        [Planters]\r\nPlanterName1=PlasticPlanter\r\nPlanterField1=Pine Tree\r\nPlanterHarvestTime1=1765003600\r\n\
        PlanterName2=None\r\nPlanterField2=None\r\nPlanterHarvestTime2=2147483647\r\n\
        PlanterName3=TackyPlanter\r\nPlanterField3=Clover\r\nPlanterHarvestTime3=2147483647\r\n";
    fs::write(n.paths.app().join(SETTINGS), ini).unwrap();
    let r = report(&n.paths.app());
    assert_eq!(r.totals.get("bugs"), Some(&12));
    assert_eq!(r.totals.get("gather_seconds"), None); // written on Stop only: the hub times it (TimeSplit)
    assert_eq!(r.totals.len(), 1); // not the all-time total, not a negative number
    assert_eq!(r.done, BTreeMap::from([("wealth_clock".to_owned(), 1_765_000_000)])); // 1 is never
    let planted = |name: &str, field: &str, ready_at| Planter { name: name.into(), field: field.into(), ready_at };
    assert_eq!(
        r.planters,
        [planted("PlasticPlanter", "Pine Tree", Some(1_765_003_600)), planted("TackyPlanter", "Clover", None)]
    );
    let lines = ["Polar Bear Quest 4", "Kill 10 Ladybugs: Complete", "Collect Pollen: 45%"].map(String::from).to_vec();
    assert_eq!(r.quests, [Quest { giver: "Polar Bear".into(), lines }]);
}

#[test]
fn gathering_and_converting_are_timed_from_the_status_line() {
    assert_eq!(task_of("Gathering: Sunflower Limit 15 - Squares - M"), Some(Task::Gather));
    assert_eq!(task_of("Gathering: Ended Time 15:00 - Time Limit - Return: Walk"), None);
    assert_eq!(task_of("Converting: Balloon"), Some(Task::Convert));
    assert_eq!(task_of("Converting: Backpack Emptied Time: 1:12"), None);
    assert_eq!(task_of("Traveling: Hive"), None);

    let mut split = TimeSplit::default();
    split.status(1000, "Gathering: Sunflower");
    split.running(1000, true);
    split.status(1600, "Traveling: Hive"); // 600 s gathering
    split.status(1630, "Converting: Backpack");
    split.running(1700, false); // 70 s converting, then paused
    split.running(1800, true);
    assert_eq!(split.totals(1830), [("gather_seconds".into(), 600), ("convert_seconds".into(), 100)]);
    split.status(1830, "Gathering: Ended Time 10:00");
    assert_eq!(split.totals(5000)[0].1, 600); // nothing counts after a task ended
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
    // the manual planter cycles go to Natro's other settings file
    n.set("MSlot1Cycle1Planter", &json!("Blue Clay")).unwrap();
    let manual = fs::read_to_string(n.paths.app().join(MANUAL_PLANTERS)).unwrap();
    assert_eq!(manual, "MSlot1Cycle1Planter=Blue Clay\r\n");
    assert_eq!(n.settings()["MSlot1Cycle1Planter"], "Blue Clay");
}

#[test]
fn the_log_is_its_last_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let n = natro(tmp.path());
    let log = n.paths.app().join(LOG);
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let text: String = (1..=300).map(|i| format!("[12/05][10:00:00] line {i}\r\n")).collect::<Vec<_>>().concat();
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
echo state ready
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
    let builds = Builds::new(Arc::clone(&cfg), Arc::default(), Box::new(Vec::new), on_new);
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

    a.macros.natro.start().await;
    let home = a.macros.natro.paths.home.clone();
    assert!(home.join("prefix").join(PREFIX_READY).exists());
    // a copy, not a link: Wine would name the process after the link's target
    let game = home.join("prefix/drive_c/beehive/RobloxPlayerBeta.exe");
    assert!(game.is_file() && !game.is_symlink());
    assert!(home.join("app/submacros/natro_macro.ahk").exists());
    until("Natro's window", || a.macro_run_state() == Some(RunState::Stopped)).await;

    a.drive_game().await; // Natro is waiting: start it, and it opens the game itself
    assert!(!a.roblox.running());
    let private = "roblox://experiences/start?placeId=1537690962&linkCode=abc";
    until("the join", || a.state().join_link.as_deref() == Some(private)).await;
    until("running", || a.macro_run_state() == Some(RunState::Running)).await;
    assert_eq!(a.status(&crate::stats::Stats::default())["macro"]["status"], "Begin: Macro");
    a.drive_game().await;
    assert!(a.roblox.running());
    assert!(a.roblox.argv().contains(&private.to_owned()));

    assert_eq!(a.macro_command("pause").await["ok"], true);
    until("paused", || a.macro_run_state() == Some(RunState::Paused)).await;
    assert!(a.use_macro(MacroKind::Fuzzy).await.is_err()); // one macro per game: not while it plays

    a.macros.natro.stop().await;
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
    a.macros.natro.set("HiveSlot", &json!(3)).unwrap();
    a.reset_macro().await.unwrap();
    assert!(!a.macros.natro.paths.home.exists());
    assert!(fuzzy.exists()); // Fuzzy's settings stay
    assert_eq!(serde_json::to_value(a.record()).unwrap()["macro"], "natro");
}

#[test]
fn uploads_are_checked_and_join_natros_own_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (lib, image) = (tmp.path().join("library"), tmp.path().join("image"));
    for (dir, file) in [("patterns", "Snake.ahk"), ("paths", "gtf-pinetree.ahk")] {
        fs::create_dir_all(image.join(dir)).unwrap();
        fs::write(image.join(dir).join(file), "Send 'w'").unwrap();
    }
    let walk = "loop reps {\r\n  Walk(4)\r\n}\r\n";

    // a pattern is any sensible name; a path must be one Natro has, saved under Natro's spelling
    assert_eq!(library::add(&lib, &image, "patterns", "My Pattern.ahk", walk), Ok("My Pattern".into()));
    assert_eq!(library::add(&lib, &image, "paths", "GTF-PineTree.ahk", walk), Ok("gtf-pinetree".into()));
    assert!(library::add(&lib, &image, "paths", "gtf-moon.ahk", walk).unwrap_err().contains("no path called"));
    for bad in ["../evil.ahk", "a/b.ahk", ".ahk", "-x.ahk", &"x".repeat(41)] {
        assert!(library::add(&lib, &image, "patterns", bad, walk).is_err(), "{bad}");
    }
    assert!(library::add(&lib, &image, "patterns", "Old.ahk", "patterns[\"Old\"] := \"\"").is_err());
    assert!(library::add(&lib, &image, "patterns", "Empty.ahk", " \r\n").is_err());
    // the same name in other case replaces the file
    library::add(&lib, &image, "patterns", "my pattern.ahk", walk).unwrap();

    let list = library::list(&lib, &image);
    assert_eq!(list["patterns"], json!(["my pattern"]));
    assert_eq!(list["paths"], json!(["gtf-pinetree"]));
    assert_eq!(list["builtin"]["patterns"], json!(["Snake"]));

    // starting copies them in over Natro's own, and drops the trust list so Natro asks nobody
    let app = tmp.path().join("app");
    for dir in ["patterns", "paths", "settings/imported"] {
        fs::create_dir_all(app.join(dir)).unwrap();
    }
    fs::write(app.join("paths/gtf-pinetree.ahk"), "Send 'w'").unwrap();
    fs::write(app.join("settings/imported/patternHashes.ahk"), "[]").unwrap();
    library::apply(&lib, &app).unwrap();
    assert_eq!(fs::read_to_string(app.join("patterns/my pattern.ahk")).unwrap(), walk);
    assert_eq!(fs::read_to_string(app.join("paths/gtf-pinetree.ahk")).unwrap(), walk);
    assert!(!app.join("settings/imported/patternHashes.ahk").exists());
    library::apply(&lib, &app).unwrap(); // and again, with no trust list to drop

    assert!(library::remove(&lib, "patterns", "../library/paths/gtf-pinetree").is_err());
    library::remove(&lib, "patterns", "my pattern").unwrap();
    assert_eq!(library::list(&lib, &image)["patterns"], json!([]));
}
