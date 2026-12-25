use crate::{
    analyzer::{
        incremental::{stale_dependents, Baseline},
        AnalysisOptions, Incremental, PluginRegistry, SourceFile,
    },
    config::Config,
    diagnostics_log,
    domain::{Diagnostic, GraphSnapshot, IndexReport},
    logging::AtlasLog,
    memory_budget::{self, MemoryBudget},
    progress::IndexingProgress,
    project::{discover, FileHashes},
    service::AtlasService,
};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufWriter, Read, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub struct IndexCoordinator {
    pub config: Config,
    plugins: PluginRegistry,
    progress: IndexingProgress,
    log: AtlasLog,
    /// What the last successful publication was built from (incremental baseline).
    published: Option<Published>,
    last_scope: Option<BTreeSet<String>>,
    memory: MemoryBudget,
    checkpoint_dir: Option<PathBuf>,
}
struct Published {
    files: FileHashes,
    baseline: Baseline,
}
pub struct PreparedIndex {
    snapshot: GraphSnapshot,
    /// When set, nodes/edges were spilled to disk so publish does not keep a second peak.
    spill_dir: Option<PathBuf>,
    indexed_paths: Vec<String>,
    observed: FileHashes,
    baseline: Baseline,
    /// `Some` for an incremental build: the only paths it publishes.
    scope: Option<BTreeSet<String>>,
    /// The sources are those of the last publication: nothing was analyzed.
    unchanged: bool,
}
impl IndexCoordinator {
    pub fn new(config: Config) -> Self {
        Self::with_plugins(config, crate::plugins::registry())
    }
    pub fn with_plugins(config: Config, plugins: PluginRegistry) -> Self {
        Self {
            memory: MemoryBudget::from_limit_mb(config.memory_limit_mb),
            checkpoint_dir: Some(crate::analysis_checkpoint::dir_for_project(
                &config.project_root,
            )),
            config,
            plugins,
            progress: IndexingProgress::default(),
            // File log comes from `with_log` in serve/index (one open). Tests stay silent.
            log: AtlasLog::default(),
            published: None,
            last_scope: None,
        }
    }
    /// Replace the budget derived from the configuration.
    pub fn set_memory(&mut self, memory: MemoryBudget) {
        self.memory = memory;
    }
    /// Never write into the analyzed folder (a linked worktree has no `.atlas`).
    pub fn without_checkpoint(mut self) -> Self {
        self.checkpoint_dir = None;
        self
    }
    pub fn with_log(mut self, log: AtlasLog) -> Self {
        self.log = log;
        self
    }
    pub fn with_progress(mut self, progress: IndexingProgress) -> Self {
        self.progress = progress;
        self
    }
    /// Full rebuild (startup, manual reindex, after a reset).
    pub fn index(&mut self, service: &mut AtlasService) -> Result<IndexReport, String> {
        self.progress = service.indexing_progress();
        let prepared = self.prepare()?;
        memory_budget::trim_allocator();
        self.publish(service, prepared)
    }
    /// Rebuild of changed files and their dependents; full when there is no baseline.
    pub fn index_changes(&mut self, service: &mut AtlasService) -> Result<IndexReport, String> {
        self.progress = service.indexing_progress();
        let prepared = self.prepare_changes()?;
        memory_budget::trim_allocator();
        self.publish(service, prepared)
    }
    /// File hashes of the last successful publication.
    pub fn published_files(&self) -> Option<&FileHashes> {
        self.published.as_ref().map(|published| &published.files)
    }
    /// Paths of the last publication when it was incremental; `None` after a full one.
    pub fn last_scope(&self) -> Option<&BTreeSet<String>> {
        self.last_scope.as_ref()
    }

    /// Makes the next build full, however many attempts it takes: after a reset or a
    /// manual reindex the stored graph does not have to match the last publication.
    pub fn forget_published(&mut self) {
        self.published = None;
    }

