//! The hub: every account, the shared Roblox build, and one live snapshot of it all.
//!
//! Accounts are kept in /data/hub/accounts.json. The snapshot is built only while
//! someone has the dashboard open, and pushed to every open tab over
//! Server-Sent Events, so ten tabs cost what one does.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use regex_lite::Regex;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;

use crate::account::{Account, Record};
use crate::config::Config;
use crate::events::Events;
use crate::honey::Reader;
use crate::macros::MacroKind;
use crate::release::Release;
use crate::roblox::Builds;
use crate::stats::Stats;
use crate::util::{blocking, lock, pattern, unix_now, unix_secs, write_atomic};

pub const MAX_ACCOUNTS: u16 = 16;
const SNAPSHOT_EVERY: Duration = Duration::from_secs(2);
/// Every account is sampled for its statistics once a minute, on the minute (`history.rs`).
const SAMPLE_EVERY: u64 = 60;

static NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[a-z0-9][a-z0-9-]{0,23}$"));

/// The newest snapshot, shared by every open tab.
pub type Snapshot = Option<Arc<Value>>;

pub struct Hub {
    pub cfg: Arc<Config>,
    pub events: Arc<Events>,
    pub stats: Stats,
    pub builds: Arc<Builds>,
    /// Whether a newer BeeHive image is published.
    pub release: Arc<Release>,
    /// Reads the honey off every account's game, for the statistics.
    pub reader: Reader,
    /// In the order they were added, which is the order they are saved and shown in.
    accounts: Mutex<Vec<Arc<Account>>>,
    snapshots: watch::Sender<Snapshot>,
    /// The snapshot loop is running.
    publishing: AtomicBool,
    /// The hub's own loops (Roblox builds, release check, statistics, snapshots), stopped by `shutdown`.
    tasks: Mutex<Vec<AbortHandle>>,
    wake: Notify,
    me: Weak<Hub>,
}

impl Hub {
    pub fn new(cfg: Arc<Config>) -> Arc<Hub> {
        Arc::new_cyclic(|me: &Weak<Hub>| {
            let events = Arc::new(Events::default());
            let pinned = Weak::clone(me);
            let poke = Weak::clone(me);
            let builds = Builds::new(
                Arc::clone(&cfg),
                Arc::clone(&events),
                Box::new(move || pinned.upgrade().map_or_default(|hub| hub.pinned_versions())),
                Box::new(move |_version| {
                    if let Some(hub) = poke.upgrade() {
                        hub.accounts().iter().for_each(|a| a.poke());
                    }
                }),
            );
            Hub {
                reader: Reader::new(&cfg, Arc::clone(&events)),
                release: Release::new(Arc::clone(&cfg)),
                cfg,
                events,
                stats: Stats::default(),
                builds,
                accounts: Mutex::default(),
                snapshots: watch::channel(None).0,
                publishing: AtomicBool::new(false),
                tasks: Mutex::default(),
                wake: Notify::new(),
                me: Weak::clone(me),
            }
        })
    }

    /// Every account, in the order they were added.
    pub fn accounts(&self) -> Vec<Arc<Account>> {
        lock(&self.accounts).clone()
    }

    pub fn account(&self, name: &str) -> Option<Arc<Account>> {
        lock(&self.accounts).iter().find(|a| a.name == name).cloned()
    }

    // ---- accounts file ----

    fn accounts_file(&self) -> std::path::PathBuf {
        self.cfg.hub_dir().join("accounts.json")
    }

    fn load_records(&self) -> Vec<Record> {
        let Ok(text) = fs::read_to_string(self.accounts_file()) else { return Vec::new() };
        let Ok(Value::Array(items)) = serde_json::from_str(&text) else { return Vec::new() };
        items
            .into_iter()
            .filter_map(|item| serde_json::from_value::<Record>(item).ok())
            .filter(|r| NAME.is_match(&r.name) && r.slot < MAX_ACCOUNTS)
            .collect()
    }

    pub fn save(&self) {
        let records: Vec<Record> = self.accounts().iter().map(|a| a.record()).collect();
        let result = fs::create_dir_all(self.cfg.hub_dir()).and_then(|()| {
            let text = serde_json::to_vec_pretty(&records)?;
            write_atomic(&self.accounts_file(), &text)
        });
        if let Err(e) = result {
            tracing::error!("cannot save the accounts: {e}");
        }
    }

    fn new_account(&self, record: Record) -> Arc<Account> {
        let me = Weak::clone(&self.me);
        let on_change = Box::new(move || {
            if let Some(hub) = me.upgrade() {
                hub.save();
            }
        });
        Account::new(Arc::clone(&self.cfg), record, Arc::clone(&self.builds), on_change)
    }

