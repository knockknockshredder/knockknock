//! "Try again": a new review of what a run did not finish.

use super::*;

#[test]
fn only_what_did_not_finish_and_is_still_listed_is_reviewed_again() {
    let fixture = Fixture::new();
    let done = fixture.file("done.txt");
    let failed = fixture.folder("failed");
    let inside = fixture.file("failed/inside.txt");
    let not_started = fixture.file("not-started.txt");
    let removed_since = fixture.file("removed-since.txt");
    let id = fixture.preset(
        "one",
        &[
            done.clone(),
            failed.clone(),
            inside.clone(),
            not_started.clone(),
            removed_since.clone(),
        ],
    );
    let review = fixture.review(&[&id]);
    let target = |item| entry(&review, item).target_id().to_string();
    let unfinished = [
        target(&failed),
        target(&not_started),
        target(&removed_since),
    ];
    let run = fixture.take(&review, &[&id]).unwrap();

    let retry = run.retry(&unfinished.iter().map(String::as_str).collect::<Vec<_>>());
    fixture.remove(&id, &[removed_since]);
    fixture.add(&id, &[fixture.file("added-since.txt")]);
    let again = fixture.reviews.request(Source::Retry(retry)).run().unwrap();

    let items: Vec<_> = again.items().iter().map(ReviewItem::item).collect();
    assert_eq!(items, [&failed, &not_started]);
    assert_eq!(entry(&again, &failed).covers(), [&inside]);
}
