//! Finds nodes and edges by ID while the Yii 2 phases extend the graph.
use crate::domain::{Edge, GraphSnapshot, Node};
use hashbrown::HashTable;
use std::hash::{BuildHasher, RandomState};
use std::ops::Deref;

/// The only way for a phase to add objects, so lookups never miss a fresh one.
/// Keeps positions instead of copied IDs: the graph may hold over a million objects.
pub(super) struct GraphIndex<'g> {
    graph: &'g mut GraphSnapshot,
    hasher: RandomState,
    nodes: HashTable<usize>,
    edges: HashTable<usize>,
}

impl<'g> GraphIndex<'g> {
    pub(super) fn new(graph: &'g mut GraphSnapshot) -> Self {
        let hasher = RandomState::new();
        let nodes = positions(&hasher, &graph.nodes, |n| &n.id);
        let edges = positions(&hasher, &graph.edges, |e| &e.id);
        Self {
            graph,
            hasher,
            nodes,
            edges,
        }
    }

    fn node_position(&self, id: &str) -> Option<usize> {
        let hash = self.hasher.hash_one(id);
        self.nodes
            .find(hash, |&at| self.graph.nodes[at].id == id)
            .copied()
    }
    pub(super) fn node(&self, id: &str) -> Option<&Node> {
        self.node_position(id).map(|at| &self.graph.nodes[at])
    }
    pub(super) fn has_node(&self, id: &str) -> bool {
        self.node_position(id).is_some()
    }
    pub(super) fn has_edge(&self, id: &str) -> bool {
        let hash = self.hasher.hash_one(id);
        self.edges
            .find(hash, |&at| self.graph.edges[at].id == id)
            .is_some()
    }

    pub(super) fn push_node(&mut self, node: Node) {
        let (at, hash) = (self.graph.nodes.len(), self.hasher.hash_one(&node.id));
        self.graph.nodes.push(node);
        let (nodes, hasher) = (&self.graph.nodes, &self.hasher);
        self.nodes
            .insert_unique(hash, at, |&at| hasher.hash_one(&nodes[at].id));
    }
    pub(super) fn push_edge(&mut self, edge: Edge) {
        let (at, hash) = (self.graph.edges.len(), self.hasher.hash_one(&edge.id));
        self.graph.edges.push(edge);
        let (edges, hasher) = (&self.graph.edges, &self.hasher);
        self.edges
            .insert_unique(hash, at, |&at| hasher.hash_one(&edges[at].id));
    }

    /// Metadata may change in place; the ID must not.
    pub(super) fn node_metadata_mut(&mut self, at: usize) -> &mut serde_json::Value {
        &mut self.graph.nodes[at].metadata
    }
    pub(super) fn edge_metadata_mut(&mut self, at: usize) -> &mut serde_json::Value {
        &mut self.graph.edges[at].metadata
    }
}

impl Deref for GraphIndex<'_> {
    type Target = GraphSnapshot;
    fn deref(&self) -> &GraphSnapshot {
        self.graph
    }
}

/// A repeated ID keeps its first position, as a search from the start would find it.
fn positions<T>(hasher: &RandomState, items: &[T], id: impl Fn(&T) -> &str) -> HashTable<usize> {
    let hash_at = |at: &usize| hasher.hash_one(id(&items[*at]));
    let mut table = HashTable::with_capacity(items.len());
    for (at, item) in items.iter().enumerate() {
        table
            .entry(
                hasher.hash_one(id(item)),
                |&other: &usize| id(&items[other]) == id(item),
                hash_at,
            )
            .or_insert(at);
    }
    table
}
