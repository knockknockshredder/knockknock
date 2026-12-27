use super::*;
use crate::core::elevation::{Elevation, RestartError, System, Unavailable};

/// Answers for the administrator prompt, and may look on while it is open.
struct Prompt(Box<Answering>);

type Answering = dyn Fn() -> Result<(), RestartError> + Send + Sync;

impl System for Prompt {
    fn may_restart(&self) -> Result<(), Unavailable> {
        Ok(())
    }

    fn run_as_admin(&self, _: &Path, _: &str) -> Result<(), RestartError> {
        (self.0)()
    }
}

fn elevation(
    fixture: &Fixture,
    answer: impl Fn() -> Result<(), RestartError> + Send + Sync + 'static,
) -> Elevation {
    Elevation::with(fixture.runner.clone(), Box::new(Prompt(Box::new(answer))))
}

/// A finished run in which one item was refused by the system.
fn denied() -> End {
    let mut item = blank("target", "a.txt", RootStatus::Failed, TargetKind::File);
    item.failures.push(FileFailureDto {
        path: "a.txt".to_string(),
        reason: FailureReason::PermissionDenied,
        content_overwritten: false,
        detail: String::new(),
    });
    End::Reported {
        run_ids: Vec::new(),
        items: vec![item],
    }
}

#[test]
fn never_asked_while_a_run_is_active() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let (wait, at_gate, open) = gate();
    *fixture.hooks.before.lock().unwrap() = Some(Box::new(wait));
    let elevation = elevation(&fixture, || panic!("asked during a run"));

    std::thread::scope(|scope| {
        let running = scope.spawn(|| fixture.run(&review, None));
        at_gate.recv_timeout(NEVER_REACHED).unwrap();

        let refused = elevation.restart(&denied(), Some(PresetsLostConfirmed));

        assert!(matches!(refused, Err(RestartError::RunActive)));
        open.send(()).unwrap();
        running.join().unwrap();
    });
    assert!(!file.exists());
}

#[test]
fn no_run_starts_while_asking_or_after_the_restart() {
    let fixture = Arc::new(Fixture::new());
    let file = fixture.file("a.txt");
    let review = Arc::new(fixture.review());
    let answers = Arc::new(Mutex::new(vec![Ok(()), Err(RestartError::Declined)]));
    let (seen, inside, shown) = (fixture.clone(), answers.clone(), review.clone());
    let elevation = elevation(&fixture, move || {
        let (result, _) = seen.start(&shown, None);
        assert!(matches!(
            result,
            Err(StartError::Lock(LockError::Restarting))
        ));
        inside.lock().unwrap().pop().unwrap()
    });
    let restart = || elevation.restart(&denied(), Some(PresetsLostConfirmed));

    assert!(matches!(restart(), Err(RestartError::Declined)));
    assert!(file.exists());
    restart().unwrap();

    let after = refused(&fixture, &review, &file, None);
    assert!(matches!(after, StartError::Lock(LockError::Restarting)));
}
