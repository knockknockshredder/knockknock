//! What the PIN screens ask of the core, off the interface thread, and what to
//! say about each answer.

use std::time::Duration;

use crate::core::pin::{
    AfterWrong, CheckError, FileError, ForgotPinConfirmed, NoPinConfirmed, NotChanged, Pin,
    PinStore, ResetBy, ResetError,
};
use crate::core::vault::{
    ChangePinError, OpenError, Opened, PresetStore, SaveError, SaveOutcome, StartWithoutPinError,
    TurnOffError, TurnOnError, VaultError,
};

/// The presets are open; these go to the log.
pub type Notes = Vec<&'static str>;

pub(in crate::ui) const MAY_REMAIN: &str =
    "Parts of an older list or PIN file may remain on this drive";
const NOT_SAVED: &str = "Couldn't save the presets";
const NOT_DURABLE: &str = "The PIN may not survive a power cut";
const ALREADY_RUNNING: &str = "KnockKnock is already running";

/// Why the presets did not open.
pub enum Problem {
    Wrong(AfterWrong),
    Waiting(Duration),
    /// One sentence. `only_reset` if no other try can help.
    Say {
        text: &'static str,
        only_reset: bool,
    },
    /// The stored state is not what the screen was shown for.
    Changed,
}

fn say(text: &'static str) -> Problem {
    Problem::Say {
        text,
        only_reset: false,
    }
}

fn stuck(text: &'static str) -> Problem {
    Problem::Say {
        text,
        only_reset: true,
    }
}

fn saved(outcome: &Result<SaveOutcome, SaveError>) -> Option<&'static str> {
    match outcome {
        Err(_) => Some(NOT_SAVED),
        Ok(SaveOutcome::Saved { old_erased: false }) => Some(MAY_REMAIN),
        Ok(_) => None,
    }
}

