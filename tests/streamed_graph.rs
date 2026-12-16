//! INDEX-12: spilling occurrences to disk must not change the graph.
use code_atlas::{
    analyzer::{AnalysisOptions, SourceFile},
    domain::{Area, Diagnostic, Edge, GraphSnapshot, Node},
    memory_budget::{MemoryBudget, Pressure},
};
use serde::de::DeserializeOwned;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

mod common;
use common::FILES;

fn analyze(pressure: Pressure) -> GraphSnapshot {
    let files: Vec<_> = FILES
        .iter()
        .map(|(path, source)| SourceFile {
            path: (*path).into(),
            source: (*source).into(),
        })
        .collect();
    let options = AnalysisOptions {
        declaration_paths: vec!["vendor/yiisoft".into()],
        areas: vec![Area {
            prefix: "admin".into(),
            paths: vec!["admin".into()],
            shared: false,
        }],
        memory: MemoryBudget {
            forced: Some(pressure),
            ..Default::default()
        },
        ..AnalysisOptions::default()
    };
    code_atlas::plugins::registry()
        .analyze(
            &files,
            &["php".into(), "pgsql".into()],
            &["yii2".into()],
            &options,
        )
        .unwrap()
}

/// What publication stores: the last version of every ID, memory after disk.
fn published<T: DeserializeOwned + Clone>(
    spill: Option<&Path>,
    file: &str,
    memory: &[T],
    id: impl Fn(&T) -> &str,
) -> BTreeMap<String, T> {
    let mut rows = BTreeMap::new();
    if let Some(dir) = spill {
        for line in fs::read_to_string(dir.join(file)).unwrap().lines() {
            let row: T = serde_json::from_str(line).unwrap();
            rows.insert(id(&row).to_owned(), row);
        }
    }
    for row in memory {
        rows.insert(id(row).to_owned(), row.clone());
    }
    rows
}

#[test]
fn graph_does_not_depend_on_spilling() {
    let memory = analyze(Pressure::Low);
    assert!(memory.spill_dir.is_none());
    let streamed = analyze(Pressure::Critical);
    let dir = streamed
        .spill_dir
        .clone()
        .expect("occurrences were spilled");
    let nodes = |g: &GraphSnapshot| -> BTreeMap<String, Node> {
        published(g.spill_dir.as_deref(), "nodes.jsonl", &g.nodes, |n| &n.id)
    };
    let edges = |g: &GraphSnapshot| -> BTreeMap<String, Edge> {
        published(g.spill_dir.as_deref(), "edges.jsonl", &g.edges, |e| &e.id)
    };
    let diagnostics = |g: &GraphSnapshot| -> BTreeSet<String> {
        g.diagnostics.iter().map(|d| format!("{d:?}")).collect()
    };
    // The fixture must exercise what used to be lost.
    let expected = edges(&memory);
    let has = |test: &dyn Fn(&Edge) -> bool| expected.values().any(test);
    assert!(has(
        &|e| e.metadata["framework_evidence"] == "behavior_or_accessor"
    ));
    assert!(has(&|e| e.metadata["framework_evidence"] == "event_trigger"));
    assert!(has(&|e| e.metadata["framework_evidence"] == "layout"));
    assert!(has(&|e| e.kind == "dispatches"));
    assert!(has(&|e| e.kind == "provides"));
    assert!(has(&|e| e.metadata["column_type"] == "numeric(8,2)"));
    let component = |d: &Diagnostic| d.code == "unknown_component";
    assert!(memory.diagnostics.iter().any(component));

    let (left, right) = (nodes(&memory), nodes(&streamed));
    for (id, node) in &left {
        assert_eq!(Some(node), right.get(id), "node {id}");
    }
    assert_eq!(left.len(), right.len());
    let right = edges(&streamed);
    for (id, edge) in &expected {
        assert_eq!(Some(edge), right.get(id), "edge {id}");
    }
    assert_eq!(expected.len(), right.len());
    assert_eq!(diagnostics(&memory), diagnostics(&streamed));
    fs::remove_dir_all(dir).unwrap();
}
