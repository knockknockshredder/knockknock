//! The application without its interface. Views go through this module; nothing
//! else in the app names the deletion engine, and nothing here knows about GPUI.

/// A place where a test can make a file step fail; nothing in a real build.
macro_rules! fault {
    ($step:ident, $file:expr) => {
        #[cfg(test)]
        crate::core::faults::check(crate::core::faults::Step::$step, $file)?;
        #[cfg(not(test))]
        let _ = $file;
    };
}

pub mod admin_helper;
#[cfg(test)]
mod boundary_tests;
mod browser_data;
pub mod computer;
mod data_dir;
pub mod elevation;
#[cfg(test)]
pub(crate) mod faults;
#[cfg(windows)]
pub mod picker;
pub mod pin;
pub mod review;
pub mod run;
pub mod scan;
pub mod settings;
mod steps;
#[cfg(test)]
pub(crate) mod test_dir;
pub mod vault;

pub use data_dir::{DataDir, DataDirError, LockError};
pub use knockknock_engine::shredder::types::{DeletionMethod, WriteCheck};
