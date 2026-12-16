//! Operand signs and mixed `if` syntax (PLUGIN-29, PLUGIN-30).
use code_atlas::{
    analyzer::{AnalysisOptions, LanguagePlugin, SourceFile},
    domain::{GraphSnapshot, Node},
    plugins::php::PhpLanguagePlugin,
};

fn analyze(source: &str) -> GraphSnapshot {
    PhpLanguagePlugin
        .analyze(
            &[SourceFile {
                path: "a.php".into(),
                source: source.into(),
            }],
            &AnalysisOptions::default(),
        )
        .unwrap()
}

fn assert_no_limitations(graph: &GraphSnapshot, source: &str) {
    let found: Vec<_> = graph
        .diagnostics
        .iter()
        .filter(|d| d.code == "analysis_limitation" || d.code == "parse_error")
        .map(|d| &d.message)
        .collect();
    assert!(found.is_empty(), "{source}: {found:?}");
}

/// The only call site of `->{member}()`.
fn call<'a>(graph: &'a GraphSnapshot, member: &str, source: &str) -> &'a Node {
    let found: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "call_site" && n.metadata["member_name"] == member)
        .collect();
    assert_eq!(found.len(), 1, "{member} in {source}: {found:#?}");
    found[0]
}

#[test]
fn sign_after_an_operator_belongs_to_the_operand() {
    for expression in [
        "($a->left() * -1) + $b->right()",
        "$a->left() * -$b->right()",
        "$a->left() / +$b->right()",
        "$a->left() % -$b->right() - 1",
        "$a->left() - -$b->right()",
        "$a->left() . -$b->right()",
        "$a->left() == -$b->right()",
        "(int) -$b->right() + $a->left()",
        "$a->left() * (int) -$b->right()",
        "!-$a->left() && $b->right()",
        "$a->left() ? -$b->right() : -1",
        "-$a->left() - $b->right()",
    ] {
        let source = format!("<?php\nfunction f($a, $b) {{ $x = {expression}; return $x; }}\n");
        let graph = analyze(&source);
        assert_no_limitations(&graph, &source);
        call(&graph, "left", &source);
        call(&graph, "right", &source);
    }
}

#[test]
fn nested_else_does_not_end_the_colon_branch() {
    for nested in [
        "if ($b) { ?><?= $v->one() ?><?php } else { ?><?= $v->two() ?><?php }",
        "if ($b) { $v->one(); } elseif ($c) { $v->two(); }",
        "if ($b) { $v->one(); } else if ($c) { $v->two(); }",
        "if ($b) $v->one(); else $v->two();",
        "if ($b): $v->one(); else: $v->two(); endif;",
    ] {
        let source = format!(
            "<?php $v = 1; ?>\n<?php if ($a) : ?>\n<?php {nested} ?>\n<?= $v->three() ?>\n\
             <?php else : ?>\n<?= $v->four() ?>\n<?php endif; ?>\n<?= $v->five() ?>\n"
        );
        let graph = analyze(&source);
        assert_no_limitations(&graph, &source);
        let conditions =
            |member: &str| call(&graph, member, &source).metadata["conditions"].to_string();
        for member in ["one", "two", "three"] {
            let found = conditions(member);
            assert!(
                found.contains("$a") && !found.contains("!($a)"),
                "{member}: {found}"
            );
        }
        assert!(conditions("four").contains("!($a)"), "{source}");
        assert!(!conditions("three").contains("$b"), "{source}");
        assert_eq!(conditions("five"), "[]", "{source}");
    }
}

#[test]
fn colon_chain_keeps_its_own_branches() {
    let source =
        "<?php if ($a): $v->one(); elseif ($b): $v->two(); else: $v->three(); endif; $v->four();";
    let graph = analyze(source);
    assert_no_limitations(&graph, source);
    let conditions = |member: &str| call(&graph, member, source).metadata["conditions"].to_string();
    assert!(conditions("two").contains("!($a)") && conditions("two").contains("$b"));
    assert!(conditions("three").contains("!($b)"));
    assert_eq!(conditions("four"), "[]");
}