fn opened(opened: Opened) -> Notes {
    let mut notes = Notes::new();
    if !opened.old_erased {
        notes.push(MAY_REMAIN);
    }
    if let Some(note) = opened.upgrade.as_ref().and_then(saved) {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    notes
}

fn check_problem(error: CheckError) -> Problem {
    match error {
        CheckError::Wrong(after) => Problem::Wrong(after),
        CheckError::Waiting(wait) => Problem::Waiting(wait),
        CheckError::ChangeUnfinished(_) => {
            say("A PIN change is unfinished: the list can't be read")
        }
        CheckError::File(FileError::Damaged(_)) => Problem::Changed,
        CheckError::File(FileError::Unreadable(..)) => say("The PIN file can't be read"),
        CheckError::NotStored(_) => say("Couldn't save the PIN attempt"),
        CheckError::NotChosen
        | CheckError::PinRequired
        | CheckError::ListWithoutPin
        | CheckError::Outdated => Problem::Changed,
    }
}

fn list_problem(error: VaultError) -> Problem {
    match error {
        VaultError::Damaged | VaultError::CannotDecrypt => stuck("The saved list is damaged"),
        VaultError::TooOld => stuck("The saved list is from before version 0.5.0"),
        VaultError::TooNew => say("The saved list is from a newer version"),
        VaultError::Io(..) | VaultError::NotDurable(_) | VaultError::Encrypt => {
            say("The saved list can't be read")
        }
    }
}

fn open_problem(error: OpenError) -> Problem {
    match error {
        OpenError::Pin(error) => check_problem(error),
        OpenError::List(error) => list_problem(error),
        OpenError::OtherStore => say(ALREADY_RUNNING),
        OpenError::AlreadyOpen | OpenError::PinRequired | OpenError::WrongPin => Problem::Changed,
    }
}

fn turn_on_problem(error: TurnOnError) -> Problem {
    match error {
        TurnOnError::Refused(error) => open_problem(error),
        TurnOnError::OtherStore => say(ALREADY_RUNNING),
        TurnOnError::OldList(_) => say("Couldn't remove an old saved list"),
        TurnOnError::Create(_) => say("Couldn't save the PIN"),
        TurnOnError::RunActive => say("A deletion is running"),
        TurnOnError::NotOpen | TurnOnError::ListWithoutPin => Problem::Changed,
    }
}

/// Sets a first PIN, or, for a saved list without one, its PIN. Slow by design.
pub fn turn_on(presets: &PresetStore, pin: Pin) -> Result<Notes, Problem> {
    let on = presets.turn_on(pin).map_err(turn_on_problem)?;
    let mut notes = Notes::new();
    if !on.durable {
        notes.push(NOT_DURABLE);
    }
    notes.extend(saved(&on.saved));
    Ok(notes)
}

/// Slow by design.
pub fn unlock(pins: &PinStore, presets: &PresetStore, pin: Pin) -> Result<Notes, Problem> {
    let proof = pins.authorize(Some(&pin)).map_err(check_problem)?;
    presets
        .open(proof, Some(pin))
        .map(opened)
        .map_err(open_problem)
}

fn change_problem(error: ChangePinError) -> Problem {
    match error {
        ChangePinError::Pin(error) => check_problem(error),
        ChangePinError::RunActive => say("A deletion is running"),
        ChangePinError::NotChanged(NotChanged::Undecided(_)) => {
            say("The change broke off. Either PIN may be the right one")
        }
        ChangePinError::NotChanged(_) => say("Couldn't change the PIN. The old one still works"),
        ChangePinError::NotOpen | ChangePinError::WrongPin => Problem::Changed,
    }
}

/// Slow by design.
pub fn change(
    pins: &PinStore,
    presets: &PresetStore,
    current: Pin,
    new: Pin,
) -> Result<Notes, Problem> {
    let proof = pins.authorize(Some(&current)).map_err(check_problem)?;
    let changed = presets
        .change_pin(proof, &current, new)
        .map_err(change_problem)?;
    let mut notes = Notes::new();
    if !changed.finished {
        notes.push("The new PIN is set. The next PIN check finishes the change");
    }
    notes.extend(saved(&changed.saved));
    if !(changed.erased.saved_list && changed.erased.pin) && !notes.contains(&MAY_REMAIN) {
        notes.push(MAY_REMAIN);
    }
    Ok(notes)
}

/// Slow by design.
pub fn turn_off(pins: &PinStore, presets: &PresetStore, current: Pin) -> Result<Notes, Problem> {
    let proof = pins.authorize(Some(&current)).map_err(check_problem)?;
    // Built here: the dialog that says what is erased was confirmed.
    let erased = presets
        .turn_off(proof, NoPinConfirmed)
        .map_err(|error| match error {
            TurnOffError::Pin(error) => check_problem(error),
            TurnOffError::RunActive => say("A deletion is running"),
            TurnOffError::NotStored(_) => say("Couldn't turn off the PIN. It is still on"),
            TurnOffError::List(_) => say("Couldn't read the saved list. The PIN is still on"),
            TurnOffError::NotOpen => Problem::Changed,
        })?;
    Ok(if erased.saved_list && erased.pin {
        Notes::new()
    } else {
        vec![MAY_REMAIN]
    })
}

/// The user's choice to go on without a PIN.
pub fn start_without_pin(presets: &PresetStore) -> Result<Notes, Problem> {
    // Built here, from the press of that button.
    match presets.start_without_pin(NoPinConfirmed) {
        Ok(()) => Ok(Notes::new()),
        Err(StartWithoutPinError::AlreadyChosen | StartWithoutPinError::SavedListExists) => {
            Err(Problem::Changed)
        }
        Err(_) => Err(say("Couldn't save your choice")),
    }
}

/// Erases the PIN and the saved list. Call it only for the typed word and the
/// press of the button. `Ok(false)`: parts of them may remain on the drive.
pub fn forgot_pin(presets: &PresetStore) -> Result<bool, &'static str> {
    match presets.reset(ResetBy::ForgotPin(ForgotPinConfirmed)) {
        Ok(erased) => Ok(erased.saved_list && erased.pin),
        Err(ResetError::OtherStore) => Err(ALREADY_RUNNING),
        Err(ResetError::RunActive) => Err("A deletion is running"),
        Err(ResetError::Pin(_)) => Err("The list is erased, the PIN is not. Try again"),
        Err(ResetError::SavedList(_) | ResetError::Refused(_)) => {
            Err("Couldn't erase the saved list. Nothing changed")
        }
    }
}
