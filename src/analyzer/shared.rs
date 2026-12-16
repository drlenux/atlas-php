//! Database objects belong to every file that names them, but a graph object has one
//! location. What a partial run must know to keep them equal to a full rebuild.
use super::incremental::mentioning;
use super::SourceFile;
use crate::domain::{Edge, Node};
use std::collections::{BTreeMap, BTreeSet};

/// Objects named in query strings: `object id → file → first line`.
pub type Uses = BTreeMap<String, BTreeMap<String, usize>>;

/// Edges the baseline reads after a restart.
pub const KINDS: [&str; 3] = ["sql_reads", "sql_writes", "maps_column"];
/// Nodes located in one of the files that name them.
pub const OBJECTS: [&str; 3] = ["schema", "table", "column"];

pub fn is_object(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(kind, _)| OBJECTS.contains(&kind))
}

/// A model property backed by a column.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Mapping {
    column: String,
    property: String,
    path: String,
    column_type: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Shared {
    pub uses: Uses,
    mappings: BTreeSet<Mapping>,
    /// `object id → file` of its location.
    owners: BTreeMap<String, String>,
}
impl Shared {
    pub fn new(nodes: &[Node], edges: &[Edge]) -> Self {
        let types: BTreeMap<&str, &str> = nodes
            .iter()
            .filter(|n| n.kind == "property")
            .filter_map(|n| Some((n.id.as_str(), n.metadata["column_type"].as_str()?)))
            .collect();
        let mappings = edges
            .iter()
            .filter(|e| e.kind == "maps_column")
            .filter_map(|e| {
                Some(Mapping {
                    column: e.to.clone()?,
                    property: e.from.clone(),
                    path: e.span.path.clone(),
                    column_type: types.get(e.from.as_str()).map(|ty| (*ty).to_owned()),
                })
            });
        let owners = nodes
            .iter()
            .filter(|n| OBJECTS.contains(&n.kind.as_str()))
            .map(|n| (n.id.clone(), n.span.path.clone()));
        Self {
            uses: uses(edges.iter()),
            mappings: mappings.collect(),
            owners: owners.collect(),
        }
    }

    /// A partial run reads queries only in its scope; the rest stay known.
    pub fn keep_outside(&mut self, known: impl Fn(&str) -> bool, previous: &Uses) {
        for (object, places) in previous {
            let kept = places.iter().filter(|(path, _)| known(path));
            let current = self.uses.entry(object.clone()).or_default();
            current.extend(kept.map(|(path, line)| (path.clone(), *line)));
        }
        self.uses.retain(|_, places| !places.is_empty());
    }

    /// Files outside the analyzed ones whose facts follow from a difference with
    /// `previous`: they now own an object, or a column and a property were linked,
    /// unlinked or got another type.
    pub fn stale(&self, previous: &Self, files: &[SourceFile]) -> BTreeSet<String> {
        let moved = self
            .owners
            .iter()
            .filter(|(id, path)| previous.owners.get(*id) != Some(path));
        let mut stale: BTreeSet<String> = moved.map(|(_, path)| path.clone()).collect();
        let mut names = BTreeSet::new();
        for mapping in self.mappings.symmetric_difference(&previous.mappings) {
            stale.insert(mapping.path.clone());
            let places = previous.uses.get(&mapping.column).into_iter();
            stale.extend(places.flat_map(BTreeMap::keys).cloned());
            if mapping.column_type.is_some() {
                // Writes of a saved model carry the type of the column.
                names.extend(mapping.property.rsplit('$').next());
            }
        }
        stale.extend(mentioning(files, &names));
        stale
    }
}

pub fn uses<'a>(edges: impl Iterator<Item = &'a Edge>) -> Uses {
    let mut uses = Uses::new();
    for edge in edges.filter(|e| matches!(e.kind.as_str(), "sql_reads" | "sql_writes")) {
        let Some(object) = edge.to.as_deref().filter(|id| is_object(id)) else {
            continue;
        };
        let line = uses
            .entry(object.to_owned())
            .or_default()
            .entry(edge.span.path.clone())
            .or_insert(edge.span.start_line);
        *line = (*line).min(edge.span.start_line);
    }
    uses
}