    fn insert(&self, account: Arc<Account>) {
        lock(&self.accounts).push(account);
    }

    // ---- lifecycle ----

    pub async fn start(&self) -> std::io::Result<()> {
        fs::DirBuilder::new().recursive(true).create(&self.cfg.run)?;
        fs::set_permissions(&self.cfg.run, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        for sub in ["hub", "home", "xdg/data", "xdg/config", "xdg/state", "xdg/cache", "accounts"] {
            fs::create_dir_all(self.cfg.data.join(sub))?;
        }
        let image_changed = self.note_cordial_version();
        for record in self.load_records() {
            let account = self.new_account(record);
            if image_changed {
                account.clear_auto_pin();
            }
            account.history.load(unix_secs()).await;
            self.insert(Arc::clone(&account));
            account.start();
        }
        self.save();
        let mut tasks = vec![self.builds.start()];
        tasks.extend(self.release.start());
        if let Some(hub) = self.me.upgrade() {
            tasks.push(tokio::spawn(async move { hub.keep_statistics().await }).abort_handle());
        }
        lock(&self.tasks).extend(tasks);
        Ok(())
    }

    // ---- statistics ----

    /// Sample every account once a minute, on the minute, for as long as the hub runs.
    async fn keep_statistics(&self) {
        loop {
            let next = (unix_secs() / SAMPLE_EVERY + 1) * SAMPLE_EVERY;
            tokio::time::sleep(Duration::from_secs_f64(next as f64 - unix_now())).await;
            self.sample_all(next).await;
        }
    }

    /// One sample of every account. The honey is read where the game shows it; the reader stops
    /// when no account plays.
    pub async fn sample_all(&self, t: u64) {
        let mut read_any = false;
        for account in self.accounts() {
            let honey = if account.honey_visible() {
                read_any = true;
                self.reader.honey(&account.capture_socket, self.cfg.width).await
            } else {
                None
            };
            let sample = account.sample(t, honey).await;
            account.history.record(sample).await;
        }
        if !read_any {
            self.reader.stop().await;
        }
    }

    /// True when this image carries another Cordial than the last start did.
    fn note_cordial_version(&self) -> bool {
        let path = self.cfg.hub_dir().join("cordial-version");
        let before = fs::read_to_string(&path).ok().map(|s| s.trim().to_owned());
        if let Err(e) = fs::write(&path, &self.cfg.cordial_version) {
            tracing::warn!("cannot write {}: {e}", path.display());
        }
        before.is_some_and(|b| b != self.cfg.cordial_version)
    }

    pub async fn shutdown(&self) {
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
        self.reader.stop().await;
        let stops = self.accounts().into_iter().map(|a| tokio::spawn(async move { a.shutdown().await }));
        for stop in stops.collect::<Vec<_>>() {
            let _ = stop.await;
        }
    }

    fn pinned_versions(&self) -> Vec<String> {
        self.accounts().iter().filter_map(|a| a.pinned()).collect()
    }

    // ---- commands ----

    /// Add an account and start it. The error is said to the user as it is.
    pub fn add_account(&self, name: &str) -> Result<Arc<Account>, String> {
        let account = self.add_record(name)?;
        account.start();
        self.events.add("account.added", json!({"account": account.name}));
        self.poke();
        Ok(account)
    }

    /// Check the name, take a free slot, save. The account is not started.
    pub(crate) fn add_record(&self, name: &str) -> Result<Arc<Account>, String> {
        let name = name.trim().to_lowercase();
        if !NAME.is_match(&name) {
            return Err("Use 1-24 lowercase letters, digits or dashes, starting with a letter or digit.".into());
        }
        let account = {
            let accounts = lock(&self.accounts);
            if accounts.iter().any(|a| a.name == name) {
                return Err(format!("There is already an account called {name}."));
            }
            if accounts.len() >= usize::from(MAX_ACCOUNTS) {
                return Err(format!("BeeHive runs at most {MAX_ACCOUNTS} accounts."));
            }
            let slot = (0..MAX_ACCOUNTS).find(|i| accounts.iter().all(|a| a.slot != *i)).expect("a free slot");
            drop(accounts);
            self.new_account(Record {
                name,
                slot,
                enabled: true,
                macro_on: false,
                auto_pinned: false,
                macro_kind: MacroKind::Fuzzy,
            })
        };
        self.insert(Arc::clone(&account));
        self.save();
        Ok(account)
    }

    /// Stop the account and delete everything BeeHive kept for it, its Roblox session included.
    pub async fn remove_account(&self, name: &str) {
        let account = {
            let mut accounts = lock(&self.accounts);
            let Some(at) = accounts.iter().position(|a| a.name == name) else { return };
            accounts.remove(at)
        };
        self.save();
        account.shutdown().await;
        for path in [self.cfg.data.join("accounts").join(name), self.cfg.profile_dir(&account.profile)] {
            if let Err(e) = blocking(move || fs::remove_dir_all(&path)).await
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("removing {name}: {e}");
            }
        }
        self.events.add("account.removed", json!({"account": name}));
        self.poke();
    }

