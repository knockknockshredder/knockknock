//! Wrong tries and the waits they earn, kept in `lockout.json` alone, so that
//! a restart changes nothing.

use std::io;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::files::{self, FileError};
use super::{lock, AfterWrong, CheckError};
use crate::core::DataDir;

/// The wrong try of this number starts the first wait.
const FIRST_WAITING_TRY: u32 = 5;
const FIRST_WAIT: u64 = 30;
const LONGEST_WAIT: u64 = 300;
/// A damaged file is taken for tampering, as in 0.7.
const DAMAGED_WAIT: u64 = 86_400;
/// From this many wrong tries on, the next wait is the longest one.
const TRIES_AT_LONGEST_WAIT: u32 = FIRST_WAITING_TRY + 4;
/// 0.7 stored no length with a wait, and all its waits were this long.
const WAIT_OF_0_7: u64 = 300;

/// Guards each read and rewrite of the file.
static FILE: Mutex<()> = Mutex::new(());

#[derive(Default, Serialize, Deserialize)]
struct Lockout {
    failed_attempts: u32,
    lockout_until_unix: Option<u64>,
    /// The length of the wait, so that a clock set back cannot stretch it.
    /// 0.7 ignores the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_seconds: Option<u64>,
}

impl Lockout {
    fn waiting(&self, now: u64) -> Option<Duration> {
        let left = self.lockout_until_unix?.checked_sub(now)?;
        (left > 0).then(|| Duration::from_secs(left))
    }
}

pub(super) fn waiting(dir: &DataDir, now: u64) -> Result<Option<Duration>, CheckError> {
    let _guard = lock(&FILE);
    Ok(load(dir, now)?.waiting(now))
}

/// Count a try as wrong before it is checked, and say what that leaves. A try
/// that cannot be counted is never checked, and ending the app during the
/// check does not undo the count.
pub(super) fn count(dir: &DataDir, now: u64) -> Result<AfterWrong, CheckError> {
    let _guard = lock(&FILE);
    let tries = load(dir, now)?.failed_attempts.saturating_add(1);
    let wait = tries
        .checked_sub(FIRST_WAITING_TRY)
        .map(|doublings| (FIRST_WAIT << doublings.min(4)).min(LONGEST_WAIT));
    store(
        dir,
        &Lockout {
            failed_attempts: tries,
            lockout_until_unix: wait.map(|wait| now.saturating_add(wait)),
            wait_seconds: wait,
        },
    )?;
    Ok(match wait {
        Some(wait) => AfterWrong::Wait(Duration::from_secs(wait)),
        None => AfterWrong::TriesLeft(FIRST_WAITING_TRY - tries),
    })
}

pub(super) fn reset(dir: &DataDir) -> io::Result<()> {
    let _guard = lock(&FILE);
    files::remove(dir, files::LOCKOUT)
}

/// The stored count, after making its wait fit the clock. A damaged file is
/// replaced by a day's lock, which then runs out like any other.
fn load(dir: &DataDir, now: u64) -> Result<Lockout, CheckError> {
    let stored = match files::read(dir, files::LOCKOUT) {
        Ok(None) => return Ok(Lockout::default()),
        Ok(Some(text)) => serde_json::from_str::<Lockout>(&text).ok(),
        Err(FileError::Damaged(_)) => None,
        Err(error) => return Err(error.into()),
    };
    let Some(mut lockout) = stored else {
        let lockout = Lockout {
            failed_attempts: TRIES_AT_LONGEST_WAIT,
            lockout_until_unix: Some(now.saturating_add(DAMAGED_WAIT)),
            wait_seconds: Some(DAMAGED_WAIT),
        };
        store(dir, &lockout)?;
        return Ok(lockout);
    };
    let latest = now.saturating_add(lockout.wait_seconds.unwrap_or(WAIT_OF_0_7));
    if lockout
        .lockout_until_unix
        .is_some_and(|until| until > latest)
    {
        lockout.lockout_until_unix = Some(latest);
        store(dir, &lockout)?;
    }
    Ok(lockout)
}

fn store(dir: &DataDir, lockout: &Lockout) -> Result<(), CheckError> {
    serde_json::to_string_pretty(lockout)
        .map_err(io::Error::from)
        .and_then(|json| files::write(dir, files::LOCKOUT, &json))
        .map_err(CheckError::NotStored)
}
