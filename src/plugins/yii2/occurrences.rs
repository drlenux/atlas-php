//! Which occurrences the Yii 2 phases read or change. Keep in step with the phases: an
//! occurrence missing here is on disk by the time they run.
use super::views;
use crate::analyzer::{OccurrenceIds, EFFECT_KINDS};
use crate::domain::{Edge, GraphSnapshot, Node};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// `contains` steps from a site to its method, as far as the phases climb.
const OWNER_STEPS: usize = 4;

pub(super) fn needed(chunk: &GraphSnapshot) -> OccurrenceIds {
    let templates: BTreeSet<&str> = chunk
        .edges
        .iter()
        .filter(|e| e.kind == "contains" && is_file_level(e))
        .map(|e| e.span.path.as_str())
        .collect();
    let mut sites: BTreeSet<&str> = BTreeSet::new();
    let mut ids = OccurrenceIds::default();
    for edge in &chunk.edges {
        let changes_site = edge.to.is_none() || owner_matters(edge) || is_saved(edge);
        if changes_site {
            sites.insert(&edge.from);
        }
        if changes_site
            || edge.metadata["framework"] == "yii2"
            || (templates.contains(edge.span.path.as_str()) && takes_view_param(edge))
        {
            ids.edges.insert(edge.id.clone());
        }
    }
    // A site mirrors the resolution of all its effects, so they stay together.
    let mut owners: BTreeMap<&str, &Edge> = BTreeMap::new();
    for edge in &chunk.edges {
        if edge.kind == "contains" {
            if let Some(to) = edge.to.as_deref() {
                owners.entry(to).or_insert(edge);
            }
        } else if sites.contains(edge.from.as_str()) && EFFECT_KINDS.contains(&edge.kind.as_str()) {
            ids.edges.insert(edge.id.clone());
        }
    }
    for site in sites {
        ids.nodes.insert(site.to_owned());
        let mut current = site;
        for _ in 0..OWNER_STEPS {
            let Some(edge) = owners.get(current) else {
                break;
            };
            ids.edges.insert(edge.id.clone());
            ids.nodes.insert(edge.from.clone());
            current = &edge.from;
        }
    }
    let in_template = |n: &Node| templates.contains(n.span.path.as_str());
    for node in &chunk.nodes {
        if node.kind == "variable" && in_template(node) {
            ids.nodes.insert(node.id.clone());
        }
    }
    ids
}

/// The body belongs to a file, not to a class: file scope or a closure written in it.
/// Closures may be analyzed apart from their file.
fn is_file_level(contains: &Edge) -> bool {
    let owner = contains.from.strip_prefix("function:");
    owner.is_some_and(|id| id.starts_with("file:") || id.starts_with(&contains.span.path))
}

/// Calls and writes whose enclosing class decides what they mean.
fn owner_matters(edge: &Edge) -> bool {
    let member = edge.metadata["member_name"].as_str().unwrap_or("");
    match edge.kind.as_str() {
        "calls" => {
            views::is_render_method(member)
                || member == "trigger"
                || member.eq_ignore_ascii_case("push")
        }
        "writes" | "property_access" => member.eq_ignore_ascii_case("layout"),
        _ => false,
    }
}

/// `save()` writes take the column type once the DDL graph is merged.
fn is_saved(edge: &Edge) -> bool {
    edge.kind == "writes" && edge.metadata["persist"] == "changed_only"
}

/// `render()` params give a type to receivers the view itself cannot know.
fn takes_view_param(edge: &Edge) -> bool {
    let unknown = |value: &Value| matches!(value.as_str(), None | Some("" | "unknown" | "mixed"));
    edge.kind != "contains" && unknown(&edge.metadata["receiver_class"])
}
