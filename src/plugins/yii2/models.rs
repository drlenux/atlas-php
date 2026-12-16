//! ActiveRecord `tableName()` → `maps_table`; attributes from `rules()` /
//! `behaviors()` → virtual properties + `maps_column` (columns need not be
//! declared as PHP properties).
use super::graph_index::GraphIndex;
use super::syntax::{self, Expression, Names};
use super::{method_source, Index, RELATION_BASES};
use crate::analyzer::{AnalysisOptions, SourceFile};
use crate::domain::{Edge, GraphSnapshot, Node, SourceSpan};
use crate::plugins::php::tokens::TokenKind;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub(super) struct AttrFact {
    name: String,
    evidence: &'static str,
    line: usize,
}

pub(super) struct TableLink {
    class_id: String,
    class_qn: String,
    class_path: String,
    class_line: usize,
    schema: String,
    table: String,
    attributes: Vec<AttrFact>,
}

/// Framework members so `$model->attr` resolves when the column is only in rules/behaviors.
pub(super) fn attribute_members(
    index: &Index<'_>,
    nodes: &[Node],
    files: &[SourceFile],
    options: &AnalysisOptions,
) -> Result<Vec<Node>, String> {
    let classes: Vec<&Node> = nodes.iter().filter(|n| n.kind == "class").collect();
    options.progress.phase(
        "analysis",
        "yii2_model_attributes",
        Some(classes.len()),
        "classes",
    );
    let workers = options.workers.min(classes.len().max(1)).max(1);
    options
        .progress
        .set_workers(workers.min(classes.len().max(1)));
    let existing: BTreeSet<String> = nodes
        .iter()
        .filter(|n| n.kind == "property")
        .map(|n| n.id.clone())
        .collect();
    let mut slots: Vec<Option<Result<Vec<Node>, String>>> = classes.iter().map(|_| None).collect();
    crate::parallel::try_for_each_mut(
        &mut slots,
        workers,
        || (),
        |_, position, slot| {
            let class = classes[position];
            options.progress.work_started(&class.span.path);
            let outcome = (|| {
                options.check(0)?;
                if options.declaration_only(&class.span.path)
                    || !is_active_record(index, &class.qualified_name)
                {
                    return Ok(Vec::new());
                }
                let mut local = Vec::new();
                let mut seen = BTreeSet::new();
                for attr in collect_attributes(class, files, index, options)? {
                    let id = format!("property:{}::${}", class.qualified_name, attr.name);
                    if existing.contains(&id) || !seen.insert(id.clone()) {
                        continue;
                    }
                    local.push(Node {
                        id,
                        kind: "property".into(),
                        name: format!("${}", attr.name),
                        qualified_name: format!("{}::${}", class.qualified_name, attr.name),
                        span: SourceSpan {
                            path: class.span.path.clone(),
                            start_line: attr.line.max(1),
                            end_line: attr.line.max(1),
                        },
                        metadata: json!({
                            "type_source": "framework",
                            "framework": "yii2",
                            "framework_evidence": attr.evidence,
                            "magic": true,
                            "access": "readwrite",
                            "ar_attribute": true,
                            "commented": false,
                        }),
                        trust: 1,
                        revision: 0,
                    });
                }
                Ok(local)
            })();
            options.progress.work_finished(&class.span.path);
            *slot = Some(outcome);
            Ok(())
        },
    )?;
    let mut out = Vec::new();
    let mut seen = existing;
    for slot in slots {
        for node in slot.expect("yii2 model_attributes worker filled its slot")? {
            if seen.insert(node.id.clone()) {
                out.push(node);
            }
        }
    }
    Ok(out)
}

