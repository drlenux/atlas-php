//! Worktree graphs in a disposable PostgreSQL database (see `core_postgres.rs`).
use code_atlas::{
    domain::*, postgres::PostgresRepository, repository::Repository, service::AtlasService,
    worktree_graphs::WorktreeStore, worktree_store::PostgresWorktreeStore,
};
use serde_json::json;
use std::collections::BTreeMap;

const REASON: &str =
    "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database";

fn url() -> String {
    std::env::var("ATLAS_TEST_DATABASE_URL").expect(REASON)
}

fn main_graph() -> PostgresRepository {
    let mut main = PostgresRepository::connect(&url()).unwrap();
    main.migrate().unwrap();
    main
}

fn node(id: &str, name: &str) -> Node {
    Node {
        id: id.into(),
        kind: "method".into(),
        name: name.into(),
        qualified_name: format!("WorktreeFixture::{name}"),
        span: SourceSpan {
            path: "app/wt.php".into(),
            start_line: 1,
            end_line: 2,
        },
        metadata: json!({"quote":"it's"}),
        trust: 1,
        revision: 1,
    }
}

fn edge(id: &str, from: &str, to: &str) -> Edge {
    Edge {
        id: id.into(),
        kind: "calls".into(),
        from: from.into(),
        to: Some(to.into()),
        span: node("x", "x").span,
        metadata: json!({}),
        trust: 1,
        revision: 1,
    }
}

#[test]
#[ignore = "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
fn a_worktree_graph_is_an_isolated_copy_of_the_main_one() {
    let mut main = main_graph();
    let store = PostgresWorktreeStore::new(url());
    let id = "wt'; DROP SCHEMA public; --";
    store.remove(id).unwrap();
    main.put_nodes(&[node("wt-a", "a"), node("wt-b", "b")])
        .unwrap();
    main.put_edges(&[edge("wt-e", "wt-a", "wt-b")]).unwrap();
    main.set_meta("indexed_at", "1").unwrap();
    main.replace_source_files(&BTreeMap::from([("app/wt.php".into(), "hash".into())]))
        .unwrap();

    store.create(id).unwrap();
    assert!(store.stored().unwrap().contains(&id.to_owned()));
    let mut copy = store.open(id).unwrap();
    assert_eq!(
        copy.edge("wt-e").unwrap().unwrap().to.as_deref(),
        Some("wt-b")
    );
    assert_eq!(copy.source_files().unwrap()["app/wt.php"], "hash");
    assert_eq!(copy.meta("indexed_at").unwrap(), None, "not published yet");

    copy.begin().unwrap();
    copy.put_node(&node("wt-a", "changed")).unwrap();
    copy.delete_node("wt-b").unwrap();
    copy.commit().unwrap();
    assert_eq!(copy.node("wt-a").unwrap().unwrap().name, "changed");
    assert!(
        copy.edge("wt-e").unwrap().is_none(),
        "cascade inside the copy"
    );
    assert_eq!(main.node("wt-a").unwrap().unwrap().name, "a");
    assert!(main.edge("wt-e").unwrap().is_some());

    // Usage statistics are common: the reviewer sees deliveries of every checkout.
    let mut service = AtlasService::new(store.open(id).unwrap());
    let delivery = format!("wt-{}", std::process::id());
    service
        .record_delivery(&delivery, &["wt-a".into()], &[], 5)
        .unwrap();
    assert!(main.delivery(&delivery).unwrap().is_some());

    store.remove(id).unwrap();
    assert!(!store.stored().unwrap().contains(&id.to_owned()));
    assert!(
        store.open(id).is_err(),
        "never falls back to the main graph"
    );
    // A connection that outlived its graph cannot write into the main one.
    assert!(copy.begin().is_err());
    assert!(main.node("wt-a").unwrap().is_some());
}

#[test]
#[ignore = "requires ATLAS_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
fn the_copy_has_the_structure_of_the_migrated_schema() {
    main_graph();
    let store = PostgresWorktreeStore::new(url());
    store.remove("structure").unwrap();
    store.create("structure").unwrap();
    let (main, copy) = store.structures("structure").unwrap();
    assert!(
        main.iter().any(|line| line.contains("atlas_edges_from")),
        "{main:?}"
    );
    assert_eq!(main, copy);
    store.remove("structure").unwrap();
}
