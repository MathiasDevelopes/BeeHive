//! The two macros an account can run, one at a time: Fuzzy Macro (`fuzzy.rs`) and
//! Natro Macro (`natro.rs`). Each keeps its own folder under the account on /data,
//! so switching keeps both macros' settings, and resetting one leaves the other alone.
//!
//! This is the one place that asks "which macro?": the account and the web handlers ask
//! `Macros` with the account's `MacroKind`, and what each macro does differently stays in
//! its own module. A new macro is a module, a variant here and its arms in `Macros`.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fuzzy::Fuzzy;
use crate::history::Report;
use crate::natro::Natro;
use crate::procs::Managed;
use crate::state::{Phase, RunState};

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

    /// Whether the macro's process runs while the account is in `phase`. Fuzzy runs from `ready`
    /// on, so its settings can be changed from the dashboard while it is off; Natro runs only in
    /// the game, and its settings are a file it reads when it starts.
    pub fn runs_in(self, phase: Phase) -> bool {
        match self {
            MacroKind::Fuzzy => matches!(phase, Phase::Ready | Phase::Playing),
            MacroKind::Natro => phase == Phase::Playing,
        }
    }
}

/// Both macros of one account. Only the chosen one runs; the other is kept so that a switch can
/// stop it, and so that each keeps its own folder.
pub struct Macros {
    pub fuzzy: Fuzzy,
    pub natro: Natro,
}

impl Macros {
    pub fn proc(&self, kind: MacroKind) -> &Arc<Managed> {
        match kind {
            MacroKind::Fuzzy => &self.fuzzy.proc,
            MacroKind::Natro => &self.natro.proc,
        }
    }

    /// `None` while the macro can't be asked.
    pub fn run_state(&self, kind: MacroKind) -> Option<RunState> {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.run_state(),
            MacroKind::Natro => self.natro.run_state(),
        }
    }

    /// Start the macro if the account's phase runs it, and ask it how it is. Called by the account's loop.
    pub async fn keep_up(&self, kind: MacroKind, phase: Phase) {
        if !kind.runs_in(phase) {
            return;
        }
        match kind {
            MacroKind::Fuzzy => self.fuzzy.start().await,
            MacroKind::Natro => self.natro.start().await,
        }
        self.refresh(kind).await;
    }

    /// Ask the macro how it is now. Natro says so by itself (`natro::Natro::heard`); Fuzzy is asked.
    pub async fn refresh(&self, kind: MacroKind) {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.refresh().await,
            MacroKind::Natro => {}
        }
    }

    /// start | stop | pause | resume. Always returns an object with "ok".
    pub async fn command(&self, kind: MacroKind, action: &str) -> Value {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.command(action).await,
            MacroKind::Natro => self.natro.command(action).await,
        }
    }

    /// The game is closing: each macro stops playing, and those that run only in the game end.
    pub async fn leave_game(&self) {
        self.fuzzy.command("stop").await;
        self.natro.stop().await;
    }

    /// Both macros' processes stopped: the one that plays and one left over from before a switch.
    pub async fn stop_all(&self) {
        self.fuzzy.stop().await;
        self.natro.stop().await;
    }

    /// The account's folder of the macro: what "Start it over" deletes (settings, logs, Natro's Wine).
    pub fn folder(&self, kind: MacroKind) -> PathBuf {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.paths.app.clone(),
            MacroKind::Natro => self.natro.paths.home.clone(),
        }
    }

    /// What the dashboard shows of the macro beside the account: its status line, and more if it has it.
    pub fn summary(&self, kind: MacroKind) -> Value {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.summary(),
            MacroKind::Natro => self.natro.summary(),
        }
    }

    /// The macro's numbers for the statistics: Fuzzy sends them over hub.sock, Natro keeps them in its file.
    pub async fn report(&self, kind: MacroKind) -> Option<Report> {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.report(),
            MacroKind::Natro => Some(self.natro.latest_report().await),
        }
    }

    // ---- the Macro tab ----

    /// Why the macro's settings can't be changed now, if they can't.
    pub fn settings_locked(&self, kind: MacroKind) -> Option<String> {
        let locked = match kind {
            MacroKind::Fuzzy => false,
            MacroKind::Natro => self.natro.settings_locked(),
        };
        locked.then(|| format!("Stop the macro to change {}'s settings: it reads them when it starts.", kind.title()))
    }

    /// Everything the Macro tab shows.
    pub async fn settings(&self, kind: MacroKind) -> Value {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.settings().await,
            MacroKind::Natro => self.natro.settings_page().await,
        }
    }

    /// One change from the Macro tab. Always returns an object with "ok".
    pub async fn set(&self, kind: MacroKind, body: &Value) -> Value {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.set(body).await,
            MacroKind::Natro => self.natro.set_from(body).await,
        }
    }

    /// The last lines of the macro's own log.
    pub async fn logs(&self, kind: MacroKind, limit: usize) -> Value {
        match kind {
            MacroKind::Fuzzy => self.fuzzy.logs(limit).await,
            MacroKind::Natro => self.natro.logs(limit).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_runs_from_ready_and_natro_only_in_the_game() {
        let runs = |kind: MacroKind| [Phase::SignIn, Phase::Ready, Phase::Playing].map(|p| kind.runs_in(p));
        assert_eq!(runs(MacroKind::Fuzzy), [false, true, true]);
        assert_eq!(runs(MacroKind::Natro), [false, false, true]);
        assert!(!MacroKind::Fuzzy.runs_in(Phase::Stopped));
    }

    #[test]
    fn macro_names_round_trip() {
        for kind in [MacroKind::Fuzzy, MacroKind::Natro] {
            assert_eq!(MacroKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(MacroKind::parse("revolution"), None);
    }
}
