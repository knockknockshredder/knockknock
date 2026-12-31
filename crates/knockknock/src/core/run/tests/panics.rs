//! A panic in what follows the deletion still ends the run with `Finished`.

use knockknock_engine::shredder::root_execution::types::{BatchRootResult, TargetKind};

use super::*;
use crate::core::faults::{panic_on, Step as FaultStep};

#[test]
fn a_panic_while_the_presets_are_saved_still_finishes_the_run() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    fixture.presets.flush().unwrap();
    let _fault = panic_on(FaultStep::Create, "vault.json");

    let events = fixture.run(&review, pin(PIN));

    assert!(!file.exists());
    let finished = finished(&events);
    assert!(matches!(finished.list, ListUpdate::Broke));
    let End::Reported { items, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert!(items[0].root_removed);
    assert_eq!(items[0].files_failed, 0);
    fixture.assert_neighbour();
}

#[test]
fn a_panic_while_the_results_are_counted_still_finishes_the_run() {
    let mut fixture = Fixture::new();
    // Counts that cannot be added up.
    let engine: Engine = Box::new(|request, _, _, _, _, _, _| BatchRootResult {
        run_id: String::new(),
        roots: request
            .roots
            .iter()
            .map(|root| {
                let mut result = blank(
                    &root.target_id,
                    &root.path,
                    RootStatus::Failed,
                    TargetKind::File,
                );
                result.files_failed = u64::MAX;
                result
            })
            .collect(),
    });
    fixture.runner = Runner::with(
        fixture.dir.clone(),
        fixture.presets.clone(),
        fixture.reviews.clone(),
        engine,
        stand_ins(&fixture.browsers, fixture.root.clone()),
        trash::stand_in(&fixture.trash, &fixture.hooks),
        Prompts {
            clean: cleanup::stand_in(&fixture.cleanup),
            helper: admin::stand_in(&fixture.helper),
        },
    );
    fixture.file("a.txt");
    fixture.file("b.txt");
    let review = fixture.review();

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    assert_eq!(finished.totals, None);
    let End::Reported { items, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert_eq!(items.len(), 2);
    assert!(finished.retry.is_some());
}
