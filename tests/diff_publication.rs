//! INDEX-11: a full streamed publication writes the difference and respects trust.
use code_atlas::domain::*;
use code_atlas::graph_spill::GraphSpill;
use code_atlas::repository::{MemoryRepository, Repository};
use code_atlas::service::AtlasService;
use serde_json::json;
use std::collections::BTreeMap;

const PATH: &str = "src/Test.php";

fn span(path: &str) -> SourceSpan {
    SourceSpan {
        path: path.into(),
        start_line: 1,
        end_line: 2,
    }
}
fn node(id: &str, body: &str) -> Node {
    node_at(id, body, PATH)
}
fn node_at(id: &str, body: &str, path: &str) -> Node {
    Node {
        id: id.into(),
        kind: "method".into(),
        name: id.into(),
        qualified_name: id.into(),
        span: span(path),
        metadata: json!({"fingerprint": body}),
        trust: 1,
        revision: 0,
    }
}
fn edge(id: &str, from: &str, to: &str) -> Edge {
    Edge {
        id: id.into(),
        kind: "calls".into(),
        from: from.into(),
        to: Some(to.into()),
        span: span(PATH),
        metadata: json!({"fingerprint": id}),
        trust: 1,
        revision: 0,
    }
}
/// Both routes of a large publication: a streamed graph and an in-memory one whose scope
/// is too wide to load the previous facts.
#[derive(Clone, Copy)]
enum Route {
    Spilled,
    Wide,
}
fn on_both_routes(scenario: impl Fn(Route)) {
    scenario(Route::Spilled);
    scenario(Route::Wide);
}
fn publish(
    route: Route,
    s: &mut AtlasService,
    nodes: &[Node],
    edges: &[Edge],
    removed: &[&str],
) -> IndexReport {
    let mut paths: Vec<String> = nodes.iter().map(|n| n.span.path.clone()).collect();
    paths.push(PATH.into());
    let removed: Vec<String> = removed.iter().map(|p| p.to_string()).collect();
    if let Route::Wide = route {
        paths.extend((0..300).map(|i| format!("src/Empty{i}.php")));
        let graph = GraphSnapshot {
            nodes: nodes.to_vec(),
            edges: edges.to_vec(),
            ..Default::default()
        };
        return s.index(graph, paths, removed, &BTreeMap::new()).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let mut spill = GraphSpill::open(dir.path().to_path_buf()).unwrap();
    spill.append_nodes(nodes.iter().cloned()).unwrap();
    spill.append_edges(edges.iter().cloned()).unwrap();
    spill.finish().unwrap();
    let report = s
        .index_spilled(dir.path(), vec![], paths, removed, &BTreeMap::new())
        .unwrap();
    report
}
fn service() -> AtlasService {
    AtlasService::new(Box::new(MemoryRepository::new()))
}
fn graph(s: &mut AtlasService, root: &str) -> GraphContext {
    s.context(root, 2, 100).unwrap()
}
fn stored(s: &mut AtlasService, id: &str) -> Option<Node> {
    s.search(id, 100).unwrap().into_iter().find(|n| n.id == id)
}
fn stored_edge(s: &mut AtlasService, root: &str, id: &str) -> Option<Edge> {
    graph(s, root).edges.into_iter().find(|e| e.id == id)
}

#[test]
fn unchanged_objects_keep_their_revision() {
    on_both_routes(|route| {
        let mut s = service();
        let nodes = [node("a", "1"), node("b", "1")];
        let edges = [edge("e", "a", "b")];
        publish(route, &mut s, &nodes, &edges, &[]);
        let report = publish(route, &mut s, &nodes, &edges, &[]);
        assert_eq!((report.nodes, report.edges), (2, 1));
        assert_eq!((report.deleted_nodes, report.deleted_edges), (0, 0));
        assert_eq!(stored(&mut s, "a").unwrap().revision, 1);
        assert_eq!(stored_edge(&mut s, "a", "e").unwrap().revision, 1);
    });
}

#[test]
fn changed_objects_are_rewritten_and_missing_ones_deleted() {
    on_both_routes(|route| {
        let mut s = service();
        publish(
            route,
            &mut s,
            &[node("a", "1"), node("b", "1"), node("c", "1")],
            &[edge("ab", "a", "b"), edge("ac", "a", "c")],
            &[],
        );
        let report = publish(
            route,
            &mut s,
            &[node("a", "2"), node("b", "1")],
            &[edge("ab", "a", "b")],
            &[],
        );
        assert_eq!((report.deleted_nodes, report.deleted_edges), (1, 1));
        let a = stored(&mut s, "a").unwrap();
        assert_eq!(
            (a.revision, a.metadata["fingerprint"].as_str()),
            (2, Some("2"))
        );
        assert_eq!(stored(&mut s, "b").unwrap().revision, 1);
        assert!(stored(&mut s, "c").is_none());
        let context = graph(&mut s, "a");
        assert_eq!(context.edges.len(), 1);
        assert_eq!(context.edges[0].revision, 1);
    });
}

#[test]
fn edge_to_a_vanished_node_is_reported_not_stored() {
    on_both_routes(|route| {
        let mut s = service();
        publish(
            route,
            &mut s,
            &[node("a", "1"), node("c", "1")],
            &[edge("ac", "a", "c")],
            &[],
        );
        let report = publish(
            route,
            &mut s,
            &[node("a", "1")],
            &[edge("ac", "a", "c")],
            &[],
        );
        assert_eq!((report.edges, report.diagnostics), (0, 1));
        assert!(graph(&mut s, "a").edges.is_empty());
    });
}

fn approve_target(s: &mut AtlasService, to: &str) {
    let correction = s
        .correct("edge", "e", 1, json!({"to": to}), "real target")
        .unwrap();
    s.review(&correction.id, correction.revision, true).unwrap();
}

#[test]
fn approved_edge_survives_a_contradicting_full_publication() {
    on_both_routes(|route| {
        let mut s = service();
        let nodes = [node("a", "1"), node("b", "1"), node("c", "1")];
        let edges = [edge("e", "a", "b")];
        publish(route, &mut s, &nodes, &edges, &[]);
        approve_target(&mut s, "c");
        publish(route, &mut s, &nodes, &edges, &[]);
        let kept = stored_edge(&mut s, "a", "e").unwrap();
        assert_eq!((kept.to.as_deref(), kept.trust), (Some("c"), 3));
    });
}

#[test]
fn vanished_end_of_an_approved_edge_is_kept_with_a_diagnostic() {
    on_both_routes(|route| {
        let mut s = service();
        let edges = [edge("e", "a", "b")];
        publish(
            route,
            &mut s,
            &[node("a", "1"), node("b", "1"), node("c", "1")],
            &edges,
            &[],
        );
        approve_target(&mut s, "c");
        let report = publish(
            route,
            &mut s,
            &[node("a", "1"), node("b", "1")],
            &edges,
            &[],
        );
        assert_eq!((report.deleted_nodes, report.diagnostics), (0, 1));
        assert!(stored(&mut s, "c").is_some());
        assert_eq!(stored_edge(&mut s, "a", "e").unwrap().trust, 3);
    });
}

#[test]
fn removed_file_takes_the_end_of_an_approved_edge_with_it() {
    on_both_routes(|route| {
        let mut s = service();
        let edges = [edge("e", "a", "b")];
        let gone = "src/Gone.php";
        publish(
            route,
            &mut s,
            &[node("a", "1"), node("b", "1"), node_at("c", "1", gone)],
            &edges,
            &[],
        );
        approve_target(&mut s, "c");
        publish(
            route,
            &mut s,
            &[node("a", "1"), node("b", "1")],
            &edges,
            &[gone],
        );
        assert!(stored(&mut s, "c").is_none());
        let back = stored_edge(&mut s, "a", "e");
        assert!(back.is_none_or(|e| e.to.as_deref() == Some("b")));
    });
}

#[test]
fn storage_never_replaces_higher_trust() {
    let mut r = MemoryRepository::new();
    let mut approved = node("a", "approved");
    approved.trust = 3;
    approved.revision = 4;
    r.put_node(&approved).unwrap();
    assert_eq!(r.sync_nodes(&[node("a", "analyzer")]).unwrap(), 0);
    assert_eq!(r.node("a").unwrap().unwrap(), approved);
}

#[test]
fn only_the_last_version_of_a_repeated_object_is_stored() {
    let mut s = service();
    // Flow chunks reach the disk before enrichment completes the same node.
    let filler = |from: usize| (from..from + 400).map(|i| node(&format!("n{i}"), "1"));
    let nodes: Vec<Node> = std::iter::once(node("a", "draft"))
        .chain(filler(0))
        .chain([node("a", "final")])
        .collect();
    let edges = vec![edge("e", "a", "n1"), edge("e", "a", "n2")];
    for _ in 0..2 {
        let report = publish(Route::Spilled, &mut s, &nodes, &edges, &[]);
        assert_eq!((report.nodes, report.edges), (401, 1));
        let a = stored(&mut s, "a").unwrap();
        assert_eq!(
            (a.metadata["fingerprint"].as_str(), a.revision),
            (Some("final"), 1)
        );
        let e = stored_edge(&mut s, "a", "e").unwrap();
        assert_eq!((e.to.as_deref(), e.revision), (Some("n2"), 1));
    }
}

#[test]
fn edges_from_files_outside_the_scope_survive() {
    on_both_routes(|route| {
        let mut s = service();
        let outside = node_at("caller", "1", "src/Outside.php");
        let mut call = edge("e", "caller", "a");
        call.span = span("src/Outside.php");
        publish(route, &mut s, &[node("a", "1"), outside], &[call], &[]);
        // Only src/Test.php is published again; its node keeps the incoming call.
        publish(route, &mut s, &[node("a", "2")], &[], &[]);
        assert_eq!(stored(&mut s, "a").unwrap().revision, 2);
        assert!(stored_edge(&mut s, "a", "e").is_some());
    });
}
