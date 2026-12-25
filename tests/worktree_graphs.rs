//! WORKTREE-03, WORKTREE-04: life cycle of worktree graphs.
mod worktree_fixture;

use code_atlas::{
    service::AtlasService,
    worktree::{Selection, Worktree},
    worktree_graphs::WorktreeGraphs,
};
use std::{fs, time::Duration};
use worktree_fixture::{write, Project};

const HOUR: Duration = Duration::from_secs(3600);

fn select(graphs: &WorktreeGraphs, id: &str) -> Worktree {
    match graphs.select(id).unwrap() {
        Selection::Worktree(worktree) => worktree,
        Selection::Main => panic!("{id} selected the main checkout"),
    }
}

fn methods(service: &mut AtlasService) -> Vec<String> {
    let mut names: Vec<_> = service
        .nodes()
        .unwrap()
        .into_iter()
        .filter(|node| node.kind == "method")
        .map(|node| node.qualified_name)
        .collect();
    names.sort();
    names
}

fn ask(graphs: &WorktreeGraphs, id: &str) -> Result<Vec<String>, String> {
    graphs.with_graph(&select(graphs, id), methods)
}

#[test]
fn the_first_request_prepares_a_graph_of_the_worktree() {
    let project = Project::new(3);
    let checkout = project.add("feature");
    write(
        &checkout.join("app/a.php"),
        "<?php class A { function base() {} function added() {} }",
    );
    let graphs = project.graphs(HOUR);

    graphs.step();
    assert!(
        project.store.ids().is_empty(),
        "an unused worktree costs nothing"
    );

    let error = ask(&graphs, "feature").unwrap_err();
    assert!(
        error.contains("feature") && error.contains("atlas_grep"),
        "{error}"
    );
    graphs.step();

    assert_eq!(
        ask(&graphs, "feature").unwrap(),
        ["A::added", "A::base", "B::run"]
    );
    assert_eq!(
        methods(&mut project.store.main.service()),
        ["A::base", "B::run"]
    );
    let freshness = graphs
        .with_graph(&select(&graphs, "feature"), |service| {
            service.freshness().unwrap()
        })
        .unwrap();
    assert_eq!(freshness.worktree.as_deref(), Some("feature"));
    assert_eq!(freshness.state, "completed");
    assert!(
        !checkout.join(".atlas").exists(),
        "a worktree is never written to"
    );
}

#[test]
fn live_files_are_served_before_the_graph_is_ready() {
    let project = Project::new(3);
    project.add("feature");
    let graphs = project.graphs(HOUR);
    let freshness = graphs.with_files(&select(&graphs, "feature"), |service| {
        service.freshness().unwrap()
    });
    assert_eq!(freshness.worktree.as_deref(), Some("feature"));
    assert_eq!(freshness.indexed_at, None);
}

#[test]
fn edits_update_only_the_graph_of_their_checkout() {
    let project = Project::new(3);
    let checkout = project.add("feature");
    let graphs = project.graphs(HOUR);
    let _ = ask(&graphs, "feature");
    graphs.step();

    write(
        &checkout.join("app/c.php"),
        "<?php class C { function later() {} }",
    );
    fs::remove_file(checkout.join("app/b.php")).unwrap();
    graphs.step();
    graphs.step();

    assert_eq!(ask(&graphs, "feature").unwrap(), ["A::base", "C::later"]);
    assert_eq!(
        methods(&mut project.store.main.service()),
        ["A::base", "B::run"]
    );
    assert_eq!(*project.store.copies.lock().unwrap(), 1);
}

#[test]
fn an_idle_worktree_is_not_scanned_until_the_next_request() {
    let project = Project::new(3);
    let checkout = project.add("feature");
    let idle_after = Duration::from_millis(500);
    let graphs = project.graphs(idle_after);
    let _ = ask(&graphs, "feature");
    graphs.step();
    std::thread::sleep(idle_after * 2);
    write(
        &checkout.join("app/c.php"),
        "<?php class C { function later() {} }",
    );
    graphs.step();

    let state = |service: &mut AtlasService| service.freshness().unwrap().state;
    let worktree = select(&graphs, "feature");
    assert_eq!(graphs.with_graph(&worktree, state).unwrap(), "waiting");
    assert_eq!(ask(&graphs, "feature").unwrap(), ["A::base", "B::run"]);
    graphs.step();
    assert_eq!(
        ask(&graphs, "feature").unwrap(),
        ["A::base", "B::run", "C::later"]
    );
}

#[test]
fn a_stored_graph_is_reused_after_a_restart() {
    let project = Project::new(3);
    let checkout = project.add("feature");
    for file in ["app/c.php", "app/d.php"] {
        write(&checkout.join(file), "<?php function x() {}");
        let graphs = project.graphs(HOUR);
        let _ = ask(&graphs, "feature");
        graphs.step();
        assert!(ask(&graphs, "feature").is_ok());
    }
    assert_eq!(*project.store.copies.lock().unwrap(), 1);
}

#[test]
fn a_removed_worktree_loses_its_graph() {
    let project = Project::new(3);
    project.add("feature");
    project.add("other");
    let graphs = project.graphs(HOUR);
    for id in ["feature", "other"] {
        let _ = ask(&graphs, id);
    }
    graphs.step();
    let gone = select(&graphs, "feature");
    project.remove("feature");
    graphs.step();

    assert_eq!(project.store.ids(), ["other"]);
    assert!(graphs.select("feature").is_err());
    assert!(graphs.with_graph(&gone, methods).is_err());
}

