//! INDEX-15: `code-atlas check` proves that edits keep the graph equal to a full rebuild.
use code_atlas::{
    analyzer::{AnalysisOptions, LanguagePlugin, PluginRegistry, SourceFile},
    config::Config,
    consistency::{check, CheckOptions, Outcome},
    domain::{Edge, GraphSnapshot, Node, SourceSpan},
    repository::{MemoryRepository, Repository},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
mod common;

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, source) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    dir
}
fn config(root: &Path) -> Config {
    Config::from_map(&BTreeMap::from([
        ("ATLAS_PROJECT_ROOT".into(), root.display().to_string()),
        ("ATLAS_DATABASE_URL".into(), "dbname=test".into()),
        ("ATLAS_AGENT_TOKEN".into(), "agent".into()),
        ("ATLAS_REVIEW_TOKEN".into(), "reviewer".into()),
        (
            "ATLAS_LANGUAGE_PLUGINS".into(),
            "[\"php\",\"pgsql\"]".into(),
        ),
        ("ATLAS_FRAMEWORK_PLUGINS".into(), "[\"yii2\"]".into()),
        (
            "ATLAS_DECLARATION_PATHS".into(),
            "[\"vendor/yiisoft\"]".into(),
        ),
    ]))
    .unwrap()
}
fn run(root: &Path, options: CheckOptions) -> Result<Outcome, String> {
    check(&config(root), options, &mut |line| eprintln!("{line}"))
}

#[test]
fn edits_of_a_yii_project_keep_the_graph_complete() {
    let dir = project(common::FILES);
    let outcome = run(
        dir.path(),
        CheckOptions {
            files: 100,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        outcome.differences.is_empty(),
        "{}",
        outcome.differences.join("\n")
    );
    assert!(outcome.edits > 20, "{} edits", outcome.edits);
    for (path, source) in common::FILES {
        let stored = fs::read_to_string(dir.path().join(path)).unwrap();
        assert_eq!(&stored, source, "{path} belongs to the user");
    }
}

/// Loses an edge whenever the analysis is not a full one.
struct Forgetful;
impl LanguagePlugin for Forgetful {
    fn id(&self) -> &'static str {
        "php"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["php"]
    }
    fn analyze(
        &self,
        files: &[SourceFile],
        options: &AnalysisOptions,
    ) -> Result<GraphSnapshot, String> {
        if let Some(context) = &options.incremental {
            context.record(Some(context.changed.clone()));
        }
        let mut graph = GraphSnapshot::default();
        for file in files {
            let span = SourceSpan {
                path: file.path.clone(),
                start_line: 1,
                end_line: 1,
            };
            let id = format!("class:{}", file.path);
            graph.nodes.push(Node {
                id: id.clone(),
                kind: "class".into(),
                name: file.path.clone(),
                qualified_name: file.path.clone(),
                span: span.clone(),
                metadata: json!({}),
                trust: 1,
                revision: 0,
            });
            if options.incremental.is_none() {
                graph.edges.push(Edge {
                    id: format!("edge:{id}"),
                    kind: "calls".into(),
                    from: id.clone(),
                    to: Some(id),
                    span,
                    metadata: json!({}),
                    trust: 1,
                    revision: 0,
                });
            }
        }
        Ok(graph)
    }
}

#[test]
fn a_lost_edge_is_reported_with_its_edit_and_id() {
    let dir = project(&[("A.php", "<?php\nclass A {}\n")]);
    let mut config = config(dir.path());
    config.language_plugins = vec!["php".into()];
    config.framework_plugins = Vec::new();
    let options = CheckOptions {
        plugins: || PluginRegistry::new(vec![Box::new(Forgetful)], Vec::new()).unwrap(),
        ..Default::default()
    };
    let outcome = check(&config, options, &mut |_| {}).unwrap();
    let report = outcome.differences.join("\n");
    assert!(
        report.contains("shifted lines: 1 × missing edge `calls`, e.g. edge:class:A.php (A.php:1)"),
        "{report}"
    );
}

#[test]
fn a_used_database_is_refused() {
    let dir = project(&[("A.php", "<?php\nclass A {}\n")]);
    let mut repository = MemoryRepository::new();
    repository
        .put_node(&Node {
            id: "class:Kept".into(),
            kind: "class".into(),
            name: "Kept".into(),
            qualified_name: "Kept".into(),
            span: SourceSpan {
                path: "Kept.php".into(),
                start_line: 1,
                end_line: 1,
            },
            metadata: json!({}),
            trust: 1,
            revision: 1,
        })
        .unwrap();
    let options = CheckOptions {
        repository: Some(Box::new(repository)),
        ..Default::default()
    };
    let error = run(dir.path(), options).unwrap_err();
    assert!(error.contains("already holds a graph"), "{error}");
}

#[test]
fn the_fixture_covers_every_kind_of_edit() {
    let dir = project(common::FILES);
    let mut lines = Vec::new();
    check(&config(dir.path()), CheckOptions::default(), &mut |line| {
        lines.push(line)
    })
    .unwrap();
    let kinds: BTreeSet<&str> = lines
        .iter()
        .filter_map(|l| l.split(' ').next())
        .filter(|w| w.chars().next().is_some_and(char::is_uppercase))
        .collect();
    assert_eq!(kinds.len(), 6, "{kinds:?}");
}
