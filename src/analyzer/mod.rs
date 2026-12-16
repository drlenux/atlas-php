//! Language-neutral contracts for extensions compiled into Atlas.
use crate::{domain::GraphSnapshot, memory_budget::MemoryBudget};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
pub mod incremental;
mod registry;
pub mod shared;
pub use registry::PluginRegistry;

#[derive(Clone, Debug)]
pub struct SourceFile {
    pub path: String,
    /// Shared across registry/plugin/Unit clones — indexing must not triple-buffer text.
    pub source: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct AnalysisOptions {
    pub language_versions: BTreeMap<String, String>,
    pub max_graph_elements: usize,
    pub deadline: Instant,
    pub workers: usize,
    pub progress: crate::progress::IndexingProgress,
    /// Path prefixes analyzed for declarations only (no function bodies).
    pub declaration_paths: Vec<String>,
    /// Set for an incremental rebuild; the language plugin records the scope it used.
    pub incremental: Option<std::sync::Arc<Incremental>>,
    /// Application folders (`.atlas/setup.yaml` `areas`).
    pub areas: Vec<crate::domain::Area>,
    /// Optional project file log (parse errors/skips).
    pub log: crate::logging::AtlasLog,
    /// In-process RSS/cgroup budget (`ATLAS_MEMORY_LIMIT_MB`); `0` disables.
    pub memory: MemoryBudget,
    /// When set, language analysis may resume from `project/.atlas/checkpoint`.
    pub checkpoint_dir: Option<PathBuf>,
    /// Discovery `path → MD5` used to validate a checkpoint corpus.
    pub source_hashes: BTreeMap<String, String>,
}

/// Context of an incremental rebuild. A language plugin that supports it analyzes
/// bodies only within the scope it records; one that does not leaves it unset, which
/// the coordinator treats as a full rebuild.
#[derive(Debug, Default)]
pub struct Incremental {
    pub changed: std::collections::BTreeSet<String>,
    pub removed: std::collections::BTreeSet<String>,
    pub previous: incremental::Baseline,
    /// Unchanged files that an earlier pass over this change found outdated.
    pub stale: std::collections::BTreeSet<String>,
    scope: std::sync::Mutex<ScopeDecision>,
}
#[derive(Debug, Default)]
enum ScopeDecision {
    #[default]
    Unset,
    Full,
    Paths(std::collections::BTreeSet<String>),
}
impl Incremental {
    pub fn new(
        changed: std::collections::BTreeSet<String>,
        removed: std::collections::BTreeSet<String>,
        previous: incremental::Baseline,
    ) -> Self {
        Self {
            changed,
            removed,
            previous,
            stale: Default::default(),
            scope: Default::default(),
        }
    }
    /// The same change with more outdated files; its scope is decided anew.
    pub fn with_stale(&self, stale: std::collections::BTreeSet<String>) -> Self {
        Self {
            stale: self.stale.union(&stale).cloned().collect(),
            ..Self::new(
                self.changed.clone(),
                self.removed.clone(),
                self.previous.clone(),
            )
        }
    }
    /// Changed files that the previous publication did not have.
    pub fn added(&self) -> std::collections::BTreeSet<String> {
        let is_new = |path: &&String| !self.previous.files.contains(*path);
        self.changed.iter().filter(is_new).cloned().collect()
    }
    /// `None` means the plugin analyzed every body. A full decision always wins.
    pub fn record(&self, scope: Option<std::collections::BTreeSet<String>>) {
        let mut decision = self.scope.lock().unwrap_or_else(|e| e.into_inner());
        *decision = match (std::mem::take(&mut *decision), scope) {
            (ScopeDecision::Full, _) | (_, None) => ScopeDecision::Full,
            (ScopeDecision::Paths(mut paths), Some(more)) => {
                paths.extend(more);
                ScopeDecision::Paths(paths)
            }
            (ScopeDecision::Unset, Some(paths)) => ScopeDecision::Paths(paths),
        };
    }
    /// The recorded scope; `None` when a full rebuild happened or nothing was recorded.
    pub fn scope(&self) -> Option<std::collections::BTreeSet<String>> {
        match &*self.scope.lock().unwrap_or_else(|e| e.into_inner()) {
            ScopeDecision::Paths(paths) => Some(paths.clone()),
            _ => None,
        }
    }
}
impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            language_versions: BTreeMap::new(),
            max_graph_elements: 2_000_000,
            deadline: Instant::now() + Duration::from_secs(900),
            workers: 1,
            progress: Default::default(),
            declaration_paths: Vec::new(),
            incremental: None,
            areas: Vec::new(),
            log: crate::logging::AtlasLog::default(),
            memory: MemoryBudget::default(),
            checkpoint_dir: None,
            source_hashes: BTreeMap::new(),
        }
    }
}
impl AnalysisOptions {
    /// Files under `declaration_paths` contribute declarations only.
    pub fn declaration_only(&self, path: &str) -> bool {
        self.declaration_paths.iter().any(|prefix| {
            let prefix = prefix.trim_end_matches('/');
            path == prefix || path.starts_with(&format!("{prefix}/"))
        })
    }
    pub fn check(&self, elements: usize) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            return Err("analysis time limit exceeded".into());
        }
        if elements > self.max_graph_elements {
            return Err("analysis graph element limit exceeded".into());
        }
        // Memory pressure never aborts: plugins/indexer shrink batches and workers.
        Ok(())
    }
}

