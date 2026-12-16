//! Commented PHP code belongs to the innermost function body (PHP-FINE-02, PHP-FINE-03).
use code_atlas::{
    analyzer::{AnalysisOptions, LanguagePlugin, SourceFile},
    domain::GraphSnapshot,
    plugins::php::PhpLanguagePlugin,
};
use std::time::{Duration, Instant};

fn file(path: &str, source: impl Into<std::sync::Arc<str>>) -> SourceFile {
    SourceFile {
        path: path.into(),
        source: source.into(),
    }
}

/// `(owner id, commented expression)` of every commented occurrence, sorted.
fn commented(graph: &GraphSnapshot) -> Vec<(String, String)> {
    let mut found: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.metadata["commented"] == true)
        .map(|n| {
            let owner = graph
                .edges
                .iter()
                .find(|e| e.kind == "contains" && e.to.as_deref() == Some(n.id.as_str()))
                .unwrap_or_else(|| panic!("no owner for {}", n.id));
            (
                owner.from.clone(),
                n.metadata["expression"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    found.sort();
    found
}

fn analyze(source: &str) -> GraphSnapshot {
    PhpLanguagePlugin
        .analyze(&[file("pay.php", source)], &AnalysisOptions::default())
        .unwrap()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(owner, text)| ((*owner).to_owned(), (*text).to_owned()))
        .collect()
}

#[test]
fn comments_next_to_the_braces_belong_to_the_method() {
    let graph = analyze(
        "<?php
namespace App;
class Pay {
  function run() { // $this->first->call();
    return 1;
    // $this->last->call();
  }
}
",
    );
    assert_eq!(
        commented(&graph),
        pairs(&[
            ("method:App\\Pay::run", "$this->first->call()"),
            ("method:App\\Pay::run", "$this->last->call()"),
        ])
    );
}

#[test]
fn comment_only_body_owns_its_comment() {
    let graph = analyze(
        "<?php
class Pay {
  function run() {
    // $this->wallet->charge(1);
  }
}
",
    );
    assert_eq!(
        commented(&graph),
        pairs(&[("method:Pay::run", "$this->wallet->charge(1)")])
    );
}

#[test]
fn nested_bodies_and_file_scope_keep_their_own_comments() {
    let graph = analyze(
        "<?php
$a = 1;
// $file->scope();
class Pay {
  function run() {
    // $outer->before();
    $f = function () { // $inner->edge();
    };
    // $outer->after();
    return $f;
  }
  // $between->methods();
  function next() { return 2; }
}
",
    );
    let found = commented(&graph);
    let owners = |text: &str| -> Vec<&str> {
        found
            .iter()
            .filter(|(_, expression)| expression == text)
            .map(|(owner, _)| owner.as_str())
            .collect()
    };
    assert_eq!(owners("$file->scope()"), ["function:file:pay.php"]);
    assert_eq!(owners("$between->methods()"), ["function:file:pay.php"]);
    assert_eq!(owners("$outer->before()"), ["method:Pay::run"]);
    assert_eq!(owners("$outer->after()"), ["method:Pay::run"]);
    let inner = owners("$inner->edge()");
    assert_eq!(inner.len(), 1, "{found:#?}");
    assert!(
        inner[0].starts_with("function:method:Pay::run:"),
        "{inner:?}"
    );
    assert_eq!(found.len(), 5, "{found:#?}");
}

/// The bound is relative to the same project without comments, so a slow machine does not
/// matter. With a scan of all project functions per comment the ratio was far above it.
#[test]
fn comment_cost_does_not_depend_on_the_rest_of_the_project() {
    let library: String = (0..40_000)
        .map(|i| format!("function lib_{i}() {{ return {i}; }}\n"))
        .collect();
    let body = |line: &str| {
        format!(
            "<?php\nfunction app() {{\n$a = 1;\n{}return $a;\n}}\n",
            line.repeat(3_000)
        )
    };
    let options = AnalysisOptions {
        declaration_paths: vec!["vendor".into()],
        ..AnalysisOptions::default()
    };
    let measure = |source: String| -> Duration {
        let files = [
            file("vendor/lib.php", format!("<?php\n{library}")),
            file("app.php", source),
        ];
        let started = Instant::now();
        PhpLanguagePlugin.analyze(&files, &options).unwrap();
        started.elapsed()
    };
    let plain = measure(body("\n"));
    let with_comments = measure(body("// plain words\n"));
    eprintln!("plain {plain:?}, with comments {with_comments:?}");
    assert!(
        with_comments < plain * 4,
        "plain {plain:?}, with comments {with_comments:?}"
    );
}
