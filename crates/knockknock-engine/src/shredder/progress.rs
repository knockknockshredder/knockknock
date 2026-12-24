// src-tauri/src/shredder/progress.rs

use crate::shredder::errors::ShredError;
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::ShredResult;
use std::path::Path;

/// No-op progress reporter for tests and contexts without a progress sink.
pub struct NoopProgressReporter;

impl ProgressReporter for NoopProgressReporter {
    fn on_file_start(&self, _path: &Path, _file_size: u64) {}
    fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
    fn on_progress(&self, _bytes_written: u64, _total: u64) {}
    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}
    fn on_error(&self, _path: &Path, _error: &ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}
