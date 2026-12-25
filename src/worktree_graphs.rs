//! Graphs of linked worktrees: created on first use as a copy of the main graph plus the
//! files that differ, kept current while in use, removed with the worktree.
//!
//! Only [`WorktreeGraphs::step`] creates and removes stored graphs. A removed PostgreSQL
//! schema would let a late query fall through to the main graph, so a request holds the read
//! side of its graph's lock and removal takes the write side first.
use crate::{
    config::Config,
    indexer::{refresh_docs, IndexCoordinator},
    logging::AtlasLog,
    panic_guard::lock,
    progress::IndexingProgress,
    project::{discover, pending_paths, Debouncer, FileHashes},
    repository::{MemoryRepository, Repository},
    service::AtlasService,
    service_pool::ServicePool,
    worktree::{self, Selection, Worktree},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError, RwLock,
    },
    thread,
    time::{Duration, Instant},
};

/// Storage of worktree graphs by worktree id.
pub trait WorktreeStore: Send + Sync {
    fn stored(&self) -> crate::domain::Result<Vec<String>>;
    /// Copies the main graph, its sources' hashes and documents, but not the time of
    /// publication: the copy counts as ready only after its own first publication.
    fn create(&self, id: &str) -> crate::domain::Result<()>;
    fn open(&self, id: &str) -> crate::domain::Result<Box<dyn Repository>>;
    fn remove(&self, id: &str) -> crate::domain::Result<()>;
}

/// One analysis at a time in the process: two exceed the memory limit.
pub type BuildGate = Arc<Mutex<()>>;

/// The right to build the main graph; other builds wait until it is dropped.
pub struct BuildTurn<'a> {
    /// A full rebuild was requested, not only an update of changed files.
    pub full: bool,
    _gate: MutexGuard<'a, ()>,
}

/// Waits for the turn of the main graph if it has something to build.
pub fn main_build_turn<'a>(
    gate: &'a BuildGate,
    progress: &IndexingProgress,
    changed: bool,
) -> Option<BuildTurn<'a>> {
    if !changed && !progress.snapshot().reindex_queued {
        return None;
    }
    let turn = lock(gate);
    // Taken only now: until the build starts, the status shows the request as queued and no
    // worktree copies the graph that is about to be replaced.
    Some(BuildTurn {
        full: progress.take_reindex_request(),
        _gate: turn,
    })
}

/// Connections that answer requests about one worktree.
const READERS: usize = 2;
/// Files of a worktree are watched this long after its last request.
const IDLE_AFTER: Duration = Duration::from_secs(600);
/// Covers reopening a stored graph, not the creation of a new one.
const PATIENCE: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(15);
const DOCS_EVERY: Duration = Duration::from_secs(30);

pub struct WorktreeGraphs {
    config: Config,
    store: Box<dyn WorktreeStore>,
    log: AtlasLog,
    gate: BuildGate,
    main: IndexingProgress,
    idle_after: Duration,
    patience: Duration,
    /// Worktrees requested since the start.
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
    discard: AtomicBool,
    worker: Mutex<Worker>,
}

struct Entry {
    progress: IndexingProgress,
    /// `None` until the graph describes this worktree.
    readers: RwLock<Option<Arc<ServicePool>>>,
    used: Mutex<Instant>,
    problem: Mutex<Option<String>>,
}

/// State of the single lifecycle thread.
#[derive(Default)]
struct Worker {
    /// Registered ids at the last look at the storage; `None` before the first one.
    registered: Option<BTreeSet<String>>,
    /// Stored graphs that must not answer any more; each stays here until it is removed.
    condemned: BTreeSet<String>,
    builders: BTreeMap<String, Builder>,
    retry_at: BTreeMap<String, Instant>,
}

struct Builder {
    service: AtlasService,
    published: FileHashes,
    debounce: Debouncer,
    started: Instant,
    next_docs: Instant,
}

impl WorktreeGraphs {
    pub fn new(config: Config, store: Box<dyn WorktreeStore>) -> Self {
        Self {
            config,
            store,
            log: AtlasLog::default(),
            gate: BuildGate::default(),
            main: IndexingProgress::default(),
            idle_after: IDLE_AFTER,
            patience: PATIENCE,
            entries: Mutex::default(),
            discard: AtomicBool::new(false),
            worker: Mutex::default(),
        }
    }

    pub fn with_log(mut self, log: AtlasLog) -> Self {
        self.log = log;
        self
    }

