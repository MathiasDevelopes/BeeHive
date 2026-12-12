//! What an account and its macro are doing, as words the account, the macros and the
//! statistics share: the account's phase, what it is doing now, and the macro's run state.

use serde::Serialize;

/// The account's phase (see `account.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Stopped,
    Waiting,
    SignIn,
    Ready,
    Playing,
    Blocked,
}

/// What an account is doing, as one word for the dashboard to colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Doing {
    Stopped,
    Blocked,
    Waiting,
    SignIn,
    Ready,
    Opening,
    Joining,
    Rejoining,
    Starting,
    Running,
    Paused,
}

impl Doing {
    /// The word a statistics sample keeps.
    pub fn as_str(self) -> &'static str {
        match self {
            Doing::Stopped => "stopped",
            Doing::Blocked => "blocked",
            Doing::Waiting => "waiting",
            Doing::SignIn => "sign_in",
            Doing::Ready => "ready",
            Doing::Opening => "opening",
            Doing::Joining => "joining",
            Doing::Rejoining => "rejoining",
            Doing::Starting => "starting",
            Doing::Running => "running",
            Doing::Paused => "paused",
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