    // ---- live snapshot ----

    pub fn snapshot(&self) -> Arc<Value> {
        let accounts: Vec<Value> = self.accounts().iter().map(|a| a.status(&self.stats)).collect();
        let snapshot = Arc::new(json!({
            "ok": true,
            "time": unix_now(),
            "accounts": accounts,
            "roblox": self.builds.snapshot(),
            "beehive": self.release.snapshot(),
            "resources": self.stats.container(),
        }));
        self.snapshots.send_replace(Some(Arc::clone(&snapshot)));
        snapshot
    }

    /// The last snapshot, if it is recent enough to show.
    pub fn fresh(&self) -> Option<Arc<Value>> {
        let latest = self.snapshots.borrow().clone()?;
        is_fresh(&latest).then_some(latest)
    }

    /// Live snapshots for one tab. The first subscriber starts the one loop that builds them;
    /// it stops when the last tab closes. A slow tab only ever gets the newest.
    pub fn subscribe(&self) -> watch::Receiver<Snapshot> {
        let receiver = self.snapshots.subscribe();
        if !self.publishing.swap(true, Ordering::SeqCst)
            && let Some(hub) = self.me.upgrade()
        {
            let task = tokio::spawn(async move { hub.publish().await }).abort_handle();
            let mut tasks = lock(&self.tasks);
            tasks.retain(|t| !t.is_finished()); // the snapshot loop ends when the last tab closes
            tasks.push(task);
        }
        receiver
    }

    /// Publish again now (after a command) instead of at the next tick.
    pub fn poke(&self) {
        self.wake.notify_one();
    }

    async fn publish(&self) {
        loop {
            if self.snapshots.receiver_count() == 0 {
                self.publishing.store(false, Ordering::SeqCst);
                return;
            }
            self.snapshot();
            let _ = tokio::time::timeout(SNAPSHOT_EVERY, self.wake.notified()).await;
        }
    }
}

pub fn is_fresh(snapshot: &Value) -> bool {
    let time = snapshot["time"].as_f64().unwrap_or(0.0);
    unix_now() - time < 2.0 * SNAPSHOT_EVERY.as_secs_f64() + 3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn names_are_checked_and_slots_reused() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = Hub::new(Arc::new(Config::for_tests(tmp.path())));
        for bad in ["", "my main", "../x", &"a".repeat(30), "-x"] {
            assert!(hub.add_record(bad).is_err(), "{bad:?}");
        }
        let a = hub.add_record("main").unwrap();
        let b = hub.add_record("Alt-2").unwrap();
        assert_eq!((a.slot, b.slot, b.name.as_str()), (0, 1, "alt-2"));
        assert!(hub.add_record("main").is_err());
        let saved: Value = serde_json::from_str(&fs::read_to_string(hub.accounts_file()).unwrap()).unwrap();
        let names: Vec<&str> = saved.as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["main", "alt-2"]);
        hub.remove_account("main").await;
        assert_eq!(hub.add_record("third").unwrap().slot, 0); // the freed slot is used again
        assert_eq!(hub.load_records().len(), 2);
    }

    #[tokio::test]
    async fn the_snapshot_loop_runs_only_while_someone_listens() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = Hub::new(Arc::new(Config::for_tests(tmp.path())));
        assert!(hub.fresh().is_none());
        let mut tab = hub.subscribe();
        tab.changed().await.unwrap();
        assert_eq!(tab.borrow().as_ref().unwrap()["ok"], true);
        assert!(hub.fresh().is_some());
        drop(tab);
        tokio::time::sleep(SNAPSHOT_EVERY + Duration::from_millis(200)).await;
        let before = hub.snapshots.borrow().as_ref().unwrap()["time"].as_f64();
        tokio::time::sleep(SNAPSHOT_EVERY + Duration::from_millis(200)).await;
        assert_eq!(hub.snapshots.borrow().as_ref().unwrap()["time"].as_f64(), before); // nobody listens: no work
    }

    #[tokio::test]
    async fn shutting_down_stops_the_hubs_own_loops() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = Hub::new(Arc::new(Config::for_tests(tmp.path())));
        let _tab = hub.subscribe();
        hub.start().await.unwrap();
        let tasks: Vec<AbortHandle> = lock(&hub.tasks).clone();
        assert!(tasks.len() >= 3); // builds, statistics, snapshots
        hub.shutdown().await;
        tokio::task::yield_now().await;
        assert!(tasks.iter().all(AbortHandle::is_finished));
    }
}
