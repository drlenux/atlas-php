//! web-explore-and-reindex: manual reindex requests (INDEX-07).
use code_atlas::{
    progress::IndexingProgress,
    worktree_graphs::{main_build_turn, BuildGate},
};
use std::{thread, time::Duration};

#[test]
fn reindex_request_is_idempotent_reported_and_consumed_once() {
    let progress = IndexingProgress::default();
    assert!(!progress.snapshot().reindex_queued);
    assert!(!progress.take_reindex_request());

    progress.request_reindex();
    progress.request_reindex();
    assert!(progress.snapshot().reindex_queued);

    assert!(progress.take_reindex_request());
    assert!(!progress.snapshot().reindex_queued);
    assert!(!progress.take_reindex_request(), "two presses run once");
}

#[test]
fn request_during_a_run_survives_the_run_start_and_completion() {
    let progress = IndexingProgress::default();
    progress.start(1000);
    progress.request_reindex();
    progress.phase("analysis", "php_flow", Some(10), "functions");
    progress.complete();
    assert!(progress.snapshot().reindex_queued);
    progress.start(1000);
    assert!(progress.snapshot().reindex_queued, "start does not consume");
    assert!(progress.take_reindex_request());
}

/// INDEX-21
#[test]
fn a_request_stays_queued_while_a_worktree_graph_is_being_built() {
    let (gate, progress) = (BuildGate::default(), IndexingProgress::default());
    progress.request_reindex();
    thread::scope(|scope| {
        let worktree_build = gate.lock().unwrap();
        let waiting = scope.spawn(|| {
            let turn = main_build_turn(&gate, &progress, false).expect("requested");
            (turn.full, progress.snapshot().reindex_queued)
        });
        thread::sleep(Duration::from_millis(200));
        let queued = progress.snapshot().reindex_queued;
        drop(worktree_build);
        assert_eq!(waiting.join().unwrap(), (true, false), "consumed once");
        assert!(queued, "visible until the build starts");
    });
}

/// INDEX-21
#[test]
fn a_request_made_while_an_update_waits_turns_it_into_a_full_rebuild() {
    let (gate, progress) = (BuildGate::default(), IndexingProgress::default());
    thread::scope(|scope| {
        let worktree_build = gate.lock().unwrap();
        let waiting = scope.spawn(|| main_build_turn(&gate, &progress, true).unwrap().full);
        thread::sleep(Duration::from_millis(200));
        progress.request_reindex();
        drop(worktree_build);
        assert!(waiting.join().unwrap());
    });
    assert!(main_build_turn(&gate, &progress, false).is_none());
}
