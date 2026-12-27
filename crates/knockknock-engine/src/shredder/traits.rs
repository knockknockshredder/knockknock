// src-tauri/src/shredder/traits.rs

use crate::shredder::errors::ShredError;
use crate::shredder::types::*;
use crate::shredder::verification::{PrngSeed, ReadSeek};
use std::ffi::OsStr;
use std::path::Path;

/// Trait for verification strategies
pub trait VerificationStrategy: Send + Sync {
    fn verify(
        &self,
        file: &mut dyn ReadSeek,
        expected_pattern: &PatternType,
        file_size: u64,
        seed: Option<&PrngSeed>,
        path: &Path,
    ) -> Result<VerificationResult, ShredError>;
}

/// What the engine is starting to do to one item. Reported as the step begins:
/// whether it worked is said by the file's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStep<'a> {
    /// Every pass of the deletion method over `size` bytes.
    Overwrite { size: u64 },
    /// Reading back content of `size` bytes: in full, or a `sample` of it as
    /// the policy says (which reads a small file in full all the same).
    Check { size: u64, sample: bool },
    /// The item gets the name `to`, in the folder it is in.
    Rename { to: &'a OsStr },
    /// The name is being deleted.
    Remove,
}

/// Trait for progress reporting
pub trait ProgressReporter: Send + Sync {
    fn on_file_start(&self, path: &Path, file_size: u64);
    /// `path` is the item's path as it was before the run renamed anything.
    fn on_step(&self, _path: &Path, _step: FileStep<'_>) {}
    fn on_pass_start(&self, pass: u32, total_passes: u32);
    fn on_progress(&self, bytes_written: u64, total: u64);
    fn on_pass_complete(&self, pass: u32, total_passes: u32);
    fn on_file_complete(&self, path: &Path, result: &ShredResult, total_passes: u32);
    /// The final result of one file, after its removal was tried.
    fn on_file_result(
        &self,
        _path: &Path,
        _outcome: FileOutcome,
        _recoverable: Option<RecoverableReason>,
        _failure: Option<FailureReason>,
    ) {
    }
    #[allow(dead_code)] // progress event contract: emits ShredStatus::Error for the frontend listener
    fn on_error(&self, path: &Path, error: &ShredError);
    #[allow(dead_code)] // progress event contract: emits ShredStatus::Warning for the frontend listener
    fn on_warning(&self, path: &Path, message: &str);
}

/// Trait for platform-specific I/O operations. Only media-type detection
/// survived Phase 4: the legacy open/sync/rename/delete surface was deleted
/// with the legacy pipeline (root execution now uses `SecureTreeIo`).
pub trait PlatformIo: Send + Sync {
    fn detect_media_type(&self, path: &Path) -> Result<MediaType, ShredError>;
}
