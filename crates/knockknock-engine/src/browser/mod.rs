// src-tauri/src/browser/mod.rs

pub mod cleanup;
mod closed_io;
pub mod detection;
pub mod paths;
pub mod process;
pub mod types;

#[cfg(test)]
mod tests;
