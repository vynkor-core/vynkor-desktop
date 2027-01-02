//! the window process: talks to app-core over `ipc-local`, draws with Slint.
//! `link` and `model` hold everything that is not drawing, so they are testable.

pub mod access;
pub mod account;
pub mod automations;
pub mod blocks_view;
pub mod chats;
pub mod choices;
pub mod devices;
pub mod devices_glue;
pub mod groups;
pub mod home;
pub mod home_glue;
pub mod humanize;
pub mod i18n;
pub mod keys;
pub mod link;
pub mod look;
pub mod look_notice;
pub mod memory;
pub mod model;
pub mod onboarding;
pub mod palette;
pub mod plugin_form;
pub mod plugins;
pub mod sets;
pub mod settings;
pub mod sound;
pub mod spending;
pub mod store;
pub mod talk;
pub mod tools_used;
pub mod ui;

/// hidden this long: save the state and unload
pub const HIDDEN_EXIT: std::time::Duration = std::time::Duration::from_secs(600);
