//! What the clones of one data folder share: one run at a time, and no change
//! of the PIN while it lasts.

use super::*;

/// Another runner of the same data folder, with the same stand-ins.
fn second(fixture: &Fixture) -> Runner {
    Runner::with(
        fixture.dir.clone(),
        fixture.presets.clone(),
        fixture.reviews.clone(),
        tapped(&fixture.hooks),
        stand_ins(&fixture.browsers, fixture.root.clone()),
        trash::stand_in(&fixture.trash, &fixture.hooks),
        Prompts {
            clean: cleanup::stand_in(&fixture.cleanup),
            helper: admin::stand_in(&fixture.helper),
        },
    )
}

#[test]
fn a_second_runner_of_one_folder_cannot_run_beside_the_first() {
    let fixture = Fixture::new();
    let second = second(&fixture);

    let first = fixture.runner.claim().unwrap();

    assert!(matches!(second.claim(), Err(StartError::RunActive)));
    drop(first);
    assert!(second.claim().is_ok());
}
