//! The game engine's own log in a profile: whether a start loaded a game, and its last lines.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex_lite::Regex;

use crate::util::pattern;

/// The engine's log files under a profile (`**/appData/logs/*`), with when each was last written.
pub fn engine_logs(profile_dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut found = Vec::new();
    let mut stack = vec![profile_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let in_logs = dir.file_name().is_some_and(|n| n == "logs")
            && dir.parent().and_then(Path::file_name).is_some_and(|n| n == "appData");
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue }; // DirEntry::metadata does not follow links
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() && in_logs {
                found.push((entry.path(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
    }
    found
}

fn newest_log(profile_dir: &Path, since: SystemTime) -> Option<PathBuf> {
    engine_logs(profile_dir).into_iter().filter(|(_, t)| *t >= since).max_by_key(|(_, t)| *t).map(|(p, _)| p)
}

/// How far the start at `since` got, by the engine's own log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// The engine has not written a log for this start yet.
    NoLog,
    /// No game has loaded yet.
    Loading,
    /// A game finished loading (the app shell's own "game" is place 0, not a game).
    Loaded,
    /// The engine tore its own join down: the client will sit on "Joining server" forever.
    ///
    /// On some cold starts the engine joins from its home screen before Cordial has started the
    /// app shell; starting the shell then finalizes that join halfway ("Forcing finalize experience
    /// coordinator") and the client disconnects itself (`DisconnectClientInitiated`).
    Dropped,
    /// The engine froze tearing that early join down: it began the finalize's blocking stop and never
    /// finished it (no `~UgcExperienceController`), and its log went quiet.
    ///
    /// The same race as `Dropped`, lost one step earlier (Jan's log, 2026-12-07: joined at 1.4 s,
    /// finalize at 1.9 s, last line at 3.9 s). Cordial's own freeze check (issue 92) calls it healthy,
    /// because the first render view was released before the finalize, so Cordial never restarts it.
    Frozen,
}

/// A log not written for this long belongs to an engine that stopped; a loading one writes all the time.
pub const QUIET_FOR: Duration = Duration::from_secs(5);

/// Blocking (reads a file).
pub fn game_load(profile_dir: &Path, since: SystemTime) -> Load {
    static LOADED: LazyLock<Regex> = LazyLock::new(|| pattern(r"onGameLoaded: placeId:[1-9]"));
    const FINALIZE: &str = "Forcing finalize experience coordinator";
    let newest = engine_logs(profile_dir).into_iter().filter(|(_, t)| *t >= since).max_by_key(|(_, t)| *t);
    let Some((newest, written)) = newest else { return Load::NoLog };
    let bytes = read_head(&newest, 4 * 1024 * 1024).unwrap_or_default();
    let log = String::from_utf8_lossy(&bytes);
    let finalize_unfinished =
        log.split_once(FINALIZE).is_some_and(|(_, after)| !after.contains("~UgcExperienceController"));
    let quiet = written.elapsed().is_ok_and(|quiet| quiet >= QUIET_FOR);
    if LOADED.is_match(&log) {
        Load::Loaded
    } else if log.contains(FINALIZE) && log.contains("DisconnectClientInitiated") {
        Load::Dropped
    } else if finalize_unfinished && quiet {
        Load::Frozen
    } else {
        Load::Loading
    }
}

/// The last lines of the newest log the engine wrote for this profile. Blocking (reads a file).
pub fn game_log_tail(profile_dir: &Path, limit: usize) -> Vec<String> {
    let Some(newest) = newest_log(profile_dir, SystemTime::UNIX_EPOCH) else {
        return vec!["(the game has not written a log yet)".into()];
    };
    let bytes = read_tail(&newest, 256 * 1024).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(limit)..].iter().map(ToString::to_string).collect()
}

fn read_head(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    fs::File::open(path)?.take(max).read_to_end(&mut out)?;
    Ok(out)
}

fn read_tail(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(max)))?;
    let mut out = Vec::new();
    file.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn write_log(profile: &Path, text: &str, age: Duration) {
        let logs = profile.join("data/files/appData/logs");
        fs::create_dir_all(&logs).unwrap();
        let path = logs.join(format!("Player_{}_last.log", fs::read_dir(&logs).unwrap().count()));
        fs::write(&path, text).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - age).unwrap();
    }

    /// The lines of a join the engine dropped itself, from a live log (2026-12-04).
    pub(crate) const DROPPED_JOIN: &str = "\
[FLog::SingleSurfaceApp] Forcing finalize experience coordinator with state 1
[DFLog::NetworkClient] Client:Disconnect
[FLog::Network] Sending disconnect with reason: 1
[DFLog::RbxTransportDummyClient] Disconnected from server for reason: Player: 285 (DisconnectClientInitiated)
[FLog::DataModelBindings] onGameLoaded: placeId:0.
";

    #[test]
    fn reads_whether_this_start_loaded_a_game() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        let start = SystemTime::now() - Duration::from_secs(60);
        assert_eq!(game_load(profile, start), Load::NoLog);
        write_log(profile, "onGameLoaded: placeId:1537690962.\n", Duration::from_secs(600)); // an earlier start's
        assert_eq!(game_load(profile, start), Load::NoLog);
        write_log(profile, "onGameLoaded: placeId:0.\n! Joining game\nisDeeplinkToGame:false.\n", Duration::ZERO);
        assert_eq!(game_load(profile, start), Load::Loading); // placeId 0 is the app shell, not the game
        std::thread::sleep(Duration::from_millis(20));
        write_log(profile, DROPPED_JOIN, Duration::ZERO);
        assert_eq!(game_load(profile, start), Load::Dropped);
        std::thread::sleep(Duration::from_millis(20));
        write_log(profile, "onGameLoaded: placeId:0.\nonGameLoaded: placeId:1537690962.\n", Duration::ZERO);
        assert_eq!(game_load(profile, start), Load::Loaded);
    }

    /// The lines of a start that froze in the finalize's stop, from Jan's live log (2026-12-07).
    pub(crate) const FROZEN_START: &str = "\
[FLog::DataModelBindings] onGameLoaded: placeId:0.
[FLog::Graphics] RenderView destroyed[1]
[FLog::UgcExperienceController] UgcExperienceController: join: initialized dm 0x7f257c672218
[FLog::Output] ! Joining game 'fb75594a' place 1537690962 at 10.34.6.141
[FLog::SingleSurfaceApp] Forcing finalize experience coordinator with state 1
[FLog::UgcExperienceController] UgcExperienceController: stop: begin (blocking=true dataModel=0x7f257c672218)
[DFLog::RbxTransportStunPopProbe] burst: 26 sent, 0 failed
";

    #[test]
    fn a_start_that_froze_in_the_finalize_is_told_apart_from_one_still_loading() {
        let start = SystemTime::now() - Duration::from_secs(60);
        let load = |text: &str, age: Duration| {
            let tmp = tempfile::tempdir().unwrap();
            write_log(tmp.path(), text, age);
            game_load(tmp.path(), start)
        };
        let quiet = QUIET_FOR + Duration::from_secs(1);
        assert_eq!(load(FROZEN_START, quiet), Load::Frozen);
        assert_eq!(load(FROZEN_START, Duration::ZERO), Load::Loading); // still writing: it may yet finish
        let finished = format!("{FROZEN_START}[FLog::UgcExperienceController] ~UgcExperienceController\n");
        assert_eq!(load(&finished, quiet), Load::Loading); // a finalize that finished is an ordinary start
        assert_eq!(load("onGameLoaded: placeId:0.\n", quiet), Load::Loading); // no finalize yet
    }

    #[test]
    fn shows_the_newest_engine_log() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(game_log_tail(tmp.path(), 10), ["(the game has not written a log yet)"]);
        let logs = tmp.path().join("engine/files/appData/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("old.log"), "old\n").unwrap();
        fs::File::options()
            .write(true)
            .open(logs.join("old.log"))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        fs::write(logs.join("new.log"), "a\nb\nwaiting for place\n").unwrap();
        assert_eq!(game_log_tail(tmp.path(), 2), ["b", "waiting for place"]);
    }
}