#[test]
fn unreadable_git_records_delete_nothing() {
    let project = Project::new(3);
    project.add("feature");
    let graphs = project.graphs(HOUR);
    let _ = ask(&graphs, "feature");
    graphs.step();
    let records = project.root.join(".git/worktrees");
    fs::rename(&records, project.root.join("moved")).unwrap();
    fs::write(&records, "").unwrap();
    graphs.step();
    assert_eq!(project.store.ids(), ["feature"]);
}

#[test]
fn the_limit_keeps_graphs_in_use_and_replaces_idle_ones() {
    let project = Project::new(1);
    project.add("one");
    project.add("two");
    let graphs = project.graphs(HOUR);
    let _ = ask(&graphs, "one");
    graphs.step();
    let _ = ask(&graphs, "two");
    graphs.step();
    let error = ask(&graphs, "two").unwrap_err();
    assert!(
        error.contains("one") && error.contains("max_graphs"),
        "{error}"
    );
    assert_eq!(project.store.ids(), ["one"]);

    // After a restart nobody uses `one`.
    let graphs = project.graphs(HOUR);
    let _ = ask(&graphs, "two");
    graphs.step();
    assert!(ask(&graphs, "two").is_ok());
    assert_eq!(project.store.ids(), ["two"]);
}

/// WORKTREE-14
#[test]
fn a_request_after_a_pause_waits_instead_of_repeating_an_old_error() {
    let project = Project::new(1);
    project.add("one");
    project.add("two");
    let idle_after = Duration::from_millis(500);
    let graphs = project.graphs(idle_after);
    let _ = ask(&graphs, "one");
    graphs.step();
    let _ = ask(&graphs, "two");
    graphs.step();
    let error = ask(&graphs, "two").unwrap_err();
    assert!(error.contains("max_graphs"), "{error}");

    // Nobody checks an idle worktree, so nobody knows whether the error still holds.
    std::thread::sleep(idle_after * 2);
    graphs.step();
    let error = ask(&graphs, "two").unwrap_err();
    assert!(error.contains("being prepared"), "{error}");
}

#[test]
fn a_zero_limit_leaves_files_only() {
    let project = Project::new(0);
    project.add("one");
    let graphs = project.graphs(HOUR);
    let _ = ask(&graphs, "one");
    graphs.step();
    assert!(ask(&graphs, "one").unwrap_err().contains("max_graphs"));
    assert!(project.store.ids().is_empty());
}

#[test]
fn discarding_rebuilds_from_the_current_main_graph() {
    let project = Project::new(3);
    project.add("feature");
    let graphs = project.graphs(HOUR);
    let _ = ask(&graphs, "feature");
    graphs.step();
    graphs.discard_all();
    assert!(ask(&graphs, "feature").is_err(), "closed at once");
    graphs.step();
    assert!(ask(&graphs, "feature").is_ok());
    assert_eq!(*project.store.copies.lock().unwrap(), 2);
}

/// WORKTREE-10
#[test]
fn a_graph_that_could_not_be_removed_is_silent_until_it_is() {
    let project = Project::new(3);
    let graphs = project.graphs(HOUR);
    for id in ["feature", "other"] {
        project.add(id);
        let _ = ask(&graphs, id);
    }
    graphs.step();
    let copies = || *project.store.copies.lock().unwrap();
    assert_eq!(copies(), 2);

    project.store.stuck.lock().unwrap().insert("feature".into());
    graphs.discard_all();
    for _ in 0..3 {
        graphs.step();
        let error = ask(&graphs, "feature").unwrap_err();
        assert!(error.contains("simulated failure"), "{error}");
        assert!(ask(&graphs, "other").is_ok());
        assert_eq!(copies(), 3, "the other graph is copied once");
    }

    project.store.stuck.lock().unwrap().clear();
    graphs.step();
    assert!(ask(&graphs, "feature").is_ok());
    assert_eq!(copies(), 4);
}

/// Three stored graphs and an Atlas started with another limit.
fn restarted_with(max_graphs: usize) -> (Project, WorktreeGraphs) {
    let mut project = Project::new(3);
    let graphs = project.graphs(HOUR);
    for id in ["one", "two", "three"] {
        project.add(id);
        let _ = ask(&graphs, id);
    }
    graphs.step();
    assert_eq!(project.store.ids().len(), 3);
    project.config.max_worktree_graphs = max_graphs;
    let graphs = project.graphs(HOUR);
    (project, graphs)
}

/// WORKTREE-11
#[test]
fn a_lower_limit_removes_stored_graphs_at_the_start() {
    let (project, graphs) = restarted_with(1);
    let _ = ask(&graphs, "two");
    graphs.step();
    assert_eq!(project.store.ids(), ["two"], "the requested one stays");
    assert!(ask(&graphs, "two").is_ok());

    let (project, graphs) = restarted_with(1);
    for id in ["one", "two", "three"] {
        let _ = ask(&graphs, id);
    }
    graphs.step();
    assert_eq!(project.store.ids(), ["three"], "the last requested stays");
}

/// WORKTREE-11
#[test]
fn a_zero_limit_turns_off_stored_graphs_too() {
    let (project, graphs) = restarted_with(0);
    project.store.stuck.lock().unwrap().insert("one".into());
    let _ = ask(&graphs, "one");
    graphs.step();
    assert_eq!(project.store.ids(), ["one"]);
    assert!(ask(&graphs, "one").is_err(), "it must not answer meanwhile");

    project.store.stuck.lock().unwrap().clear();
    graphs.step();
    assert!(project.store.ids().is_empty());
    assert!(ask(&graphs, "one").unwrap_err().contains("max_graphs"));
}
