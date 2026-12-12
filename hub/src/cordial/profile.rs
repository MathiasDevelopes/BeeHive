//! The files Cordial keeps in a profile (cordial-shell/src/profile.rs, secrets.rs): the session,
//! the pinned build, FastFlags and Cordial's own settings, and the builds in the store.

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::{Map, Value, json};

use crate::events::Events;
use crate::util::{pattern, write_atomic};

// Files Cordial keeps in a profile directory (cordial-shell/src/profile.rs, secrets.rs).
/// A profile pinned to one build.
pub const PIN_FILE: &str = "roblox-version";
/// The build the profile last started.
pub const LAST_BUILD_FILE: &str = "last-roblox-version";
/// The 0600 session jar with `CORDIAL_SECRET_STORE=file`.
pub const COOKIES_FILE: &str = "cookies";
/// The engine's cache of Roblox's client settings (its flags), in the profile's engine data.
pub const FLAG_CACHE: &str = "data/cache/cache/flag_cache.dat";
/// BeeHive's copy of the last flag cache the engine wrote (`keep_flag_cache`).
pub const FLAG_CACHE_COPY: &str = "beehive-flag-cache.dat";

static VERSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]{1,4}(\.[0-9]{1,9}){2,3}$"));

pub fn is_version(text: &str) -> bool {
    VERSION.is_match(text)
}

/// A saved Roblox session in the profile (the file store Cordial uses in a container).
pub fn signed_in(profile_dir: &Path) -> bool {
    fs::read(profile_dir.join(COOKIES_FILE))
        .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(".ROBLOSECURITY"))
}

pub fn read_version(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    is_version(text).then(|| text.to_owned())
}

/// Pin a profile to one Roblox build (Cordial's own rollback), or clear the pin with `None`.
pub fn set_pin(profile_dir: &Path, version: Option<&str>) -> Result<(), String> {
    let path = profile_dir.join(PIN_FILE);
    let Some(version) = version else {
        let _ = fs::remove_file(path);
        return Ok(());
    };
    if !is_version(version) {
        return Err(format!("{version:?} is not a Roblox version"));
    }
    fs::create_dir_all(profile_dir).and_then(|()| fs::write(path, version)).map_err(|e| e.to_string())
}

/// Versions in the shared build store, oldest first (by number, not text).
pub fn builds(store: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(store) else { return Vec::new() };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_version(name))
        .collect();
    found.sort_by_key(|v| v.split('.').map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>());
    found
}

/// Merge the managed FastFlag profile into the profile's flags.json; the user's own keys survive.
pub fn apply_flags(
    profile_dir: &Path,
    flag_profiles: &Path,
    graphics_profile: &str,
    events: &Events,
) -> std::io::Result<()> {
    fs::create_dir_all(profile_dir)?;
    let path = profile_dir.join("flags.json");
    let mut current = match fs::read_to_string(&path) {
        Ok(text) if text.trim().is_empty() => Map::new(),
        Ok(text) => {
            if let Ok(map) = serde_json::from_str::<Map<String, Value>>(&text) {
                map
            } else {
                events.add("flags.unreadable", json!({"path": path.display().to_string()}));
                return Ok(());
            }
        }
        Err(_) => Map::new(),
    };
    let state_path = profile_dir.join(".beehive-managed-flags.json");
    let previous: Vec<String> =
        fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    for key in &previous {
        current.remove(key);
    }
    let managed: Map<String, Value> = fs::read_to_string(flag_profiles.join(format!("flags.{graphics_profile}.json")))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut keys: Vec<&String> = managed.keys().collect();
    keys.sort();
    let state = serde_json::to_vec(&keys)?;
    current.extend(managed);
    // serde_json's Map is sorted by key, like the Python hub's sort_keys
    write_atomic(&path, &serde_json::to_vec_pretty(&current)?)?;
    fs::write(state_path, state)
}

/// What `keep_flag_cache` did before a start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagCache {
    /// The engine's cache was there; BeeHive kept a copy of it.
    Kept,
    /// The engine had burned its cache; BeeHive put its copy back.
    Restored,
    /// Neither the engine nor BeeHive has one yet.
    None,
}

/// Before every start: make sure the engine finds a flag cache.
///
/// The engine reads its flag cache once and deletes it ("Read and burned flag cache file"), and
/// writes a new one only once a game has played for a while. A start that finds none waits for
/// Cordial to hand it the flags, and on that path its own app shell is restarted a second into the
/// start: when the join link has already started a join by then, that restart tears the join down
/// and the engine freezes in it (Cordial issue 92; `engine_log::Load::Frozen`). Jan's log,
/// 2026-12-12: two starts without a cache froze, the one with a cache loaded in 4 s. The macro
/// closes and opens the game often, well before a new cache is written, so most of its starts
/// found none. A start that finds a cache loads its flags at once and takes the join link from
/// its first screen. A cache the engine no longer takes costs nothing: it fetches the flags as
/// it would without one.
pub fn keep_flag_cache(profile_dir: &Path) -> std::io::Result<FlagCache> {
    let cache = profile_dir.join(FLAG_CACHE);
    let copy = profile_dir.join(FLAG_CACHE_COPY);
    if let Ok(bytes) = fs::read(&cache) {
        write_atomic(&copy, &bytes)?;
        return Ok(FlagCache::Kept);
    }
    let Ok(bytes) = fs::read(&copy) else { return Ok(FlagCache::None) };
    fs::create_dir_all(cache.parent().unwrap_or(profile_dir))?;
    write_atomic(&cache, &bytes)?;
    Ok(FlagCache::Restored)
}

