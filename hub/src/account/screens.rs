//! Pictures of the screen kept for later: when a macro misses something (Natro walking back and
//! not finding its hive), the picture of that moment shows whether the game was where the macro
//! expected it (then the macro read the screen wrong) or not (then it moved wrong).
//!
//! Full size and lossless (PNG), so the macro's own picture checks can be run on it again. Kept in
//! `/data/accounts/<name>/screens`, the newest `KEPT` of them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::Account;
use crate::util::blocking;

/// How many pictures an account keeps; at 1080p one is 2-4 MB.
const KEPT: usize = 12;

impl Account {
    pub fn screens_dir(&self) -> PathBuf {
        self.cfg.data.join("accounts").join(&self.name).join("screens")
    }

    /// Keep a picture of the screen now, and say why in the events with `title` and `text`.
    pub async fn keep_screen(&self, title: &str, text: &str) {
        // PNG level 1: a 1080p picture in well under a second, a little bigger than the smallest
        let Some(png) = self.grim(&["-t", "png", "-l", "1"]).await else {
            self.events.add(
                "macro.screen",
                json!({"title": title, "text": format!("{text} (no picture: the screen could not be read)")}),
            );
            return;
        };
        let (dir, name) = (
            self.screens_dir(),
            screen_name(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())),
        );
        let file = name.clone();
        match blocking(move || save(&dir, &file, &png)).await {
            Ok(()) => self.events.add("macro.screen", json!({"title": title, "text": text, "picture": name})),
            Err(e) => {
                tracing::warn!("{}: could not keep a picture of the screen: {e}", self.name);
                self.events.add("macro.screen", json!({"title": title, "text": text}));
            }
        }
    }

    /// A kept picture by its name, or `None` for a name that is not one. Blocking.
    pub fn kept_screen(&self, name: &str) -> Option<Vec<u8>> {
        is_screen_name(name).then(|| fs::read(self.screens_dir().join(name)).ok()).flatten()
    }
}

/// A picture's file name: when it was taken, in Unix milliseconds, so names sort by age.
fn screen_name(unix_ms: u128) -> String {
    format!("{unix_ms:013}.png")
}

/// Only names `screen_name` makes, so a name from a URL can never leave the folder.
fn is_screen_name(name: &str) -> bool {
    name.strip_suffix(".png").is_some_and(|stem| !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()))
}

/// The names in `names` to delete so that the newest `keep` pictures stay.
fn too_old(mut names: Vec<String>, keep: usize) -> Vec<String> {
    names.retain(|n| is_screen_name(n));
    names.sort();
    names.truncate(names.len().saturating_sub(keep));
    names
}

/// Write `png` as `dir/name` and delete the oldest beyond `KEPT`. Blocking.
fn save(dir: &Path, name: &str, png: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(name), png)?;
    let names = fs::read_dir(dir)?.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
    for old in too_old(names, KEPT) {
        let _ = fs::remove_file(dir.join(old));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_by_age_and_only_ours_are_served() {
        assert_eq!(screen_name(1_765_555_200_500), "1765555200500.png");
        assert!(screen_name(9) < screen_name(10));
        assert!(is_screen_name("1765555200500.png"));
        for bad in ["", ".png", "../x.png", "1.jpg", "12a.png", "/etc/passwd", "1.png/.."] {
            assert!(!is_screen_name(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_newest_are_kept() {
        let names = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
        let all = names(&["0000000000003.png", "0000000000001.png", "notes.txt", "0000000000002.png"]);
        assert_eq!(too_old(all.clone(), 2), names(&["0000000000001.png"]));
        assert!(too_old(all, 5).is_empty());
    }

    #[test]
    fn a_picture_is_saved_and_old_ones_go() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("screens");
        for i in 0..(KEPT as u128 + 2) {
            save(&dir, &screen_name(i), b"png").unwrap();
        }
        let mut left: Vec<String> =
            fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left.len(), KEPT);
        assert_eq!(left[0], screen_name(2));
    }
}
