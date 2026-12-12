//! BeeHive's hub: one process that owns the dashboard, the accounts, the Roblox
//! build and every child process. See docs/development.md for how it fits together.

pub mod account;
pub mod auth;
pub mod config;
pub mod cordial;
pub mod events;
pub mod fuzzy;
pub mod history;
pub mod honey;
pub mod hub;
pub mod install;
pub mod macros;
pub mod natro;
pub mod procs;
pub mod release;
pub mod roblox;
pub mod state;
pub mod stats;
pub mod util;
pub mod web;

#[cfg(test)]
mod testing;
