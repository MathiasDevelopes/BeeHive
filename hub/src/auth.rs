//! One admin password, set in the browser on first start.
//!
//! Until a password exists, the hub prints a one-time setup code to its log
//! (`docker logs beehive`). Whoever can read the log can set the password; the
//! code stops working once a password is set. The password is stored as an
//! argon2id hash in /data/hub/admin.hash. Sessions live in memory: a restart
//! signs everyone out.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};

use crate::util::{lock, random_hex, same_secret};

pub const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);
pub const MIN_PASSWORD: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(600);
const MAX_FAILURES: usize = 8;

#[derive(Debug, PartialEq, Eq)]
pub enum SetupError {
    /// The code is wrong, or a password is already set.
    Refused(String),
    /// The password itself won't do.
    Invalid(String),
}

pub struct Auth {
    hash_file: PathBuf,
    setup_code: Mutex<Option<String>>,
    sessions: Mutex<HashMap<String, Instant>>,
    failures: Mutex<HashMap<String, Vec<Instant>>>,
}

/// argon2id with argon2-cffi's defaults (64 MiB, 3 passes, 4 lanes), so hashes from the Python hub still verify
/// and new ones cost the same.
fn hasher() -> Argon2<'static> {
    let params = Params::new(65536, 3, 4, Some(32)).expect("valid argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

impl Auth {
    pub fn new(hash_file: PathBuf) -> Auth {
        let setup_code = (!hash_file.exists()).then(|| {
            let code = [random_hex(2), random_hex(2), random_hex(2)].join("-");
            tracing::warn!(
                "\n\n  BeeHive setup code: {code}\n  Open the dashboard and enter it to choose a password.\n"
            );
            code
        });
        Auth { hash_file, setup_code: Mutex::new(setup_code), sessions: Mutex::default(), failures: Mutex::default() }
    }

    pub fn password_set(&self) -> bool {
        self.hash_file.exists()
    }

    #[cfg(test)]
    pub fn setup_code(&self) -> Option<String> {
        lock(&self.setup_code).clone()
    }

    /// Blocking (hashes the password): call it through `util::blocking`.
    pub fn set_password(&self, code: &str, password: &str) -> Result<(), SetupError> {
        let mut setup_code = lock(&self.setup_code);
        let expected = match setup_code.as_deref() {
            Some(expected) if !self.password_set() => expected,
            _ => return Err(SetupError::Refused("A password is already set.".into())),
        };
        if !same_secret(&code.trim().to_lowercase(), expected) {
            return Err(SetupError::Refused("That setup code is not right. It is in the BeeHive log.".into()));
        }
        if password.chars().count() < MIN_PASSWORD {
            return Err(SetupError::Invalid(format!("Use at least {MIN_PASSWORD} characters.")));
        }
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(|e| SetupError::Invalid(format!("Could not store the password: {e}")))?;
        let salt = SaltString::encode_b64(&salt).map_err(|e| SetupError::Invalid(e.to_string()))?;
        let hash = hasher()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| SetupError::Invalid(format!("Could not store the password: {e}")))?
            .to_string();
        self.write_hash(&hash).map_err(|e| SetupError::Invalid(format!("Could not store the password: {e}")))?;
        *setup_code = None;
        Ok(())
    }

    fn write_hash(&self, hash: &str) -> std::io::Result<()> {
        if let Some(dir) = self.hash_file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.hash_file.with_extension("tmp");
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        file.write_all(hash.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, &self.hash_file)
    }

    /// Blocking (verifies a hash): call it through `util::blocking`.
    pub fn check_password(&self, password: &str) -> bool {
        let Ok(stored) = fs::read_to_string(&self.hash_file) else { return false };
        let Ok(hash) = PasswordHash::new(stored.trim()) else { return false };
        // the parameters come from the stored hash, so older hashes verify too
        Argon2::default().verify_password(password.as_bytes(), &hash).is_ok()
    }

    pub fn new_session(&self) -> String {
        let token = random_hex(32);
        lock(&self.sessions).insert(token.clone(), Instant::now() + SESSION_TTL);
        token
    }

    pub fn valid(&self, token: Option<&str>) -> bool {
        let Some(token) = token else { return false };
        let mut sessions = lock(&self.sessions);
        match sessions.get(token) {
            Some(expiry) if *expiry > Instant::now() => true,
            Some(_) => {
                sessions.remove(token);
                false
            }
            None => false,
        }
    }

    pub fn end(&self, token: Option<&str>) {
        if let Some(token) = token {
            lock(&self.sessions).remove(token);
        }
    }

    pub fn throttled(&self, address: &str) -> bool {
        let mut failures = lock(&self.failures);
        let Some(times) = failures.get_mut(address) else { return false };
        times.retain(|t| t.elapsed() < FAILURE_WINDOW);
        if times.is_empty() {
            failures.remove(address);
            return false;
        }
        times.len() >= MAX_FAILURES
    }

    pub fn failed(&self, address: &str) {
        lock(&self.failures).entry(address.to_string()).or_default().push(Instant::now());
    }

    pub fn succeeded(&self, address: &str) {
        lock(&self.failures).remove(address);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn setup_code_sets_the_password_once() {
        let tmp = tempfile::tempdir().unwrap();
        let hash_file = tmp.path().join("hub/admin.hash");
        let auth = Auth::new(hash_file.clone());
        assert!(!auth.password_set());
        let code = auth.setup_code().unwrap();
        assert!(matches!(auth.set_password("wrong", "long enough password"), Err(SetupError::Refused(_))));
        assert!(matches!(auth.set_password(&code, "short"), Err(SetupError::Invalid(_))));
        auth.set_password(&code.to_uppercase(), "long enough password").unwrap();
        assert!(auth.check_password("long enough password"));
        assert!(!auth.check_password("other"));
        let mode = fs::metadata(&hash_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(matches!(auth.set_password("anything", "another long password"), Err(SetupError::Refused(_))));
        assert_eq!(Auth::new(hash_file).setup_code(), None); // no code once a password exists
    }

    #[test]
    fn a_hash_from_the_python_hub_still_verifies() {
        // argon2-cffi 23.1 PasswordHasher().hash("long enough password")
        let tmp = tempfile::tempdir().unwrap();
        let hash_file = tmp.path().join("admin.hash");
        fs::write(&hash_file, PYTHON_HASH).unwrap();
        let auth = Auth::new(hash_file);
        assert!(auth.check_password("long enough password"));
        assert!(!auth.check_password("long enough passwore"));
    }

    const PYTHON_HASH: &str = include_str!("../testdata/python-argon2.hash");

    #[test]
    fn sessions_and_lockout() {
        let tmp = tempfile::tempdir().unwrap();
        let auth = Auth::new(tmp.path().join("admin.hash"));
        let token = auth.new_session();
        assert!(auth.valid(Some(&token)));
        assert!(!auth.valid(Some("nope")));
        assert!(!auth.valid(None));
        auth.end(Some(&token));
        assert!(!auth.valid(Some(&token)));
        for _ in 0..MAX_FAILURES {
            assert!(!auth.throttled("1.2.3.4"));
            auth.failed("1.2.3.4");
        }
        assert!(auth.throttled("1.2.3.4"));
        assert!(!auth.throttled("5.6.7.8"));
        auth.succeeded("1.2.3.4");
        assert!(!auth.throttled("1.2.3.4"));
    }
}