pub(super) fn collect_table_links(
    files: &[SourceFile],
    graph: &GraphSnapshot,
    index: &Index<'_>,
    options: &AnalysisOptions,
) -> Result<Vec<TableLink>, String> {
    let classes: Vec<&Node> = graph.nodes.iter().filter(|n| n.kind == "class").collect();
    options.progress.phase(
        "analysis",
        "yii2_model_tables",
        Some(classes.len()),
        "classes",
    );
    let workers = options.workers.min(classes.len().max(1)).max(1);
    options
        .progress
        .set_workers(workers.min(classes.len().max(1)));
    let mut slots: Vec<Option<Result<Option<TableLink>, String>>> =
        classes.iter().map(|_| None).collect();
    crate::parallel::try_for_each_mut(
        &mut slots,
        workers,
        || (),
        |_, position, slot| {
            let class = classes[position];
            options.progress.work_started(&class.span.path);
            let outcome = (|| {
                options.check(graph.nodes.len() + graph.edges.len())?;
                if options.declaration_only(&class.span.path) {
                    return Ok(None);
                }
                if !is_active_record(index, &class.qualified_name) {
                    return Ok(None);
                }
                let (schema, table) = table_name_for(class, files, index).unwrap_or_else(|| {
                    let short = class
                        .qualified_name
                        .rsplit('\\')
                        .next()
                        .unwrap_or(&class.name);
                    ("public".into(), camel2id(short))
                });
                let attributes = collect_attributes(class, files, index, options)?;
                Ok(Some(TableLink {
                    class_id: class.id.clone(),
                    class_qn: class.qualified_name.clone(),
                    class_path: class.span.path.clone(),
                    class_line: class.span.start_line,
                    schema,
                    table,
                    attributes,
                }))
            })();
            options.progress.work_finished(&class.span.path);
            *slot = Some(outcome);
            Ok(())
        },
    )?;
    let mut links = Vec::new();
    for slot in slots {
        if let Some(link) = slot.expect("yii2 model_tables worker filled its slot")? {
            links.push(link);
        }
    }
    Ok(links)
}