/// Hide Cordial's title bar in its own settings file.
///
/// `CORDIAL_TITLE_BAR=hidden` only sets the start: Cordial's launcher then pushes
/// shell.json's choice into the running game, and its default puts a 46 px bar
/// back over the game, so the game no longer fills the desktop the macro reads.
pub fn apply_shell_settings(config_dir: &Path) -> std::io::Result<()> {
    let path = config_dir.join("cordial/shell.json");
    fs::create_dir_all(config_dir.join("cordial"))?;
    let mut current: Map<String, Value> =
        fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if current.get("title_bar").and_then(Value::as_str) == Some("hidden") {
        return Ok(());
    }
    current.insert("title_bar".into(), "hidden".into());
    write_atomic(&path, &serde_json::to_vec_pretty(&current)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_merge_keeps_user_flags_and_replaces_managed_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let flags = tmp.path();
        fs::write(flags.join("flags.lean.json"), r#"{"FIntDebugForceMSAASamples": 0}"#).unwrap();
        fs::write(flags.join("flags.aggressive.json"), r#"{"DFFlagDebugPauseVoxelizer": true}"#).unwrap();
        let profile = flags.join("profile");
        fs::create_dir(&profile).unwrap();
        fs::write(profile.join("flags.json"), r#"{"MyOwnFlag": true}"#).unwrap();
        let read = || serde_json::from_str::<Value>(&fs::read_to_string(profile.join("flags.json")).unwrap()).unwrap();
        apply_flags(&profile, flags, "lean", &Events::default()).unwrap();
        assert_eq!(read(), json!({"MyOwnFlag": true, "FIntDebugForceMSAASamples": 0}));
        apply_flags(&profile, flags, "aggressive", &Events::default()).unwrap(); // the old managed keys go
        assert_eq!(read(), json!({"MyOwnFlag": true, "DFFlagDebugPauseVoxelizer": true}));
    }

    #[test]
    fn the_flag_cache_the_engine_burns_is_put_back_before_the_next_start() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        assert_eq!(keep_flag_cache(profile).unwrap(), FlagCache::None);
        fs::create_dir_all(profile.join("data/cache/cache")).unwrap();
        fs::write(profile.join(FLAG_CACHE), b"flags v1").unwrap();
        assert_eq!(keep_flag_cache(profile).unwrap(), FlagCache::Kept);
        fs::remove_file(profile.join(FLAG_CACHE)).unwrap(); // the engine read and burned it
        assert_eq!(keep_flag_cache(profile).unwrap(), FlagCache::Restored);
        assert_eq!(fs::read(profile.join(FLAG_CACHE)).unwrap(), b"flags v1");
        fs::write(profile.join(FLAG_CACHE), b"flags v2").unwrap(); // a newer one replaces the copy
        assert_eq!(keep_flag_cache(profile).unwrap(), FlagCache::Kept);
        fs::remove_file(profile.join(FLAG_CACHE)).unwrap();
        keep_flag_cache(profile).unwrap();
        assert_eq!(fs::read(profile.join(FLAG_CACHE)).unwrap(), b"flags v2");
    }

    #[test]
    fn signed_in_means_a_saved_roblox_session() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        assert!(!signed_in(profile));
        fs::write(profile.join("cookies"), "roblox.com\tRBXEventTrackerV2=1\n").unwrap();
        assert!(!signed_in(profile));
        fs::write(profile.join("cookies"), "roblox.com\t.ROBLOSECURITY=xyz\n").unwrap();
        assert!(signed_in(profile));
    }

    #[test]
    fn pins_are_versions_only() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        set_pin(profile, Some("2.748.0.1234")).unwrap();
        assert_eq!(read_version(&profile.join(PIN_FILE)).as_deref(), Some("2.748.0.1234"));
        assert!(set_pin(profile, Some("../../etc")).is_err());
        set_pin(profile, None).unwrap();
        assert_eq!(read_version(&profile.join(PIN_FILE)), None);
    }

    #[test]
    fn builds_sort_by_version_not_text() {
        let tmp = tempfile::tempdir().unwrap();
        for v in ["2.748.0.9", "2.748.0.10", "2.701.1.5", ".fetching", "junk"] {
            fs::create_dir(tmp.path().join(v)).unwrap();
        }
        assert_eq!(builds(tmp.path()), ["2.701.1.5", "2.748.0.9", "2.748.0.10"]);
    }

    #[test]
    fn title_bar_is_hidden_in_cordials_own_settings_and_the_rest_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cordial/shell.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"title_bar": "default", "theme": "dark"}"#).unwrap();
        apply_shell_settings(tmp.path()).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, json!({"title_bar": "hidden", "theme": "dark"}));
    }
}
