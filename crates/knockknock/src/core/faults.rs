//! Makes the app's own file steps fail or stop in tests.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Write as _};

/// One step that changes a file. Steps are named by the file they are for, also
/// when they work on a temporary copy of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Creating the temporary file.
    Create,
    /// Writing the temporary file.
    Write,
    /// Syncing the temporary file.
    Sync,
    /// Giving new content its name where nothing is replaced.
    Rename,
    /// Giving new content its name over the old content.
    Replace,
    /// Making a rename durable; it has already happened.
    SyncRename,
    /// Giving content that is to be erased its erase name.
    RenameErase,
    /// The same for a temporary copy.
    RenameLeftover,
    Overwrite,
    Remove,
    /// Windows can fail to replace a file after the old one is gone.
    LoseOld,
}

enum Plan {
    None,
    Fail(Vec<(Step, &'static str)>),
    /// A bug: the step panics.
    Panic(Step, &'static str),
    /// Like a killed process: step `at` is left half done and nothing after it
    /// runs.
    Crash {
        at: usize,
        next: usize,
    },
}

thread_local! {
    static PLAN: RefCell<Plan> = const { RefCell::new(Plan::None) };
}

/// Fail `step` of `file` on this thread until the guard is dropped.
pub fn fail(step: Step, file: &'static str) -> Guard {
    fail_all(&[(step, file)])
}

pub fn fail_all(steps: &[(Step, &'static str)]) -> Guard {
    PLAN.replace(Plan::Fail(steps.to_vec()));
    Guard
}

/// Panic at `step` of `file` on this thread until the guard is dropped.
pub fn panic_on(step: Step, file: &'static str) -> Guard {
    PLAN.replace(Plan::Panic(step, file));
    Guard
}

/// Stop at the step with this number, counted from 0, until the guard is dropped.
pub fn crash_at(at: usize) -> Guard {
    PLAN.replace(Plan::Crash { at, next: 0 });
    Guard
}

pub fn is_failing(step: Step, file: &str) -> bool {
    PLAN.with_borrow(|plan| match plan {
        Plan::Fail(steps) => steps.iter().any(|(s, name)| *s == step && *name == file),
        _ => false,
    })
}

pub fn check(step: Step, file: &str) -> io::Result<()> {
    if is_failing(step, file) {
        return Err(io::Error::other(format!("fault at {step:?}")));
    }
    if PLAN.with_borrow(|plan| matches!(plan, Plan::Panic(s, name) if *s == step && *name == file))
    {
        panic!("fault at {step:?}");
    }
    PLAN.with_borrow_mut(|plan| match plan {
        Plan::Crash { at, next } => {
            *next += 1;
            if *next > *at {
                return Err(io::Error::other("interrupted"));
            }
            Ok(())
        }
        _ => Ok(()),
    })
}

/// [`check`] for a step that writes `bytes`; an interruption leaves half of them.
pub fn check_write(step: Step, name: &str, file: &mut File, bytes: &[u8]) -> io::Result<()> {
    check(step, name).inspect_err(|_| {
        if PLAN.with_borrow(|plan| matches!(plan, Plan::Crash { at, next } if *next == *at + 1)) {
            file.write_all(&bytes[..bytes.len() / 2]).unwrap();
        }
    })
}

#[must_use]
pub struct Guard;

impl Guard {
    /// Whether the step of [`crash_at`] was reached.
    pub fn interrupted(&self) -> bool {
        PLAN.with_borrow(|plan| matches!(plan, Plan::Crash { at, next } if next > at))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        PLAN.replace(Plan::None);
    }
}
