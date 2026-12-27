//! The application without its interface. Views go through this module; nothing
//! else in the app names the deletion engine, and nothing here knows about GPUI.

mod data_dir;
pub mod pin;
pub mod settings;

pub use data_dir::{DataDir, DataDirError};
pub use knockknock_engine::shredder::types::{DeletionMethod, WriteCheck};
