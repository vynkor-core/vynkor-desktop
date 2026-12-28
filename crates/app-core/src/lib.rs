//! app-core as a library: the binary and the integration tests share it.

pub mod access;
pub mod account;
pub mod agent_link;
pub mod ai_setup;
mod approval_history;
pub mod assistants;
pub mod block_actions;
pub mod block_poll;
pub mod config;
pub mod ctl;
pub mod device;
pub mod device_facts;
pub mod devices;
pub mod ears;
pub mod history;
pub mod host_notices;
pub mod join;
pub mod kernel;
pub mod local_settings;
pub mod look_actions;
pub mod look_cmd;
pub mod memory;
pub mod plugins_api;
pub mod ptt;
pub mod reflex;
pub mod relay;
pub mod setup;
#[cfg(test)]
mod setup_tests;
pub mod status;
pub mod store;
pub mod theme_cmd;
pub mod ui_events;
pub mod ui_proc;
pub mod updates;
pub mod voice;
pub mod widgets;