    /// Share the build gate and the status of the main index.
    pub fn with_main(mut self, gate: BuildGate, progress: IndexingProgress) -> Self {
        self.gate = gate;
        self.main = progress;
        self
    }

    /// `patience`: how long a request waits for a graph that is not ready.
    pub fn with_timing(mut self, idle_after: Duration, patience: Duration) -> Self {
        self.idle_after = idle_after;
        self.patience = patience;
        self
    }

    /// Resolves a worktree name or path sent by an agent.
    pub fn select(&self, given: &str) -> Result<Selection, String> {
        let root = &self.config.project_root;
        let host = self.config.host_project_root.as_deref();
        worktree::select(&worktree::list(root, host)?, given, root, host)
    }

    /// Runs `action` on the worktree's graph; the error says why there is none yet.
    pub fn with_graph<T>(
        &self,
        worktree: &Worktree,
        action: impl FnOnce(&mut AtlasService) -> T,
    ) -> Result<T, String> {
        let entry = self.entry(&worktree.id);
        let deadline = Instant::now() + self.patience;
        loop {
            {
                let readers = entry.readers.read().unwrap_or_else(PoisonError::into_inner);
                if let Some(pool) = readers.as_ref() {
                    return Ok(action(&mut pool.lock()));
                }
            }
            if Instant::now() >= deadline || lock(&entry.problem).is_some() {
                return Err(entry.not_ready(&worktree.id));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// For tools that read live files: the graph if it is ready, an empty one otherwise.
    pub fn with_files<T>(
        &self,
        worktree: &Worktree,
        action: impl FnOnce(&mut AtlasService) -> T,
    ) -> T {
        let entry = self.entry(&worktree.id);
        let readers = entry.readers.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(pool) = readers.as_ref() {
            return action(&mut pool.lock());
        }
        drop(readers);
        action(
            &mut AtlasService::new(Box::new(MemoryRepository::new()))
                .with_progress(entry.progress.clone())
                .with_worktree(&worktree.id),
        )
    }

    /// Closes every worktree graph now and lets the next step remove it from storage: after
    /// a reset or a manual reindex the copies no longer match the main graph.
    pub fn discard_all(&self) {
        self.discard.store(true, Ordering::SeqCst);
        for entry in lock(&self.entries).values() {
            entry.close();
        }
    }

    /// One pass of the lifecycle thread.
    pub fn step(&self) {
        let mut worker = lock(&self.worker);
        let root = &self.config.project_root;
        // Unknown Git state: leave everything as it is.
        let registered = match worktree::list(root, self.config.host_project_root.as_deref()) {
            Ok(registered) => registered,
            Err(error) => {
                eprintln!("worktrees: {error}");
                return;
            }
        };
        let ids: BTreeSet<String> = registered.iter().map(|w| w.id.clone()).collect();
        // Unknown contents of the storage: an outdated graph could be taken for a good one.
        if let Err(error) = self.condemn(&mut worker, &ids) {
            eprintln!("worktrees: {error}");
            return;
        }
        self.remove_condemned(&mut worker);
        lock(&self.entries).retain(|id, _| ids.contains(id));
        for worktree in &registered {
            if worker.condemned.contains(&worktree.id) {
                continue;
            }
            let Some(entry) = self.requested(&worktree.id) else {
                continue;
            };
            let Some(root) = worktree.root.as_deref() else {
                continue;
            };
            if !self.in_use(&entry) {
                if worker.builders.remove(&worktree.id).is_some() {
                    entry.progress.wait();
                }
                continue;
            }
            if worker
                .retry_at
                .get(&worktree.id)
                .is_some_and(|at| *at > Instant::now())
            {
                continue;
            }
            worker.retry_at.remove(&worktree.id);
            let result = self.serve(&mut worker, &worktree.id, root, &entry);
            if let Err(error) = &result {
                eprintln!("worktree {}: {error}", worktree.id);
                entry.progress.fail(error);
                worker
                    .retry_at
                    .insert(worktree.id.clone(), Instant::now() + RETRY_AFTER);
            }
            *lock(&entry.problem) = result.err();
        }
    }

    /// Brings one worktree in use up to date with its files.
    fn serve(
        &self,
        worker: &mut Worker,
        id: &str,
        root: &Path,
        entry: &Entry,
    ) -> Result<(), String> {
        if !worker.builders.contains_key(id) {
            let Some(builder) = self.prepare(worker, id, entry)? else {
                return Ok(());
            };
            worker.builders.insert(id.to_owned(), builder);
        }
        let builder = worker.builders.get_mut(id).expect("inserted above");
        let config = Config {
            project_root: root.to_path_buf(),
            ..self.config.clone()
        };
        let files = discover(&config)?.files;
        let ready = entry.is_ready();
        if ready {
            entry
                .progress
                .set_pending_paths(pending_paths(&builder.published, &files));
        }
        let now = builder.started.elapsed().as_millis() as u64;
        if builder.debounce.observe(&files, now) {
            if ready && builder.published == files {
                entry.progress.complete();
            } else {
                // Published or not, the next change or retry compares with storage again.
                let built = self.build(&config, &mut builder.service);
                match built {
                    Ok(files) => builder.published = files,
                    Err(error) => {
                        builder.debounce.retry_after(now);
                        return Err(error);
                    }
                }
                entry.progress.set_pending_paths(Vec::new());
                eprintln!("worktree {id}: graph is current");
                if !ready {
                    entry.open(self.readers(id, &entry.progress)?);
                }
            }
        }
        if config.ollama_enabled && Instant::now() >= builder.next_docs {
            builder.next_docs = Instant::now() + DOCS_EVERY;
            // Markdown search is optional; the graph stays usable without it.
            if let Err(error) = refresh_docs(&mut builder.service, &config) {
                eprintln!("worktree {id}: docs: {error}");
            }
        }
        Ok(())
    }

    /// Opens the stored graph, copying the main one first when there is none. `None`: the
    /// main graph is being rebuilt, and a copy of it would be obsolete at once.
    fn prepare(
        &self,
        worker: &mut Worker,
        id: &str,
        entry: &Entry,
    ) -> Result<Option<Builder>, String> {
        let text = |error: crate::domain::AtlasError| error.message;
        if !self.store.stored().map_err(text)?.iter().any(|s| s == id) {
            let main = self.main.snapshot();
            if main.state == "running" || main.reindex_queued {
                return Ok(None);
            }
            self.make_room(worker)?;
            entry.progress.start(self.config.poll_ms);
            entry
                .progress
                .phase("publishing", "copy_main_graph", None, "items");
            self.store.create(id).map_err(text)?;
        }
        let mut service = self.service(id, &entry.progress)?;
        if service.freshness().map_err(text)?.indexed_at.is_some() {
            entry.open(self.readers(id, &entry.progress)?);
        }
        Ok(Some(Builder {
            published: service.source_files().map_err(text)?,
            service,
            debounce: Debouncer::new(self.config.debounce_ms),
            started: Instant::now(),
            next_docs: Instant::now(),
        }))
    }

    /// Incremental build; the baseline is read from storage instead of being kept in memory
    /// for every worktree.
    fn build(&self, config: &Config, service: &mut AtlasService) -> Result<FileHashes, String> {
        let _one_at_a_time = lock(&self.gate);
        let mut coordinator = IndexCoordinator::new(config.clone())
            .with_log(self.log.clone())
            .without_checkpoint();
        coordinator.restore_from(service)?;
        coordinator.index_changes(service)?;
        Ok(coordinator.published_files().cloned().unwrap_or_default())
    }

    /// Removes the longest unused graphs until one more fits.
    fn make_room(&self, worker: &mut Worker) -> Result<(), String> {
        let max = self.config.max_worktree_graphs;
        if max == 0 {
            return Err("graphs of worktrees are turned off (worktrees.max_graphs: 0)".into());
        }
        loop {
            let stored = self.store.stored().map_err(|error| error.message)?;
            if stored.len() < max {
                return Ok(());
            }
            let least_used = stored.iter().min_by_key(|id| self.last_use(id));
            let Some(id) = least_used.filter(|id| !self.last_use(id).0) else {
                return Err(format!(
                    "{max} worktree graphs are in use ({}); raise worktrees.max_graphs in .atlas/setup.yaml or wait until one is idle",
                    stored.join(", ")
                ));
            };
            eprintln!("worktree {id}: removing the unused graph");
            self.remove(worker, id)?;
        }
    }

    /// Orders graphs for removal: idle before used, never requested before all others.
    fn last_use(&self, id: &str) -> (bool, Option<Instant>) {
        self.requested(id).map_or((false, None), |entry| {
            (self.in_use(&entry), Some(*lock(&entry.used)))
        })
    }

    /// Marks the stored graphs that must go: all of them after a reset, those of worktrees
    /// outside `ids`, and those above the limit an earlier process had.
    fn condemn(&self, worker: &mut Worker, ids: &BTreeSet<String>) -> Result<(), String> {
        let discard = self.discard.load(Ordering::SeqCst);
        if !discard && worker.registered.as_ref() == Some(ids) {
            return Ok(());
        }
        let stored = self.store.stored().map_err(|error| error.message)?;
        // Cleared only now: a failure above must not lose the reset.
        let discard = self.discard.swap(false, Ordering::SeqCst);
        let (mut kept, gone): (Vec<_>, Vec<_>) = stored
            .into_iter()
            .partition(|id| !discard && ids.contains(id));
        worker.condemned.extend(gone);
        // Within one process the limit holds: `make_room` precedes every new graph.
        if worker.registered.is_none() {
            kept.sort_by_key(|id| std::cmp::Reverse(self.last_use(id)));
            let above = kept.into_iter().skip(self.config.max_worktree_graphs);
            worker.condemned.extend(above);
        }
        worker.registered = Some(ids.clone());
        Ok(())
    }

    /// Tries every condemned graph; what fails is tried again at the next step.
    fn remove_condemned(&self, worker: &mut Worker) {
        for id in worker.condemned.clone() {
            if let Err(error) = self.remove(worker, &id) {
                eprintln!("worktree {id}: {error}");
                if let Some(entry) = self.requested(&id) {
                    *lock(&entry.problem) =
                        Some(format!("its outdated graph is not removed yet: {error}"));
                }
            }
        }
    }

    /// Waits for running requests, closes the connections, then removes the graph.
    fn remove(&self, worker: &mut Worker, id: &str) -> Result<(), String> {
        if let Some(entry) = self.requested(id) {
            entry.close();
        }
        worker.builders.remove(id);
        worker.retry_at.remove(id);
        self.store.remove(id).map_err(|error| error.message)?;
        worker.condemned.remove(id);
        Ok(())
    }

    fn entry(&self, id: &str) -> Arc<Entry> {
        let mut entries = lock(&self.entries);
        let entry = entries.entry(id.to_owned()).or_insert_with(|| {
            Arc::new(Entry {
                progress: IndexingProgress::default(),
                readers: RwLock::new(None),
                used: Mutex::new(Instant::now()),
                problem: Mutex::new(None),
            })
        });
        if !self.in_use(entry) {
            // Not checked since the worktree went idle, so it may be long gone.
            *lock(&entry.problem) = None;
        }
        *lock(&entry.used) = Instant::now();
        entry.clone()
    }

    fn requested(&self, id: &str) -> Option<Arc<Entry>> {
        lock(&self.entries).get(id).cloned()
    }

    fn in_use(&self, entry: &Entry) -> bool {
        lock(&entry.used).elapsed() <= self.idle_after
    }

    fn service(&self, id: &str, progress: &IndexingProgress) -> Result<AtlasService, String> {
        let repository = self.store.open(id).map_err(|error| error.message)?;
        Ok(AtlasService::new(repository)
            .with_progress(progress.clone())
            .with_worktree(id))
    }

    fn readers(&self, id: &str, progress: &IndexingProgress) -> Result<Arc<ServicePool>, String> {
        let services = (0..READERS).map(|_| self.service(id, progress));
        Ok(ServicePool::new(services.collect::<Result<_, _>>()?))
    }
}

impl Entry {
    fn is_ready(&self) -> bool {
        self.readers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn open(&self, pool: Arc<ServicePool>) {
        *self.readers.write().unwrap_or_else(PoisonError::into_inner) = Some(pool);
    }

    /// Returns after the running requests have finished.
    fn close(&self) {
        *self.readers.write().unwrap_or_else(PoisonError::into_inner) = None;
        self.progress.wait();
    }

    fn not_ready(&self, id: &str) -> String {
        let reason = lock(&self.problem).clone().unwrap_or_else(|| {
            let status = self.progress.snapshot();
            format!(
                "it is being prepared ({}/{} {}, {}s), try again shortly",
                status.state,
                status.stage,
                status.detail,
                status.elapsed_ms / 1000
            )
        });
        format!("worktree {id} has no graph yet: {reason}. atlas_grep and atlas_read by path already answer from its files; the main checkout's graph is not used instead")
    }
}