/// Supplies framework members (property nodes with `type`, `type_source: framework`,
/// `framework`, `framework_evidence` and optional `implemented_by`) for declarations.
pub trait MemberSource {
    fn members(&self, declarations: &GraphSnapshot) -> Result<GraphSnapshot, String>;
    /// See [`FrameworkPlugin::dependents`].
    fn dependents(
        &self,
        _added: &std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    /// See [`FrameworkPlugin::needed_occurrences`].
    fn needed_occurrences(&self, _chunk: &GraphSnapshot) -> OccurrenceIds {
        OccurrenceIds::default()
    }
}

/// Occurrence nodes and edges named by ID.
#[derive(Debug, Default)]
pub struct OccurrenceIds {
    pub nodes: std::collections::BTreeSet<String>,
    pub edges: std::collections::BTreeSet<String>,
}

pub trait LanguagePlugin: Send + Sync {
    fn id(&self) -> &'static str;
    fn extensions(&self) -> &'static [&'static str];
    fn analyze(
        &self,
        files: &[SourceFile],
        options: &AnalysisOptions,
    ) -> Result<GraphSnapshot, String>;
    /// `analyze` with framework members merged after declarations and before bodies.
    /// Languages without that step keep the default.
    fn analyze_with_members(
        &self,
        files: &[SourceFile],
        options: &AnalysisOptions,
        _members: &dyn MemberSource,
    ) -> Result<GraphSnapshot, String> {
        self.analyze(files, options)
    }
}

pub trait FrameworkPlugin: Send + Sync {
    fn id(&self) -> &'static str;
    fn language(&self) -> &'static str;
    /// Extra source extensions loaded for enrichment (e.g. js/html for URL sites).
    fn extra_extensions(&self) -> &'static [&'static str] {
        &[]
    }
    /// Members the framework establishes from code or configuration, before bodies
    /// are analyzed. `declarations` holds the language plugin's declaration graph.
    fn members(
        &self,
        _files: &[SourceFile],
        _declarations: &GraphSnapshot,
        _options: &AnalysisOptions,
    ) -> Result<GraphSnapshot, String> {
        Ok(GraphSnapshot::default())
    }
    /// Files whose facts may change because the `added` files now exist.
    fn dependents(
        &self,
        _files: &[SourceFile],
        _added: &std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    /// What `enrich` will read or change among the occurrences of `chunk` (whole analyzed
    /// bodies). These stay in memory; the rest may be on disk by then.
    fn needed_occurrences(&self, _chunk: &GraphSnapshot) -> OccurrenceIds {
        OccurrenceIds::default()
    }
    fn enrich(
        &self,
        files: &[SourceFile],
        graph: &mut GraphSnapshot,
        options: &AnalysisOptions,
    ) -> Result<(), String>;
}

/// Edge kinds that state the effect of an occurrence site (dispatches are extra links).
pub(crate) const EFFECT_KINDS: [&str; 7] = [
    "calls",
    "reads",
    "writes",
    "property_access",
    "constant_access",
    "magic_get",
    "magic_set",
];

/// An occurrence node (`*_site`) mirrors the `resolution` of its effect edge, so that a
/// client reading only nodes (search) sees the same status as one reading edges.
/// Run after every step that may change edges (finalization, framework enrichment).
pub fn sync_occurrence_resolution(graph: &mut GraphSnapshot) {
    let resolutions: std::collections::HashMap<String, serde_json::Value> = graph
        .edges
        .iter()
        .filter(|e| EFFECT_KINDS.contains(&e.kind.as_str()))
        .map(|e| (e.from.clone(), e.metadata["resolution"].clone()))
        .collect();
    for node in graph.nodes.iter_mut().filter(|n| n.kind.ends_with("_site")) {
        if let Some(resolution) = resolutions.get(&node.id) {
            node.metadata["resolution"] = resolution.clone();
        }
    }
}

/// Every node under an area carries its prefix (`metadata.area`), whatever the plugin.
pub(crate) fn label_areas(graph: &mut GraphSnapshot, areas: &[crate::domain::Area]) {
    if areas.is_empty() {
        return;
    }
    for node in &mut graph.nodes {
        if let Some(area) = crate::domain::area_of(areas, &node.span.path) {
            node.metadata["area"] = serde_json::json!(area.prefix);
        }
    }
}
