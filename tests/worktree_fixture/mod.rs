//! A project with linked worktrees and an in-memory store of their graphs.
#![allow(dead_code)]
use code_atlas::{
    config::Config,
    domain::*,
    indexer::IndexCoordinator,
    repository::{MemoryRepository, Repository},
    service::AtlasService,
    worktree_graphs::{WorktreeGraphs, WorktreeStore},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

/// Several connections to one in-memory database.
#[derive(Clone, Default)]
pub struct Shared(Arc<Mutex<MemoryRepository>>);

impl Shared {
    fn inner(&self) -> MutexGuard<'_, MemoryRepository> {
        self.0.lock().unwrap()
    }
    pub fn service(&self) -> AtlasService {
        AtlasService::new(Box::new(self.clone()))
    }
}

macro_rules! forward {
    ($($name:ident($($arg:ident: $type:ty),*) -> $out:ty;)*) => {
        $(fn $name(&mut self, $($arg: $type),*) -> Result<$out> { self.inner().$name($($arg),*) })*
    };
}

impl Repository for Shared {
    forward! {
        begin() -> ();
        commit() -> ();
        rollback() -> ();
        nodes() -> Vec<Node>;
        edges() -> Vec<Edge>;
        node(id: &str) -> Option<Node>;
        edge(id: &str) -> Option<Edge>;
        put_node(node: &Node) -> ();
        put_edge(edge: &Edge) -> ();
        delete_node(id: &str) -> ();
        delete_edge(id: &str) -> ();
        corrections() -> Vec<StoredCorrection>;
        put_correction(correction: &StoredCorrection) -> ();
        diagnostics() -> Vec<Diagnostic>;
        set_diagnostics(diagnostics: &[Diagnostic]) -> ();
        delivery(id: &str) -> Option<Delivery>;
        deliveries(from: i64, to: i64) -> Vec<Delivery>;
        put_delivery(delivery: &Delivery) -> ();
        meta(key: &str) -> Option<String>;
        set_meta(key: &str, value: &str) -> ();
        source_files() -> BTreeMap<String, String>;
        replace_source_files(files: &BTreeMap<String, String>) -> ();
        upsert_source_files(upsert: &BTreeMap<String, String>, remove: &[String]) -> ();
        reset() -> ();
    }
}

#[derive(Clone, Default)]
pub struct MemoryStore {
    pub main: Shared,
    pub graphs: Arc<Mutex<BTreeMap<String, Shared>>>,
    pub copies: Arc<Mutex<usize>>,
    /// Graphs whose removal fails.
    pub stuck: Arc<Mutex<BTreeSet<String>>>,
}

impl MemoryStore {
    pub fn ids(&self) -> Vec<String> {
        self.graphs.lock().unwrap().keys().cloned().collect()
    }
}

impl WorktreeStore for MemoryStore {
    fn stored(&self) -> Result<Vec<String>> {
        Ok(self.ids())
    }
    fn create(&self, id: &str) -> Result<()> {
        *self.copies.lock().unwrap() += 1;
        let (mut main, mut copy) = (self.main.clone(), Shared::default());
        copy.put_nodes(&main.nodes()?)?;
        copy.put_edges(&main.edges()?)?;
        copy.replace_source_files(&main.source_files()?)?;
        self.graphs.lock().unwrap().insert(id.into(), copy);
        Ok(())
    }
    fn open(&self, id: &str) -> Result<Box<dyn Repository>> {
        let graphs = self.graphs.lock().unwrap();
        let graph = graphs.get(id).ok_or_else(|| AtlasError::missing(id))?;
        Ok(Box::new(graph.clone()))
    }
    fn remove(&self, id: &str) -> Result<()> {
        if self.stuck.lock().unwrap().contains(id) {
            return Err(AtlasError::storage("simulated failure"));
        }
        self.graphs.lock().unwrap().remove(id);
        Ok(())
    }
}

pub struct Project {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub config: Config,
    pub store: MemoryStore,
}

pub fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

impl Project {
    /// `app/a.php` and `app/b.php`, already indexed as the main graph.
    pub fn new(max_graphs: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        write(&root.join(".git/HEAD"), "ref: refs/heads/master\n");
        write(
            &root.join("app/a.php"),
            "<?php class A { function base() {} }",
        );
        write(
            &root.join("app/b.php"),
            "<?php class B { function run() { (new A())->base(); } }",
        );
        let mut config = Config::from_map(&BTreeMap::from([
            ("ATLAS_PROJECT_ROOT".into(), root.display().to_string()),
            ("ATLAS_DATABASE_URL".into(), "dbname=test".into()),
            ("ATLAS_AGENT_TOKEN".into(), "agent".into()),
            ("ATLAS_REVIEW_TOKEN".into(), "reviewer".into()),
            ("ATLAS_FRAMEWORK_PLUGINS".into(), "[]".into()),
            ("ATLAS_DEBOUNCE_MS".into(), "0".into()),
        ]))
        .unwrap();
        config.max_worktree_graphs = max_graphs;
        let store = MemoryStore::default();
        IndexCoordinator::new(config.clone())
            .index(&mut store.main.service())
            .unwrap();
        Self {
            _dir: dir,
            root,
            config,
            store,
        }
    }

    /// `git worktree add .claude/worktrees/<id>`: the same files as the main checkout.
    pub fn add(&self, id: &str) -> PathBuf {
        let checkout = self.root.join(".claude/worktrees").join(id);
        for file in ["app/a.php", "app/b.php"] {
            write(
                &checkout.join(file),
                &fs::read_to_string(self.root.join(file)).unwrap(),
            );
        }
        let record = self.root.join(".git/worktrees").join(id);
        write(
            &record.join("gitdir"),
            &checkout.join(".git").display().to_string(),
        );
        write(&record.join("HEAD"), &format!("ref: refs/heads/{id}\n"));
        write(
            &checkout.join(".git"),
            &format!("gitdir: {}\n", record.display()),
        );
        checkout
    }

    pub fn remove(&self, id: &str) {
        fs::remove_dir_all(self.root.join(".git/worktrees").join(id)).unwrap();
        fs::remove_dir_all(self.root.join(".claude/worktrees").join(id)).unwrap();
    }

    pub fn graphs(&self, idle_after: Duration) -> WorktreeGraphs {
        WorktreeGraphs::new(self.config.clone(), Box::new(self.store.clone()))
            .with_timing(idle_after, Duration::ZERO)
    }
}