pub(super) fn apply_table_links(graph: &mut GraphIndex<'_>, links: Vec<TableLink>) {
    for link in links {
        let table_id = format!("table:{}.{}", link.schema, link.table);
        ensure_table_node(graph, &link, &table_id);
        let maps_table = format!("edge:maps_table:{}:{table_id}", link.class_id);
        if !graph.has_edge(&maps_table) {
            graph.push_edge(Edge {
                id: maps_table,
                kind: "maps_table".into(),
                from: link.class_id.clone(),
                to: Some(table_id.clone()),
                span: span(&link),
                metadata: json!({
                    "framework": "yii2",
                    "framework_evidence": "tableName",
                    "schema": link.schema,
                    "table": link.table,
                    "resolution": "resolved",
                }),
                trust: 1,
                revision: 0,
            });
        }
        for attr in &link.attributes {
            let prop_id = format!("property:{}::${}", link.class_qn, attr.name);
            if !graph.has_node(&prop_id) {
                graph.push_node(Node {
                    id: prop_id.clone(),
                    kind: "property".into(),
                    name: format!("${}", attr.name),
                    qualified_name: format!("{}::${}", link.class_qn, attr.name),
                    span: SourceSpan {
                        path: link.class_path.clone(),
                        start_line: attr.line.max(1),
                        end_line: attr.line.max(1),
                    },
                    metadata: json!({
                        "type_source": "framework",
                        "framework": "yii2",
                        "framework_evidence": attr.evidence,
                        "magic": true,
                        "access": "readwrite",
                        "ar_attribute": true,
                        "commented": false,
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            let contains_prop = format!("edge:contains:{}:{prop_id}", link.class_id);
            if !graph.has_edge(&contains_prop) {
                graph.push_edge(Edge {
                    id: contains_prop,
                    kind: "contains".into(),
                    from: link.class_id.clone(),
                    to: Some(prop_id.clone()),
                    span: SourceSpan {
                        path: link.class_path.clone(),
                        start_line: attr.line.max(1),
                        end_line: attr.line.max(1),
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": attr.evidence,
                        "resolution": "resolved",
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            let column_id = format!("column:{}.{}.{}", link.schema, link.table, attr.name);
            if !graph.has_node(&column_id) {
                graph.push_node(Node {
                    id: column_id.clone(),
                    kind: "column".into(),
                    name: attr.name.clone(),
                    qualified_name: format!("{}.{}.{}", link.schema, link.table, attr.name),
                    span: SourceSpan {
                        path: link.class_path.clone(),
                        start_line: attr.line.max(1),
                        end_line: attr.line.max(1),
                    },
                    metadata: json!({
                        "schema": link.schema,
                        "table": link.table,
                        "framework": "yii2",
                        "framework_evidence": attr.evidence,
                        "commented": false,
                    }),
                    trust: 1,
                    revision: 0,
                });
                let contains_col = format!("edge:contains:{table_id}:{column_id}");
                if !graph.has_edge(&contains_col) {
                    graph.push_edge(Edge {
                        id: contains_col,
                        kind: "contains".into(),
                        from: table_id.clone(),
                        to: Some(column_id.clone()),
                        span: SourceSpan {
                            path: link.class_path.clone(),
                            start_line: attr.line.max(1),
                            end_line: attr.line.max(1),
                        },
                        metadata: json!({
                            "framework": "yii2",
                            "resolution": "resolved",
                        }),
                        trust: 1,
                        revision: 0,
                    });
                }
            }
            let maps_col = format!("edge:maps_column:{prop_id}:{column_id}");
            if !graph.has_edge(&maps_col) {
                graph.push_edge(Edge {
                    id: maps_col,
                    kind: "maps_column".into(),
                    from: prop_id,
                    to: Some(column_id),
                    span: SourceSpan {
                        path: link.class_path.clone(),
                        start_line: attr.line.max(1),
                        end_line: attr.line.max(1),
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": attr.evidence,
                        "schema": link.schema,
                        "table": link.table,
                        "column": attr.name,
                        "resolution": "resolved",
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
        }
    }
}

fn ensure_table_node(graph: &mut GraphIndex<'_>, link: &TableLink, table_id: &str) {
    if graph.has_node(table_id) {
        return;
    }
    let schema_id = format!("schema:{}", link.schema);
    if !graph.has_node(&schema_id) {
        graph.push_node(Node {
            id: schema_id.clone(),
            kind: "schema".into(),
            name: link.schema.clone(),
            qualified_name: link.schema.clone(),
            span: span(link),
            metadata: json!({
                "framework": "yii2",
                "commented": false,
            }),
            trust: 1,
            revision: 0,
        });
    }
    graph.push_node(Node {
        id: table_id.to_owned(),
        kind: "table".into(),
        name: link.table.clone(),
        qualified_name: format!("{}.{}", link.schema, link.table),
        span: span(link),
        metadata: json!({
            "schema": link.schema,
            "framework": "yii2",
            "framework_evidence": "tableName",
            "commented": false,
        }),
        trust: 1,
        revision: 0,
    });
    let contains_id = format!("edge:contains:{schema_id}:{table_id}");
    if !graph.has_edge(&contains_id) {
        graph.push_edge(Edge {
            id: contains_id,
            kind: "contains".into(),
            from: schema_id,
            to: Some(table_id.to_owned()),
            span: span(link),
            metadata: json!({
                "framework": "yii2",
                "resolution": "resolved",
            }),
            trust: 1,
            revision: 0,
        });
    }
}

fn span(link: &TableLink) -> SourceSpan {
    SourceSpan {
        path: link.class_path.clone(),
        start_line: link.class_line,
        end_line: link.class_line,
    }
}

fn is_active_record(index: &Index<'_>, class: &str) -> bool {
    RELATION_BASES.iter().any(|base| index.is_a(class, base)) || index.parent_unindexed(class)
}

fn collect_attributes(
    class: &Node,
    files: &[SourceFile],
    index: &Index<'_>,
    options: &AnalysisOptions,
) -> Result<Vec<AttrFact>, String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let push = |name: String,
                evidence: &'static str,
                line: usize,
                seen: &mut BTreeSet<String>,
                out: &mut Vec<AttrFact>| {
        if !is_attr_name(&name) || !seen.insert(name.clone()) {
            return;
        }
        out.push(AttrFact {
            name,
            evidence,
            line,
        });
    };
    if let Some(rules) = own_method(index, &class.qualified_name, "rules") {
        let body = method_source(rules, files);
        let base_line = method_body_line(rules, files);
        for (name, rel_line) in parse_rules_attributes(&body, &rules.metadata, options) {
            push(
                name,
                "rules",
                base_line.saturating_add(rel_line.saturating_sub(1)),
                &mut seen,
                &mut out,
            );
        }
    }
    if let Some(behaviors) = own_method(index, &class.qualified_name, "behaviors").or_else(|| {
        index
            .methods(&class.qualified_name, "behaviors")
            .into_iter()
            .next()
    }) {
        let body = method_source(behaviors, files);
        let base_line = method_body_line(behaviors, files);
        for (name, rel_line) in parse_behavior_attributes(&body, &behaviors.metadata, options) {
            push(
                name,
                "behaviors",
                base_line.saturating_add(rel_line.saturating_sub(1)),
                &mut seen,
                &mut out,
            );
        }
    }
    for (method_name, evidence) in [
        ("attributeLabels", "attribute_labels"),
        ("scenarios", "scenarios"),
    ] {
        if let Some(method) = own_method(index, &class.qualified_name, method_name) {
            let body = method_source(method, files);
            let base_line = method_body_line(method, files);
            let parsed = if method_name == "scenarios" {
                parse_scenario_attributes(&body, &method.metadata, options)
            } else {
                parse_label_attributes(&body, &method.metadata, options)
            };
            for (name, rel_line) in parsed {
                push(
                    name,
                    evidence,
                    base_line.saturating_add(rel_line.saturating_sub(1)),
                    &mut seen,
                    &mut out,
                );
            }
        }
    }
    Ok(out)
}

/// Mirror `sql_reads`/`sql_writes` onto mapped model properties (site → property).
pub(super) fn link_sql_sites_to_properties(graph: &mut GraphIndex<'_>) {
    let prop_for_column: BTreeMap<String, Vec<String>> = {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for edge in graph.edges.iter().filter(|e| e.kind == "maps_column") {
            if let Some(col) = edge.to.clone() {
                map.entry(col).or_default().push(edge.from.clone());
            }
        }
        map
    };
    let mut extras = Vec::new();
    for edge in graph
        .edges
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "sql_reads" | "sql_writes"))
    {
        let Some(col) = edge.to.as_deref() else {
            continue;
        };
        if !col.starts_with("column:") {
            continue;
        }
        let Some(props) = prop_for_column.get(col) else {
            continue;
        };
        for prop in props {
            let id = format!("edge:{}:{}:{}:prop", edge.kind, edge.from, prop);
            if graph.has_edge(&id) {
                continue;
            }
            let mut metadata = edge.metadata.clone();
            metadata["maps_column"] = json!(col);
            metadata["framework_evidence"] = json!("maps_column");
            extras.push(Edge {
                id,
                kind: edge.kind.clone(),
                from: edge.from.clone(),
                to: Some(prop.clone()),
                span: edge.span.clone(),
                metadata,
                trust: edge.trust,
                revision: edge.revision,
            });
        }
    }
    for edge in extras {
        graph.push_edge(edge);
    }
}

/// After `maps_table`, promote DDL/`sql` columns on the table into model attrs.
pub(super) fn apply_ddl_column_links(graph: &mut GraphIndex<'_>) {
    let maps: Vec<(String, String, String, usize)> = graph
        .edges
        .iter()
        .filter(|e| e.kind == "maps_table")
        .filter_map(|e| {
            Some((
                e.from.clone(),
                e.to.clone()?,
                e.span.path.clone(),
                e.span.start_line,
            ))
        })
        .collect();
    let mut columns_of: BTreeMap<String, Vec<(String, String)>> = maps
        .iter()
        .map(|(_, table_id, ..)| (table_id.clone(), Vec::new()))
        .collect();
    for edge in graph.edges.iter().filter(|e| e.kind == "contains") {
        let Some(columns) = columns_of.get_mut(&edge.from) else {
            continue;
        };
        let column = edge.to.as_deref().and_then(|id| graph.node(id));
        if let Some(node) = column.filter(|n| n.kind == "column") {
            columns.push((node.id.clone(), node.name.clone()));
        }
    }
    for (class_id, table_id, path, line) in maps {
        let class_qn = class_id
            .strip_prefix("class:")
            .unwrap_or(class_id.as_str())
            .to_owned();
        for (column_id, attr) in &columns_of[&table_id] {
            if !is_attr_name(attr) {
                continue;
            }
            let prop_id = format!("property:{class_qn}::${attr}");
            if !graph.has_node(&prop_id) {
                graph.push_node(Node {
                    id: prop_id.clone(),
                    kind: "property".into(),
                    name: format!("${attr}"),
                    qualified_name: format!("{class_qn}::${attr}"),
                    span: SourceSpan {
                        path: path.clone(),
                        start_line: line,
                        end_line: line,
                    },
                    metadata: json!({
                        "type_source": "framework",
                        "framework": "yii2",
                        "framework_evidence": "ddl_column",
                        "magic": true,
                        "access": "readwrite",
                        "ar_attribute": true,
                        "commented": false,
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            let contains_prop = format!("edge:contains:{class_id}:{prop_id}");
            if !graph.has_edge(&contains_prop) {
                graph.push_edge(Edge {
                    id: contains_prop,
                    kind: "contains".into(),
                    from: class_id.clone(),
                    to: Some(prop_id.clone()),
                    span: SourceSpan {
                        path: path.clone(),
                        start_line: line,
                        end_line: line,
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": "ddl_column",
                        "resolution": "resolved",
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            let maps_col = format!("edge:maps_column:{prop_id}:{column_id}");
            if !graph.has_edge(&maps_col) {
                graph.push_edge(Edge {
                    id: maps_col,
                    kind: "maps_column".into(),
                    from: prop_id,
                    to: Some(column_id.clone()),
                    span: SourceSpan {
                        path: path.clone(),
                        start_line: line,
                        end_line: line,
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": "ddl_column",
                        "column": attr,
                        "resolution": "resolved",
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
        }
    }
}

/// DDL columns live in the pgsql graph; AR properties live in the php graph.
/// Copy `type` onto the property, and onto `save()` writes, only after the languages merge.
pub(super) fn copy_column_types(graph: &mut GraphSnapshot) {
    let column_types: BTreeMap<String, String> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == "column")
        .filter_map(|node| {
            let ty = node.metadata["type"].as_str().filter(|ty| !ty.is_empty())?;
            Some((node.id.clone(), ty.to_owned()))
        })
        .collect();
    let prop_types: Vec<(String, String)> = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == "maps_column")
        .filter_map(|edge| {
            let ty = column_types.get(edge.to.as_deref()?)?;
            Some((edge.from.clone(), ty.clone()))
        })
        .collect();
    set_column_types(graph, prop_types);
    stamp_dirty_column_types(graph);
}

/// A `save()` write is only meaningful next to the DDL type: `numeric` comes back
/// as a string, `double precision` as a float, and strict dirty-checking treats them differently.
fn stamp_dirty_column_types(graph: &mut GraphSnapshot) {
    let types: BTreeMap<String, String> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == "property")
        .filter_map(|node| {
            let ty = node.metadata["column_type"].as_str()?;
            Some((node.id.clone(), ty.to_owned()))
        })
        .collect();
    let mut sites = Vec::new();
    for edge in graph.edges.iter_mut() {
        if edge.kind != "writes" || edge.metadata["persist"] != "changed_only" {
            continue;
        }
        let Some(prop) = edge.to.as_deref() else {
            continue;
        };
        let Some(ty) = types.get(prop) else {
            continue;
        };
        edge.metadata["column_type"] = json!(ty);
        sites.push((edge.from.clone(), ty.clone()));
    }
    set_column_types(graph, sites);
}

/// The last type given for a node wins.
fn set_column_types(graph: &mut GraphSnapshot, types: Vec<(String, String)>) {
    let types: BTreeMap<String, String> = types.into_iter().collect();
    for node in &mut graph.nodes {
        if let Some(ty) = types.get(&node.id) {
            node.metadata["column_type"] = json!(ty);
        }
    }
}

fn own_method<'a>(index: &'a Index<'_>, class: &str, name: &str) -> Option<&'a Node> {
    index.methods(class, name).into_iter().find(|m| {
        m.qualified_name
            .rsplit_once("::")
            .is_some_and(|(owner, _)| owner == class)
    })
}

fn method_body_line(method: &Node, files: &[SourceFile]) -> usize {
    // Prefer span start; absolute lines for AttrFact are approximate enough for outline.
    let _ = files;
    method.span.start_line.max(1)
}

fn parse_label_attributes(
    body: &str,
    metadata: &serde_json::Value,
    options: &AnalysisOptions,
) -> Vec<(String, usize)> {
    // attributeLabels(): keys are attribute names.
    parse_return_array_keys(body, metadata, options)
}

fn parse_scenario_attributes(
    body: &str,
    metadata: &serde_json::Value,
    options: &AnalysisOptions,
) -> Vec<(String, usize)> {
    // scenarios(): values are lists of attrs (optional leading '!').
    let Ok(tokens) = syntax::fragment(body, options) else {
        return Vec::new();
    };
    let names = Names::metadata(metadata);
    let mut out = Vec::new();
    let mut block_depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Symbol {
            match token.text.as_str() {
                "{" => block_depth += 1,
                "}" => block_depth = block_depth.saturating_sub(1),
                _ => {}
            }
        }
        if !token.is("return") || block_depth != 0 {
            continue;
        }
        let end = expression_end(&tokens, at + 1);
        let Ok(expr) = syntax::expression(&tokens[at + 1..end], &names, options) else {
            continue;
        };
        let Expression::Array(items) = expr else {
            continue;
        };
        for (_, value) in items {
            collect_scenario_attrs(&value, token.line, &mut out);
        }
    }
    out
}

fn collect_scenario_attrs(value: &Expression, line: usize, out: &mut Vec<(String, usize)>) {
    match value {
        Expression::Text(name) => {
            let name = name.trim_start_matches('!');
            if is_attr_name(name) {
                out.push((name.to_owned(), line));
            }
        }
        Expression::Array(items) => {
            for (_, v) in items {
                collect_scenario_attrs(v, line, out);
            }
        }
        _ => {}
    }
}

fn parse_return_array_keys(
    body: &str,
    metadata: &serde_json::Value,
    options: &AnalysisOptions,
) -> Vec<(String, usize)> {
    let Ok(tokens) = syntax::fragment(body, options) else {
        return Vec::new();
    };
    let names = Names::metadata(metadata);
    let mut out = Vec::new();
    let mut block_depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Symbol {
            match token.text.as_str() {
                "{" => block_depth += 1,
                "}" => block_depth = block_depth.saturating_sub(1),
                _ => {}
            }
        }
        if !token.is("return") || block_depth != 0 {
            continue;
        }
        let end = expression_end(&tokens, at + 1);
        let Ok(expr) = syntax::expression(&tokens[at + 1..end], &names, options) else {
            continue;
        };
        let Expression::Array(items) = expr else {
            continue;
        };
        for (key, _) in items {
            if let Some(name) = key {
                if is_attr_name(&name) {
                    out.push((name, token.line));
                }
            }
        }
    }
    out
}

fn parse_rules_attributes(
    body: &str,
    metadata: &serde_json::Value,
    options: &AnalysisOptions,
) -> Vec<(String, usize)> {
    let Ok(tokens) = syntax::fragment(body, options) else {
        return Vec::new();
    };
    let names = Names::metadata(metadata);
    let mut out = Vec::new();
    let mut block_depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Symbol {
            match token.text.as_str() {
                "{" => block_depth += 1,
                "}" => block_depth = block_depth.saturating_sub(1),
                _ => {}
            }
        }
        if !token.is("return") || block_depth != 0 {
            continue;
        }
        let end = expression_end(&tokens, at + 1);
        let Ok(expr) = syntax::expression(&tokens[at + 1..end], &names, options) else {
            continue;
        };
        let Expression::Array(rules) = expr else {
            continue;
        };
        for (_, rule) in rules {
            let Expression::Array(parts) = rule else {
                continue;
            };
            let Some((_, first)) = parts.iter().find(|(k, _)| k.is_none()) else {
                continue;
            };
            match first {
                Expression::Text(name) if is_attr_name(name) => {
                    out.push((name.clone(), token.line));
                }
                Expression::Array(attrs) => {
                    for (k, v) in attrs {
                        if k.is_some() {
                            continue;
                        }
                        if let Expression::Text(name) = v {
                            if is_attr_name(name) {
                                out.push((name.clone(), token.line));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

const BEHAVIOR_ATTR_KEYS: &[&str] = &[
    "createdAtAttribute",
    "updatedAtAttribute",
    "createdByAttribute",
    "updatedByAttribute",
    "deletedAtAttribute",
    "softDeleteAttribute",
    "attribute",
    "slugAttribute",
    "valueAttribute",
    "attributes",
];

fn parse_behavior_attributes(
    body: &str,
    metadata: &serde_json::Value,
    options: &AnalysisOptions,
) -> Vec<(String, usize)> {
    let Ok(tokens) = syntax::fragment(body, options) else {
        return Vec::new();
    };
    let names = Names::metadata(metadata);
    let mut out = Vec::new();
    let mut block_depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Symbol {
            match token.text.as_str() {
                "{" => block_depth += 1,
                "}" => block_depth = block_depth.saturating_sub(1),
                _ => {}
            }
        }
        if !token.is("return") || block_depth != 0 {
            continue;
        }
        let end = expression_end(&tokens, at + 1);
        let Ok(expr) = syntax::expression(&tokens[at + 1..end], &names, options) else {
            continue;
        };
        let Expression::Array(items) = expr else {
            continue;
        };
        for (_, item) in items {
            collect_behavior_item(&item, token.line, &mut out);
        }
    }
    out
}

fn collect_behavior_item(item: &Expression, line: usize, out: &mut Vec<(String, usize)>) {
    match item {
        Expression::Class(name) | Expression::Text(name) => {
            for def in behavior_defaults(name) {
                out.push(((*def).to_owned(), line));
            }
        }
        Expression::Array(cfg) => {
            let class_names = super::syntax::configured_class(item).names;
            let mut explicit = false;
            for (key, value) in cfg {
                let Some(key) = key.as_deref() else {
                    continue;
                };
                if !BEHAVIOR_ATTR_KEYS
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(key))
                {
                    continue;
                }
                explicit = true;
                push_attr_values(value, line, out);
            }
            if !explicit {
                for class in &class_names {
                    for def in behavior_defaults(class) {
                        out.push(((*def).to_owned(), line));
                    }
                }
            }
        }
        _ => {}
    }
}

fn push_attr_values(value: &Expression, line: usize, out: &mut Vec<(String, usize)>) {
    match value {
        Expression::Text(name) if is_attr_name(name) => out.push((name.clone(), line)),
        Expression::Array(items) => {
            for (key, v) in items {
                // event => 'attr' | ['a','b'] or list of attrs
                if key.is_some() {
                    push_attr_values(v, line, out);
                } else if let Expression::Text(name) = v {
                    if is_attr_name(name) {
                        out.push((name.clone(), line));
                    }
                } else {
                    push_attr_values(v, line, out);
                }
            }
        }
        _ => {}
    }
}

fn behavior_defaults(class: &str) -> &'static [&'static str] {
    let short = class.rsplit('\\').next().unwrap_or(class);
    let lower = short.to_ascii_lowercase();
    if lower.contains("timestampbehavior") {
        &["created_at", "updated_at"]
    } else if lower.contains("blameablebehavior") {
        &["created_by", "updated_by"]
    } else if lower.contains("softdelete") {
        &["deleted_at"]
    } else {
        &[]
    }
}

fn expression_end(tokens: &[crate::plugins::php::tokens::Token], mut at: usize) -> usize {
    let mut depth = 0usize;
    while at < tokens.len() {
        match tokens[at].text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                if depth == 0 {
                    return at;
                }
                depth = depth.saturating_sub(1);
            }
            "," | ";" if depth == 0 => return at,
            _ => {}
        }
        at += 1;
    }
    tokens.len()
}

fn table_name_for(
    class: &Node,
    files: &[SourceFile],
    index: &Index<'_>,
) -> Option<(String, String)> {
    let method = own_method(index, &class.qualified_name, "tableName")?;
    let body = method_source(method, files);
    parse_table_name_return(&body)
}

fn parse_table_name_return(body: &str) -> Option<(String, String)> {
    let trimmed = body.trim();
    let after_return = trimmed
        .find("return")
        .map(|i| trimmed[i + "return".len()..].trim_start())?;
    let lit = string_literal(after_return)?;
    normalize_yii_table(&lit)
}

fn string_literal(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let quote = *bytes.first()?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let mut out = String::new();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) == Some(&quote) {
                out.push(quote as char);
                i += 2;
                continue;
            }
            return Some(out);
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    None
}

fn normalize_yii_table(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.contains("{{") {
        let parts: Vec<String> = s
            .split('.')
            .map(|part| {
                part.trim()
                    .trim_start_matches("{{")
                    .trim_end_matches("}}")
                    .trim_start_matches('%')
                    .to_owned()
            })
            .filter(|p| !p.is_empty())
            .collect();
        return match parts.as_slice() {
            [table] => Some(("public".into(), table.clone())),
            [schema, table] => Some((schema.clone(), table.clone())),
            _ => None,
        };
    }
    if let Some((schema, table)) = s.split_once('.') {
        return Some((schema.to_owned(), table.to_owned()));
    }
    Some(("public".into(), s.to_owned()))
}

fn camel2id(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            for lower in c.to_lowercase() {
                out.push(lower);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn is_attr_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "required"
                | "string"
                | "integer"
                | "number"
                | "boolean"
                | "email"
                | "url"
                | "date"
                | "datetime"
                | "time"
                | "safe"
                | "unique"
                | "exist"
                | "compare"
                | "in"
                | "match"
                | "filter"
                | "trim"
                | "default"
                | "captcha"
                | "file"
                | "image"
                | "each"
                | "ip"
                | "class"
                | "on"
                | "except"
                | "when"
                | "skiponempty"
                | "skiponerror"
                | "message"
                | "targetclass"
                | "targetattribute"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// INDEX-10: attributes × graph size took minutes when every lookup walked the graph.
    #[test]
    fn table_links_scale_with_attributes_not_with_the_graph() {
        let mut graph = GraphSnapshot {
            nodes: (0..200_000)
                .map(|i| Node {
                    id: format!("method:Filler::m{i}"),
                    kind: "method".into(),
                    name: format!("m{i}"),
                    qualified_name: format!("Filler::m{i}"),
                    span: SourceSpan {
                        path: "Filler.php".into(),
                        start_line: 1,
                        end_line: 1,
                    },
                    metadata: json!({}),
                    trust: 1,
                    revision: 0,
                })
                .collect(),
            ..Default::default()
        };
        let links = || -> Vec<TableLink> {
            (0..1_000)
                .map(|class| TableLink {
                    class_id: format!("class:M{class}"),
                    class_qn: format!("M{class}"),
                    class_path: format!("M{class}.php"),
                    class_line: 1,
                    schema: "public".into(),
                    table: format!("t{class}"),
                    attributes: (0..20)
                        .map(|attr| AttrFact {
                            name: format!("a{attr}"),
                            evidence: "rules",
                            line: 1,
                        })
                        .collect(),
                })
                .collect()
        };
        let started = Instant::now();
        apply_table_links(&mut GraphIndex::new(&mut graph), links());
        assert!(started.elapsed() < Duration::from_secs(10));
        // schema + tables + (property, column) per attribute
        assert_eq!(graph.nodes.len(), 200_000 + 1 + 1_000 + 40_000);
        let edges = graph.edges.len();
        apply_table_links(&mut GraphIndex::new(&mut graph), links());
        assert_eq!(graph.nodes.len(), 241_001);
        assert_eq!(graph.edges.len(), edges);
    }
}