    /// Reload `path → MD5` (+ declaration surface) from the DB after a process restart.
    pub fn restore_from(&mut self, service: &mut AtlasService) -> Result<bool, String> {
        let files = service.source_files().map_err(|e| e.to_string())?;
        if files.is_empty() {
            self.published = None;
            return Ok(false);
        }
        let nodes = service.declaration_nodes().map_err(|e| e.to_string())?;
        let edges = service.feeding_edges().map_err(|e| e.to_string())?;
        self.published = Some(Published {
            baseline: Baseline::new(files.keys().cloned().collect(), &nodes, &edges),
            files,
        });
        Ok(true)
    }

    pub fn prepare(&self) -> Result<PreparedIndex, String> {
        self.prepare_with(false)
    }
    pub fn prepare_changes(&self) -> Result<PreparedIndex, String> {
        self.prepare_with(true)
    }
    fn prepare_with(&self, incremental: bool) -> Result<PreparedIndex, String> {
        self.progress.start(self.config.poll_ms);
        let result = self.prepare_snapshot(incremental);
        if let Err(error) = &result {
            self.progress.fail(error);
        }
        result
    }
    fn prepare_snapshot(&self, incremental: bool) -> Result<PreparedIndex, String> {
        let before = discover(&self.config)?;
        // Unchanged tree after restore: skip analysis entirely.
        if incremental {
            if let Some(published) = &self.published {
                if published.files == before.files {
                    return Ok(PreparedIndex {
                        snapshot: GraphSnapshot::default(),
                        spill_dir: None,
                        indexed_paths: Vec::new(),
                        observed: before.files.clone(),
                        baseline: published.baseline.clone(),
                        scope: Some(BTreeSet::new()),
                        unchanged: true,
                    });
                }
            }
        }
        let mut context = self
            .published
            .as_ref()
            .filter(|_| incremental)
            .map(|published| {
                let changed = before
                    .files
                    .iter()
                    .filter(|(path, hash)| published.files.get(*path) != Some(hash))
                    .map(|(path, _)| path.clone())
                    .collect();
                let removed = published
                    .files
                    .keys()
                    .filter(|path| !before.files.contains_key(*path))
                    .cloned()
                    .collect();
                std::sync::Arc::new(Incremental::new(
                    changed,
                    removed,
                    published.baseline.clone(),
                ))
            });
        let mut options = AnalysisOptions {
            language_versions: self.config.language_versions.clone(),
            max_graph_elements: self.config.max_graph_elements,
            deadline: Instant::now() + Duration::from_secs(self.config.analysis_timeout_secs),
            workers: self.config.index_workers,
            progress: self.progress.clone(),
            // With vendor fully included, its files get full analysis.
            declaration_paths: if self.config.include_vendor {
                Vec::new()
            } else {
                self.config.declaration_paths.clone()
            },
            incremental: context.clone(),
            areas: self.config.areas.clone(),
            log: self.log.clone(),
            memory: self.memory.clone(),
            checkpoint_dir: self.checkpoint_dir.clone(),
            source_hashes: before.files.clone(),
        };
        let mut diagnostics = Vec::new();
        let mut files = Vec::new();
        for warning in &before.diagnostics {
            let path = warning
                .split_once(": ")
                .map(|v| v.0)
                .unwrap_or("")
                .to_owned();
            diagnostics.push(Diagnostic {
                path,
                line: 0,
                code: "file_limit".into(),
                message: warning.clone(),
            });
        }
        let paths: Vec<String> = before.files.keys().cloned().collect();
        let mut loaded: Vec<Option<Result<SourceFile, Diagnostic>>> =
            paths.iter().map(|_| None).collect();
        let total_bytes = AtomicU64::new(0);
        let max_file_bytes = self.config.max_file_bytes;
        let max_analysis_bytes = self.config.max_analysis_bytes;
        let project_root = self.config.project_root.clone();
        self.progress
            .phase("reading", "sources", Some(paths.len()), "files");
        self.progress
            .set_workers(options.workers.min(paths.len().max(1)));
        crate::parallel::try_for_each_mut(
            &mut loaded,
            options.workers.min(paths.len().max(1)).max(1),
            || (),
            |_, position, slot| {
                let path = &paths[position];
                self.progress.work_started(path);
                options.check(0)?;
                let full_path = project_root.join(path);
                let result = (|| -> Result<SourceFile, Diagnostic> {
                    let loaded = (|| -> Result<String, String> {
                        let metadata =
                            fs::symlink_metadata(&full_path).map_err(|e| e.to_string())?;
                        if metadata.file_type().is_symlink()
                            || !full_path
                                .canonicalize()
                                .map_err(|e| e.to_string())?
                                .starts_with(&project_root)
                        {
                            return Err("source escaped project or became a symbolic link".into());
                        }
                        let mut bytes = Vec::new();
                        fs::File::open(&full_path)
                            .map_err(|e| e.to_string())?
                            .take(max_file_bytes + 1)
                            .read_to_end(&mut bytes)
                            .map_err(|e| e.to_string())?;
                        if bytes.len() as u64 > max_file_bytes {
                            return Err("file exceeds ATLAS_MAX_FILE_BYTES".into());
                        }
                        String::from_utf8(bytes).map_err(|_| "source is not valid UTF-8".into())
                    })();
                    match loaded {
                        Ok(source) => {
                            let used = total_bytes.fetch_add(source.len() as u64, Ordering::SeqCst)
                                + source.len() as u64;
                            if used > max_analysis_bytes {
                                return Err(Diagnostic {
                                    path: path.clone(),
                                    line: 0,
                                    code: "read_error".into(),
                                    message: "input exceeds ATLAS_MAX_ANALYSIS_BYTES; narrow the watched area or raise the limit".into(),
                                });
                            }
                            Ok(SourceFile {
                                path: path.clone(),
                                source: source.into(),
                            })
                        }
                        Err(message) => Err(Diagnostic {
                            path: path.clone(),
                            line: 0,
                            code: "read_error".into(),
                            message,
                        }),
                    }
                })();
                self.progress.work_finished(path);
                if let Err(diagnostic) = &result {
                    if diagnostic.message.contains("ATLAS_MAX_ANALYSIS_BYTES") {
                        return Err(diagnostic.message.clone());
                    }
                }
                *slot = Some(result);
                Ok(())
            },
        )?;
        let mut sources = Vec::new();
        for slot in loaded {
            match slot.expect("reading worker filled its result slot") {
                Ok(source) => {
                    files.push(source.path.clone());
                    sources.push(source);
                }
                Err(diagnostic) => diagnostics.push(diagnostic),
            }
        }
        let mut snapshot = loop {
            let snapshot = self.plugins.analyze(
                &sources,
                &self.config.language_plugins,
                &self.config.framework_plugins,
                &options,
            )?;
            let Some(current) = &context else {
                break snapshot;
            };
            let Some(scope) = current.scope() else {
                break snapshot;
            };
            let stale =
                stale_dependents(current, &scope, &sources, &snapshot.nodes, &snapshot.edges);
            if stale.is_empty() {
                break snapshot;
            }
            // The scope only grows, so this ends; too wide a scope becomes a full rebuild.
            if let Some(dir) = &snapshot.spill_dir {
                let _ = fs::remove_dir_all(dir);
            }
            context = Some(std::sync::Arc::new(current.with_stale(stale)));
            options.incremental = context.clone();
        };
        // Shared Arc texts may still live in Units until PHP finalize; drop the
        // indexer-owned Vec so only plugin-held Arcs remain, then ask glibc to trim.
        drop(sources);
        memory_budget::trim_allocator();
        snapshot.diagnostics.extend(diagnostics);
        let mut baseline = Baseline::new(
            before.files.keys().cloned().collect(),
            &snapshot.nodes,
            &snapshot.edges,
        );
        let scope = context.as_ref().and_then(|context| context.scope());
        if let Some(scope) = &scope {
            if let Some(context) = &context {
                baseline.keep_outside(scope, &context.previous);
            }
            // Unchanged files keep their published facts; publish only the scope.
            retain_snapshot_paths(&mut snapshot, |path| scope.contains(path));
        }
        let failed: BTreeSet<_> = snapshot
            .diagnostics
            .iter()
            .filter(|d| {
                matches!(
                    d.code.as_str(),
                    "parse_error"
                        | "file_unavailable"
                        | "path_outside_root"
                        | "unsupported_syntax"
                        | "read_error"
                        | "file_limit"
                )
            })
            .map(|d| d.path.clone())
            .collect();
        // Nodes from a failed file must not remain: apply_snapshot requires every
        // node path to be in indexed_paths (successful scope). Keep diagnostics so
        // parse_error / read_error evidence is still published.
        if !failed.is_empty() {
            drop_failed_file_facts(&mut snapshot, &failed);
        }
        let indexed_paths: Vec<_> = files
            .into_iter()
            .filter(|path| !failed.contains(path))
            .filter(|path| scope.as_ref().is_none_or(|scope| scope.contains(path)))
            .collect();
        self.progress
            .phase("validation", "after_analysis", None, "files");
        // Incremental: only scoped paths must stay stable. An edit outside the
        // publish set must not discard a finished analysis of the changed files.
        if !sources_stable(
            &before.files,
            &discover(&self.config)?.files,
            scope.as_ref(),
        ) {
            return Err("source changed during analysis; snapshot not published".into());
        }
        // Prefer plugin chunk spill (occurrences already on disk). Append remaining
        // declaration/enrichment rows and publish from disk so RAM stays low.
        let spill_dir = if let Some(dir) = snapshot.spill_dir.take() {
            self.progress.phase(
                "publishing",
                "append_declarations_to_spill",
                Some(snapshot.nodes.len()),
                "items",
            );
            crate::graph_spill::append_snapshot(&dir, &snapshot.nodes, &snapshot.edges)?;
            snapshot.nodes.clear();
            snapshot.edges.clear();
            snapshot.nodes.shrink_to_fit();
            snapshot.edges.shrink_to_fit();
            memory_budget::trim_allocator();
            Some(dir)
        } else if snapshot.nodes.len() >= options.memory.spill_node_threshold() {
            self.progress.phase(
                "publishing",
                "spill_snapshot",
                Some(snapshot.nodes.len()),
                "items",
            );
            Some(spill_snapshot(&mut snapshot)?)
        } else {
            None
        };
        memory_budget::trim_allocator();
        Ok(PreparedIndex {
            snapshot,
            spill_dir,
            indexed_paths,
            observed: before.files,
            baseline,
            scope,
            unchanged: false,
        })
    }
    pub fn publish(
        &mut self,
        service: &mut AtlasService,
        mut prepared: PreparedIndex,
    ) -> Result<IndexReport, String> {
        let baseline = Published {
            files: prepared.observed.clone(),
            baseline: std::mem::take(&mut prepared.baseline),
        };
        let scope = prepared.scope.clone();
        let spill_dir = prepared.spill_dir.clone();
        // Unchanged tree: keep graph, refresh baseline hashes only.
        let result = if prepared.unchanged {
            service
                .touch_source_baseline(&baseline.files)
                .map_err(|e| e.to_string())
        } else {
            diagnostics_log::log_diagnostics(&prepared.snapshot.diagnostics, &self.log);
            self.publish_snapshot(service, prepared)
        };
        if let Some(dir) = spill_dir {
            let _ = fs::remove_dir_all(dir);
        }
        match &result {
            Ok(_) => {
                self.published = Some(baseline);
                self.last_scope = scope;
                if let Some(dir) = &self.checkpoint_dir {
                    let _ = crate::analysis_checkpoint::clear(dir);
                }
                self.progress.complete();
                memory_budget::trim_allocator();
            }
            Err(error) => self.progress.fail(error),
        }
        result
    }
    fn publish_snapshot(
        &self,
        service: &mut AtlasService,
        prepared: PreparedIndex,
    ) -> Result<IndexReport, String> {
        self.progress
            .phase("validation", "before_commit", None, "files");
        if !sources_stable(
            &prepared.observed,
            &discover(&self.config)?.files,
            prepared.scope.as_ref(),
        ) {
            return Err("source changed before commit; snapshot not published".into());
        }
        self.progress
            .phase("publishing", "transaction", None, "items");
        let known_paths = service.source_paths().map_err(|e| e.to_string())?;
        let removed_paths = known_paths
            .into_iter()
            .filter(|path| {
                // Only a filesystem NotFound confirms deletion; permission failures do not.
                matches!(
                    std::fs::symlink_metadata(self.config.project_root.join(path)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound
                )
            })
            .collect();
        let hashes = &prepared.observed;
        if let Some(dir) = &prepared.spill_dir {
            service
                .index_spilled(
                    dir,
                    prepared.snapshot.diagnostics,
                    prepared.indexed_paths,
                    removed_paths,
                    hashes,
                )
                .map_err(|e| e.to_string())
        } else {
            service
                .index(
                    prepared.snapshot,
                    prepared.indexed_paths,
                    removed_paths,
                    hashes,
                )
                .map_err(|e| e.to_string())
        }
    }
}

/// Embeds changed Markdown files when document search is enabled.
pub fn refresh_docs(service: &mut AtlasService, config: &Config) -> Result<(), String> {
    if !config.ollama_enabled {
        return Ok(());
    }
    let embedder = crate::docs::OllamaEmbedder::parse(&config.ollama_url, &config.ollama_model)?;
    let stored = service
        .document_hashes()
        .map_err(|error| error.to_string())?;
    let update = crate::docs::index_markdown(&config.project_root, &stored, &embedder)?;
    service
        .store_documents(&update.files, &update.remove)
        .map_err(|error| error.to_string())?;
    if update.report.embedded_files > 0 || update.report.removed > 0 {
        eprintln!(
            "docs: {} files, {} embedded, {} chunks, {} removed",
            update.report.files,
            update.report.embedded_files,
            update.report.embedded_chunks,
            update.report.removed
        );
    }
    Ok(())
}

/// Keep facts published by this scope. Edge targets outside it may already be
/// stored; the service checks their existence during publication.
fn retain_snapshot_paths(snapshot: &mut GraphSnapshot, keep: impl Fn(&str) -> bool) {
    snapshot.diagnostics.retain(|d| keep(&d.path));
    snapshot.edges.retain(|e| keep(&e.span.path));
    snapshot.nodes.retain(|n| keep(&n.span.path));
}

/// Drop nodes/edges from failed paths but keep their diagnostics (parse evidence).
fn drop_failed_file_facts(snapshot: &mut GraphSnapshot, failed: &BTreeSet<String>) {
    let produced: BTreeSet<String> = snapshot.nodes.iter().map(|n| n.id.clone()).collect();
    snapshot.edges.retain(|e| !failed.contains(&e.span.path));
    snapshot.nodes.retain(|n| !failed.contains(&n.span.path));
    retain_edge_endpoints(snapshot, &produced);
}

fn retain_edge_endpoints(snapshot: &mut GraphSnapshot, produced: &BTreeSet<String>) {
    let kept: BTreeSet<String> = snapshot.nodes.iter().map(|n| n.id.clone()).collect();
    snapshot.edges.retain(|edge| {
        let endpoint_ok = |id: &str| kept.contains(id) || !produced.contains(id);
        endpoint_ok(&edge.from) && edge.to.as_ref().is_none_or(|to| endpoint_ok(to))
    });
}

/// `scope == None` → full tree must match; otherwise only scoped paths.
fn sources_stable(
    before: &FileHashes,
    after: &FileHashes,
    scope: Option<&BTreeSet<String>>,
) -> bool {
    match scope {
        None => before == after,
        Some(scope) => scope.iter().all(|path| before.get(path) == after.get(path)),
    }
}

/// Spill graphs this large so publish does not keep analysis peak + write buffers.
fn spill_snapshot(snapshot: &mut GraphSnapshot) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("atlas-spill-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    {
        let mut out =
            BufWriter::new(fs::File::create(dir.join("nodes.jsonl")).map_err(|e| e.to_string())?);
        for node in &snapshot.nodes {
            serde_json::to_writer(&mut out, node).map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
    }
    {
        let mut out =
            BufWriter::new(fs::File::create(dir.join("edges.jsonl")).map_err(|e| e.to_string())?);
        for edge in &snapshot.edges {
            serde_json::to_writer(&mut out, edge).map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
    }
    snapshot.nodes.clear();
    snapshot.edges.clear();
    snapshot.nodes.shrink_to_fit();
    snapshot.edges.shrink_to_fit();
    Ok(dir)
}
