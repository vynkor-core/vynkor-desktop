//! Free blocks: small Slint components the assistant writes for the home
//! «Today» column, with the plugin data they show and the buttons they press.
//! See docs/BLOCKS.md.

pub mod check;
pub mod fields;
pub mod presets;
pub mod spec;
pub mod store;

/// how to write blocks, for the assistant (`block_guide`)
pub const GUIDE: &str = include_str!("../GUIDE.md");

pub use check::{compile, guard, LIBRARY};
pub use fields::{extract, extract_in, FieldValue};
pub use presets::{preset, Preset, PRESETS};
pub use store::{Block, ImageData, Uploads};

pub use spec::{
    parse_spec, valid_id, valid_image_file, BlockSpec, Button, CardStyle, Field, FieldKind, Item,
    Screen, Source, TimeFormat, BUILTINS, BUTTON_ACTIONS, IMAGE_TYPES, MAX_ANSWER, MAX_BLOCKS,
    MAX_IMAGES, MAX_SLINT, MAX_SPEC, SOURCES,
};
