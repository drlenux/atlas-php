//! Top-level keys in `**/config/params.php` → `config_key` nodes (searchable definitions).
use super::syntax::{self, Expression, Names};
use crate::analyzer::{AnalysisOptions, SourceFile};
use crate::domain::{GraphSnapshot, Node, SourceSpan};
use crate::plugins::php::tokens::tokenize;
use serde_json::json;
use std::collections::BTreeSet;

/// Index string keys of the top-level `return [ … ]` in Yii params config files.
pub(super) fn enrich_params(
    files: &[SourceFile],
    graph: &mut GraphSnapshot,
    options: &AnalysisOptions,
) -> Result<(), String> {
    options
        .progress
        .phase("analysis", "yii2_params", Some(files.len()), "files");
    let workers = options.workers.min(files.len().max(1)).max(1);
    options
        .progress
        .set_workers(workers.min(files.len().max(1)));
    let mut slots: Vec<Option<Result<Vec<Node>, String>>> = files.iter().map(|_| None).collect();
    crate::parallel::try_for_each_mut(
        &mut slots,
        workers,
        || (),
        |_, position, slot| {
            let file = &files[position];
            options.progress.work_started(&file.path);
            let outcome = scan_params_file(file, options);
            options.progress.work_finished(&file.path);
            *slot = Some(outcome);
            Ok(())
        },
    )?;
    let mut known: BTreeSet<String> = graph.nodes.iter().map(|n| n.id.clone()).collect();
    for slot in slots {
        for node in slot.expect("yii2 params worker filled its slot")? {
            if known.insert(node.id.clone()) {
                graph.nodes.push(node);
            }
        }
    }
    Ok(())
}

fn scan_params_file(file: &SourceFile, options: &AnalysisOptions) -> Result<Vec<Node>, String> {
    if !is_params_config(&file.path) {
        return Ok(Vec::new());
    }
    options.check(0)?;
    let tokens = tokenize(&file.source, options)?;
    let Some(array_tokens) = top_level_return_array(&tokens) else {
        return Ok(Vec::new());
    };
    let names = Names::default();
    let Ok(Expression::Array(items)) = syntax::expression(array_tokens, &names, options) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut local = BTreeSet::new();
    for (key, value) in items {
        let Some(key) = key.filter(|k| !k.is_empty()) else {
            continue;
        };
        let line = key_line(&tokens, &key).unwrap_or(1);
        let id = format!("config_key:params:{key}");
        if !local.insert(id.clone()) {
            continue;
        }
        let (value_expression, value_constant, value_type) = value_meta(&value);
        out.push(Node {
            id,
            kind: "config_key".into(),
            name: key.clone(),
            qualified_name: format!("params.{key}"),
            span: SourceSpan {
                path: file.path.clone(),
                start_line: line,
                end_line: line,
            },
            metadata: json!({
                "config": "params",
                "value_expression": value_expression,
                "value_constant": value_constant,
                "value_type": value_type,
            }),
            trust: 1,
            revision: 0,
        });
    }
    Ok(out)
}

fn is_params_config(path: &str) -> bool {
    let path = path.replace('\\', "/");
    path.ends_with("/config/params.php")
        || path.ends_with("/config/params-local.php")
        || path == "config/params.php"
        || path == "config/params-local.php"
}

fn top_level_return_array(
    tokens: &[crate::plugins::php::tokens::Token],
) -> Option<&[crate::plugins::php::tokens::Token]> {
    let return_at = tokens.iter().position(|t| t.is("return"))?;
    let start = return_at + 1;
    let open_tok = tokens.get(start)?;
    let open = if open_tok.text == "[" {
        start
    } else if open_tok.is("array") {
        start + 1
    } else {
        return None;
    };
    let close = syntax::closing(tokens, open)?;
    Some(&tokens[open..=close])
}

fn key_line(tokens: &[crate::plugins::php::tokens::Token], key: &str) -> Option<usize> {
    tokens.iter().find_map(|t| {
        let text = syntax::string(&t.text)?;
        (text == key).then_some(t.line)
    })
}

fn value_meta(value: &Expression) -> (Option<String>, Option<String>, Option<String>) {
    match value {
        Expression::Text(text) => (Some(format!("'{text}'")), None, Some("string".into())),
        Expression::Class(name) => (
            Some(format!("{name}::class")),
            Some(name.clone()),
            Some("class-string".into()),
        ),
        Expression::Array(_) => (Some("[…]".into()), None, Some("array".into())),
        Expression::Unknown => (None, None, None),
    }
}
