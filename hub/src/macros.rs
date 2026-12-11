//! The two macros an account can run, one at a time: Fuzzy Macro (`fuzzy.rs`) and
//! Natro Macro (`natro.rs`). Each keeps its own folder under the account on /data,
//! so switching keeps both macros' settings, and resetting one leaves the other alone.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::procs::Events;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacroKind {
    #[default]
    Fuzzy,
    Natro,
}

impl MacroKind {
    pub fn parse(text: &str) -> Option<MacroKind> {
        match text {
            "fuzzy" => Some(MacroKind::Fuzzy),
            "natro" => Some(MacroKind::Natro),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MacroKind::Fuzzy => "fuzzy",
            MacroKind::Natro => "natro",
        }
    }

    /// What the dashboard calls it.
    pub fn title(self) -> &'static str {
        match self {
            MacroKind::Fuzzy => "Fuzzy Macro",
            MacroKind::Natro => "Natro Macro",
        }
    }
}

/// What a macro is doing, as both macros report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Starting,
    Running,
    Paused,
    Stopping,
    Stopped,
    Disconnected,
}

impl RunState {
    /// Running or paused: the macro is in a session that only it or the user ends.
    pub fn is_active(self) -> bool {
        matches!(self, RunState::Running | RunState::Paused)
    }
}

/// Copy a macro as the image carries it to its folder on /data, on first start and after an image update.
///
/// Both macros write next to their own code (settings, logs), and the image's /opt is read-only,
/// so each runs from a copy that keeps the `keep` paths (relative to the macro's folder) across
/// updates. The image's `.beehive-build` stamp says when the copy is out of date. Blocking.
pub fn install(src: &Path, dst: &Path, keep: &[&str], events: &Events) -> io::Result<()> {
    let stamp = fs::read_to_string(src.join(".beehive-build")).map_or_else(|_| "dev".into(), |s| s.trim().to_string());
    let marker = dst.join(".beehive-build");
    if fs::read_to_string(&marker).is_ok_and(|s| s.trim() == stamp) {
        return Ok(());
    }
    events.add("macro.install", json!({"build": stamp}));
    fs::create_dir_all(dst)?;
    for path in keep {
        if !dst.join(path).exists() && src.join(path).exists() {
            copy_tree(&src.join(path), &dst.join(path))?;
        }
    }
    let keep: Vec<PathBuf> = keep.iter().map(|p| dst.join(p)).collect();
    sync_dir(src, dst, &keep)?;
    fs::write(marker, stamp)
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let _ = fs::remove_file(&to);
            std::os::unix::fs::symlink(fs::read_link(&from)?, &to)?;
        } else if kind.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Make `dst` a copy of `src`, except the paths in `keep`, which stay as they are.
fn sync_dir(src: &Path, dst: &Path, keep: &[PathBuf]) -> io::Result<()> {
    if keep.iter().any(|k| k == dst) {
        return Ok(());
    }
    if keep.iter().any(|k| k.starts_with(dst)) {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let target = dst.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                sync_dir(&entry.path(), &target, keep)?;
            } else {
                fs::copy(entry.path(), target)?;
            }
        }
        return Ok(());
    }
    if dst.is_dir() {
        fs::remove_dir_all(dst)?;
    }
    copy_tree(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_replaces_code_and_keeps_the_users_state() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        for (path, text) in
            [("main.py", "v1"), ("src/main.py", "v1"), ("settings/profile.txt", "default"), (".beehive-build", "one")]
        {
            fs::create_dir_all(src.join(path).parent().unwrap()).unwrap();
            fs::write(src.join(path), text).unwrap();
        }
        let events = Events::default();
        install(&src, &dst, &["settings"], &events).unwrap();
        assert_eq!(fs::read_to_string(dst.join("src/main.py")).unwrap(), "v1");
        fs::write(dst.join("settings/profile.txt"), "mine").unwrap();
        fs::write(dst.join("src/old.py"), "stale").unwrap();
        fs::write(src.join("src/main.py"), "v2").unwrap();
        fs::write(src.join(".beehive-build"), "two").unwrap();
        install(&src, &dst, &["settings"], &events).unwrap();
        assert_eq!(fs::read_to_string(dst.join("src/main.py")).unwrap(), "v2");
        assert!(!dst.join("src/old.py").exists());
        assert_eq!(fs::read_to_string(dst.join("settings/profile.txt")).unwrap(), "mine");
        assert_eq!(events.kinds(), ["macro.install", "macro.install"]);
    }

    #[test]
    fn macro_names_round_trip() {
        for kind in [MacroKind::Fuzzy, MacroKind::Natro] {
            assert_eq!(MacroKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(MacroKind::parse("revolution"), None);
    }
}
