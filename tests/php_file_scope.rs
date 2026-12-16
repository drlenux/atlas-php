//! File scope of views and class files: line comments, declarations, diagnostics
//! (PHP-FINE-03, PHP-FINE-04, PLUGIN-27, PLUGIN-28).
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

fn analyze(files: &[SourceFile]) -> GraphSnapshot {
    PhpLanguagePlugin
        .analyze(files, &AnalysisOptions::default())
        .unwrap()
}

fn limitations(graph: &GraphSnapshot) -> Vec<&str> {
    graph
        .diagnostics
        .iter()
        .filter(|d| d.code == "analysis_limitation")
        .map(|d| d.message.as_str())
        .collect()
}

/// `(commented, expression)` of the call sites, sorted.
fn calls(graph: &GraphSnapshot) -> Vec<(bool, &str)> {
    let mut found: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "call_site")
        .map(|n| {
            (
                n.metadata["commented"] == true,
                n.metadata["expression"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    found.sort();
    found
}

#[test]
fn line_comment_ends_before_the_closing_tag() {
    for marker in ["//", "#"] {
        let graph = analyze(&[file(
            "views/_search.php",
            format!(
                "<?php\n$form = 1;\n?>\n<p>\n<?php {marker} echo $form->a() ?>\n<?= $form->b() ?>\n</p>\n"
            ),
        )]);
        assert_eq!(limitations(&graph), Vec::<&str>::new(), "{marker}");
        let calls = calls(&graph);
        assert_eq!(calls.len(), 2, "{marker}: {calls:?}");
        assert!(
            !calls[0].0 && calls[0].1.contains("$form->b()"),
            "{calls:?}"
        );
        assert!(calls[1].0 && calls[1].1.contains("$form->a()"), "{calls:?}");
        assert!(!calls[1].1.contains("?>"), "{calls:?}");
    }
}

#[test]
fn block_comment_keeps_the_closing_tag_and_text_after_a_comment_is_html() {
    let graph = analyze(&[file(
        "views/a.php",
        "<?php /* ?> $x->no() <?php */ $y->yes(); // end ?> it's $html->text() <?= $z->yes() ?>\n",
    )]);
    assert_eq!(limitations(&graph), Vec::<&str>::new());
    let live: Vec<_> = calls(&graph).into_iter().filter(|c| !c.0).collect();
    assert_eq!(live.len(), 2, "{live:?}");
}

#[test]
fn modified_class_declarations_are_not_file_scope_code() {
    for modifiers in [
        "final ",
        "abstract ",
        "final readonly ",
        "readonly ",
        "#[Audited('x')]\nfinal ",
        "/** @method int total() */\n",
        "",
    ] {
        let graph = analyze(&[file(
            "pay.php",
            format!(
                "<?php\nnamespace App;\n{modifiers}class Pay\n{{\n  public const OK = 'ok';\n  \
                 private const ALL = [self::OK];\n  function run($a) {{ return $a->go(self::OK); }}\n}}\n\
                 $after->call();\n"
            ),
        )]);
        assert_eq!(limitations(&graph), Vec::<&str>::new(), "{modifiers}");
        let in_file: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| {
                n.id.contains(":function:file:")
                    && n.metadata["commented"] != true
                    && n.span.start_line < 9 + modifiers.matches('\n').count()
            })
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(in_file, Vec::<&str>::new(), "{modifiers}");
        assert!(
            graph
                .nodes
                .iter()
                .any(|n| n.kind == "call_site" && n.id.contains(":function:file:")),
            "{modifiers}: code after the class is analyzed"
        );
    }
}

#[test]
fn same_class_in_two_files_is_skipped_in_both() {
    let source = "<?php\nnamespace App;\nclass Pay extends Base\n{\n  public $a = 1;\n}\n";
    let graph = analyze(&[file("a/Pay.php", source), file("b/Pay.php", source)]);
    assert_eq!(limitations(&graph), Vec::<&str>::new());
}

#[test]
fn unknown_expression_message_is_one_short_line() {
    let rows = "    'ключ' => 1,\n".repeat(300);
    let graph = analyze(&[file(
        "a.php",
        format!("<?php\nfunction f() {{\n  $x = &$map[[\n{rows}  ]];\n  return 1;\n}}\n"),
    )]);
    let messages = limitations(&graph);
    assert!(!messages.is_empty());
    for message in messages {
        assert!(!message.contains('\n'), "{message}");
        assert!(message.len() < 220, "{} bytes", message.len());
    }
}

/// Relative to the same statements analyzed without the library: see `php_comments.rs`.
#[test]
fn statement_cost_does_not_depend_on_the_rest_of_the_project() {
    let library: String = (0..40_000)
        .map(|i| format!("function lib_{i}() {{ return {i}; }}\n"))
        .collect();
    let options = AnalysisOptions {
        declaration_paths: vec!["vendor".into()],
        ..AnalysisOptions::default()
    };
    let measure = |statements: usize| -> Duration {
        let files = [
            file("vendor/lib.php", format!("<?php\n{library}")),
            file(
                "app.php",
                format!(
                    "<?php\nfunction app() {{\n{}return 1;\n}}\n",
                    "$a = 1;\n".repeat(statements)
                ),
            ),
        ];
        let started = Instant::now();
        PhpLanguagePlugin.analyze(&files, &options).unwrap();
        started.elapsed()
    };
    let few = measure(1);
    let many = measure(3_000);
    eprintln!("1 statement {few:?}, 3000 statements {many:?}");
    assert!(
        many < few * 4,
        "1 statement {few:?}, 3000 statements {many:?}"
    );
}
