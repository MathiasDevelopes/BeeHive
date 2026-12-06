//! Natro patterns and paths the user uploads in the dashboard, shared by every Natro account.
//!
//! They live on /data/natro/{patterns,paths} and are copied into an account's Natro each time it
//! starts, beside (or, for the same name, over) the ones Natro ships with. A pattern is a new
//! movement any field can use; a path replaces one of Natro's own walks (`gtf-pinetree.ahk`).
//! Both are AutoHotkey code that Natro runs, so the dashboard says so where they are uploaded.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The largest file we take. Natro's own biggest pattern is about 6 KB.
const MAX_SIZE: usize = 256 * 1024;

/// patterns | paths: the folder name in Natro and in the library.
pub fn kind(kind: &str) -> Option<&'static str> {
    match kind {
        "patterns" => Some("patterns"),
        "paths" => Some("paths"),
        _ => None,
    }
}

/// What the dashboard lists: the uploaded files of each kind, and what Natro ships with.
pub fn list(library: &Path, image_app: &Path) -> Value {
    json!({
        "patterns": names(&library.join("patterns")),
        "paths": names(&library.join("paths")),
        "builtin": {
            "patterns": names(&image_app.join("patterns")),
            "paths": names(&image_app.join("paths")),
        },
    })
}

/// Check and save one upload. `name` is the file's name as the user picked it.
pub fn add(library: &Path, image_app: &Path, kind: &str, name: &str, text: &str) -> Result<String, String> {
    let stem = name.strip_suffix(".ahk").or_else(|| name.strip_suffix(".AHK")).unwrap_or(name);
    let stem = match kind {
        "patterns" => {
            let ok = (1..=40).contains(&stem.len())
                && stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
                && !stem.starts_with([' ', '-']);
            if !ok {
                return Err(
                    "Name the pattern with letters, digits, spaces, - or _ (up to 40), as Natro shows it.".into()
                );
            }
            stem.to_string()
        }
        _ => {
            // Natro reads its paths by fixed names; a path replaces one of them
            let own = names(&image_app.join("paths"));
            match own.into_iter().find(|n| n.eq_ignore_ascii_case(stem)) {
                Some(own) => own,
                None => {
                    return Err(format!(
                        "Natro has no path called {stem}. A path replaces one of Natro's own, such as gtf-pinetree.ahk."
                    ));
                }
            }
        }
    };
    if text.len() > MAX_SIZE {
        return Err("That file is too big for a Natro pattern or path.".into());
    }
    if text.trim().is_empty() || text.contains('\0') {
        return Err("That file is empty or not text.".into());
    }
    // what Natro itself refuses: files written for its old pattern and path format
    if text.to_ascii_lowercase().contains(&format!("{kind}[")) {
        return Err("This file is written for an older Natro version. Ask its author for an updated one.".into());
    }
    let dir = library.join(kind);
    fs::create_dir_all(&dir).map_err(|e| format!("Could not save the file: {e}"))?;
    // one file per name: Natro matches names without case
    for old in names(&dir).iter().filter(|n| n.eq_ignore_ascii_case(&stem)) {
        let _ = fs::remove_file(dir.join(format!("{old}.ahk")));
    }
    let tmp = dir.join(".upload.tmp");
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, dir.join(format!("{stem}.ahk"))))
        .map_err(|e| format!("Could not save the file: {e}"))?;
    Ok(stem)
}

/// Remove one upload; Natro's own file of that name comes back at the next start.
pub fn remove(library: &Path, kind: &str, name: &str) -> Result<(), String> {
    let dir = library.join(kind);
    let Some(found) = names(&dir).into_iter().find(|n| n == name) else {
        return Err("There is no such file.".into());
    };
    fs::remove_file(dir.join(format!("{found}.ahk"))).map_err(|e| format!("Could not remove the file: {e}"))
}

/// Put the uploads into an account's copy of Natro (just made from the image), and have Natro
/// trust every pattern there: they are its own, or ones the user uploaded on purpose. Natro asks
/// about new patterns in a dialog, and nobody can answer one in BeeHive.
pub fn apply(library: &Path, app: &Path) -> io::Result<()> {
    for kind in ["patterns", "paths"] {
        let dir = library.join(kind);
        for name in names(&dir) {
            let file = format!("{name}.ahk");
            fs::copy(dir.join(&file), app.join(kind).join(&file))?;
        }
    }
    // Natro hashes every installed pattern as trusted when this file is missing
    match fs::remove_file(app.join("settings/imported/patternHashes.ahk")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The `.ahk` files in `dir`, by name without the extension, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter_map(|path: PathBuf| path.file_name()?.to_str()?.strip_suffix(".ahk").map(str::to_string))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}
