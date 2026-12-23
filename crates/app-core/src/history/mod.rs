//! the client's local copy of the host's chat history (`chats` plugin).

pub mod query;
pub mod store;
pub mod sync;

pub use store::{parse_changes, Change, HistoryStore};
