//! Join links: the forms Roblox and the web write them in, checked and turned into the one Cordial opens.

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex_lite::Regex;

use crate::util::pattern;

const PLACE: &str = r"(?P<place>[1-9][0-9]{0,15})";
const REST: &str = r"(?P<rest>(&[A-Za-z]+=[A-Za-z0-9_.\-]{1,128}){0,3})";
const ALLOWED_PARAMS: [&str; 3] = ["gameInstanceId", "linkCode", "accessCode"];

static LINK_PATTERNS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        pattern(&format!(r"^roblox://place[Ii][Dd]={PLACE}{REST}$")),
        pattern(&format!(r"^roblox://experiences/start\?place[Ii]d={PLACE}{REST}$")),
    ]
});
static SHARE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^roblox://navigation/share_links\?code=[A-Za-z0-9_\-]{1,128}&type=(Server|ExperienceInvite|ExperienceDetails)$",
    )
});
// What people copy from roblox.com: a game page, maybe with a private server's link code, or a share link.
static WEB_GAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"^https://(www\.)?roblox\.com/games/{PLACE}(/[A-Za-z0-9_\-]{{0,100}})?/?(\?privateServerLinkCode=(?P<code>[A-Za-z0-9_\-]{{1,128}}))?$"
    ))
});
static WEB_SHARE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^https://(www\.)?roblox\.com/share\?code=(?P<code>[A-Za-z0-9_\-]{1,128})&type=(?P<type>Server|ExperienceInvite|ExperienceDetails)$",
    )
});

/// A join link in the one shape the Android engine was measured to act on
/// (Cordial's deeplink.rs): `roblox://experiences/start?placeId=N[&...]`, with its place
/// (none for share links). Anything else is refused: this is an allowlist.
pub fn normalize_join_link(link: &str) -> Result<(String, Option<u64>), String> {
    let link = link.trim();
    if let Some(m) = WEB_GAME.captures(link) {
        let place = &m["place"];
        let mut out = format!("roblox://experiences/start?placeId={place}");
        if let Some(code) = m.name("code") {
            let _ = write!(out, "&linkCode={}", code.as_str());
        }
        return Ok((out, place.parse().ok()));
    }
    let shared;
    let link = match WEB_SHARE.captures(link) {
        Some(m) => {
            shared = format!("roblox://navigation/share_links?code={}&type={}", &m["code"], &m["type"]);
            shared.as_str()
        }
        None => link,
    };
    if SHARE.is_match(link) {
        return Ok((link.to_owned(), None));
    }
    for pattern in LINK_PATTERNS.iter() {
        let Some(m) = pattern.captures(link) else { continue };
        let place = &m["place"];
        let mut out = format!("roblox://experiences/start?placeId={place}");
        // the pattern already limits keys to letters and values to [A-Za-z0-9_.-]: nothing to decode
        for pair in m["rest"].split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            // Natro writes linkcode: keys are matched without case and passed on in the engine's spelling
            let Some(key) = ALLOWED_PARAMS.iter().find(|k| k.eq_ignore_ascii_case(key)) else {
                return Err("join link has parameters beehive does not pass on".into());
            };
            let _ = write!(out, "&{key}={value}");
        }
        return Ok((out, place.parse().ok()));
    }
    Err("not a Roblox join link beehive accepts".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_place_link_becomes_android_form() {
        assert_eq!(
            normalize_join_link("roblox://placeID=1537690962"),
            Ok(("roblox://experiences/start?placeId=1537690962".into(), Some(1_537_690_962)))
        );
    }

    #[test]
    fn server_and_private_links_keep_their_server() {
        let (link, _) = normalize_join_link("roblox://placeID=1537690962&gameInstanceId=3f1c-ab_12").unwrap();
        assert_eq!(link, "roblox://experiences/start?placeId=1537690962&gameInstanceId=3f1c-ab_12");
        let (link, _) = normalize_join_link("roblox://placeID=1537690962&linkCode=12345678901234").unwrap();
        assert!(link.contains("linkCode=12345678901234"));
        // Natro's private server link
        let (link, _) = normalize_join_link("roblox://placeID=1537690962&linkcode=12345678901234").unwrap();
        assert_eq!(link, "roblox://experiences/start?placeId=1537690962&linkCode=12345678901234");
    }

    #[test]
    fn web_links_become_android_form() {
        let link = "https://www.roblox.com/games/1537690962/Bee-Swarm-Simulator?privateServerLinkCode=abc123";
        assert_eq!(
            normalize_join_link(link).unwrap().0,
            "roblox://experiences/start?placeId=1537690962&linkCode=abc123"
        );
        let share = normalize_join_link("https://www.roblox.com/share?code=abc&type=Server").unwrap();
        assert_eq!(share, ("roblox://navigation/share_links?code=abc&type=Server".into(), None));
    }

    #[test]
    fn share_links_pass_through() {
        let link = "roblox://navigation/share_links?code=abcDEF123&type=Server";
        assert_eq!(normalize_join_link(link), Ok((link.to_owned(), None)));
    }

    #[test]
    fn refuses_anything_else() {
        for bad in [
            "https://evil.example/",
            "roblox://placeID=0",
            "roblox://placeID=1&foo=bar",
            "roblox://placeID=1;rm -rf /",
            "roblox://placeID=1&gameInstanceId=a b",
            "",
            "roblox-player:1+launchmode:play",
            "roblox://experiences/start?placeId=1&x=%00",
            "roblox://placeID=1\nrm",
        ] {
            assert!(normalize_join_link(bad).is_err(), "{bad:?}");
        }
    }
}
