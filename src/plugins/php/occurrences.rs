//! Occurrences of analyzed bodies on their way to the graph. Under memory pressure they
//! move to disk, except for what later phases still read or change.
use crate::{
    analyzer::{
        incremental::LISTING, label_areas, shared::is_object, sync_occurrence_resolution,
        AnalysisOptions, MemberSource,
    },
    domain::{Edge, GraphSnapshot, Node},
    graph_spill::GraphSpill,
};
use std::{collections::BTreeMap, path::PathBuf};

pub(super) struct Occurrences<'a> {
    options: &'a AnalysisOptions,
    members: Option<&'a dyn MemberSource>,
    /// Not flushed yet.
    nodes: BTreeMap<String, Node>,
    edges: BTreeMap<String, Edge>,
    /// Flushed, but kept in memory until the graph is complete.
    kept_nodes: BTreeMap<String, Node>,
    kept_edges: BTreeMap<String, Edge>,
    spill: Option<GraphSpill>,
}

impl<'a> Occurrences<'a> {
    pub(super) fn new(options: &'a AnalysisOptions, members: Option<&'a dyn MemberSource>) -> Self {
        Self {
            options,
            members,
            nodes: BTreeMap::new(),
            edges: BTreeMap::new(),
            kept_nodes: BTreeMap::new(),
            kept_edges: BTreeMap::new(),
            spill: None,
        }
    }

    pub(super) fn extend(&mut self, nodes: BTreeMap<String, Node>, edges: BTreeMap<String, Edge>) {
        self.nodes.extend(nodes);
        self.edges.extend(edges);
    }

    /// Nodes waiting for a flush.
    pub(super) fn pending(&self) -> usize {
        self.nodes.len()
    }

    /// Move finished occurrences to disk. A body analysis also completes declaration nodes
    /// (returns): those replace the originals in `declarations` and must not be overtaken
    /// by them, so they stay in memory.
    pub(super) fn flush(
        &mut self,
        declarations: &BTreeMap<String, Node>,
        relations: &BTreeMap<String, Edge>,
    ) -> Result<(), String> {
        if self.nodes.is_empty() && self.edges.is_empty() {
            return Ok(());
        }
        let mut chunk = GraphSnapshot {
            nodes: std::mem::take(&mut self.nodes).into_values().collect(),
            edges: std::mem::take(&mut self.edges).into_values().collect(),
            ..Default::default()
        };
        sync_occurrence_resolution(&mut chunk);
        label_areas(&mut chunk, &self.options.areas);
        let needed = self
            .members
            .map(|members| members.needed_occurrences(&chunk))
            .unwrap_or_default();
        let spill = match &mut self.spill {
            Some(spill) => spill,
            empty => empty.insert(GraphSpill::create()?),
        };
        // A kept object takes its later versions too: memory is published after the disk.
        let kept = &mut self.kept_nodes;
        let (keep, rest): (Vec<_>, Vec<_>) = chunk.nodes.into_iter().partition(|node| {
            needed.nodes.contains(&node.id)
                || is_object(&node.id)
                || declarations.contains_key(&node.id)
                || kept.contains_key(&node.id)
        });
        kept.extend(keep.into_iter().map(|node| (node.id.clone(), node)));
        spill.append_nodes(rest)?;
        let kept = &mut self.kept_edges;
        let (keep, rest): (Vec<_>, Vec<_>) = chunk.edges.into_iter().partition(|edge| {
            needed.edges.contains(&edge.id)
                || edge.to.as_deref().is_some_and(is_object)
                || edge.metadata[LISTING] == true
                || relations.contains_key(&edge.id)
                || kept.contains_key(&edge.id)
        });
        kept.extend(keep.into_iter().map(|edge| (edge.id.clone(), edge)));
        spill.append_edges(rest)?;
        spill.flush()
    }

    /// Add what is in memory to the declarations; the directory holds the rest, if any.
    pub(super) fn finish(
        mut self,
        declarations: &mut BTreeMap<String, Node>,
        relations: &mut BTreeMap<String, Edge>,
    ) -> Result<Option<PathBuf>, String> {
        if self.spill.is_some() {
            self.flush(declarations, relations)?;
        }
        declarations.extend(self.kept_nodes);
        declarations.extend(self.nodes);
        relations.extend(self.kept_edges);
        relations.extend(self.edges);
        self.spill.map(GraphSpill::finish).transpose()
    }
}
