//! Widgets (blocks in the code and in the assistant's actions): small Slint components the assistant writes for the home
//! «Today» column, with the plugin data they show and the buttons they press.
//! See docs/BLOCKS.md.

pub mod access;
pub mod check;
pub mod fields;
pub mod lang;
pub mod origin;
pub mod presets;
pub mod spec;
pub mod store;

/// how to write blocks, for the assistant (`block_guide`)
pub const GUIDE: &str = include_str!("../GUIDE.md");

pub use check::{compile, guard, LIBRARY};
pub use fields::{extract, extract_in, FieldValue};
pub use presets::{builtin, Catalog, Preset};
pub use store::{Block, ImageData, Uploads};

pub use spec::{
    parse_spec, screens, source_plugin, valid_id, valid_image_file, BlockSpec, Button, CardStyle,
    Field, FieldKind, Item, Screen, SettingsPage, Source, TimeFormat, Words, BUILTINS,
    BUTTON_ACTIONS, IMAGE_TYPES, MAX_ANSWER, MAX_BLOCKS, MAX_IMAGES, MAX_SLINT, MAX_SPEC, SOURCES,
};
