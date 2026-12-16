//! Does an incrementally maintained graph equal a full rebuild? The check drives the same
//! coordinator and service as the server, on a temporary copy of the project.
pub mod edits;

use crate::{
    analyzer::{incremental::INFERRED_RETURN, AnalysisOptions, PluginRegistry},
    config::Config,
    domain::{Diagnostic, Node, Result},
    indexer::IndexCoordinator,
    memory_budget::{MemoryBudget, Spill},
    project::discover,
    repository::{MemoryRepository, Repository},
    service::AtlasService,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

pub struct CheckOptions {
    /// Files edited per kind of edit.
    pub files: usize,
    /// Keeps the checked graph; must be empty. In memory by default.
    pub repository: Option<Box<dyn Repository>>,
    /// Builds the plugins of every run.
    pub plugins: fn() -> PluginRegistry,
}
impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            files: 5,
            repository: None,
            plugins: crate::plugins::registry,
        }
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub edits: usize,
    /// One line per group of equal differences.
    pub differences: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    ShiftLines,
    WidenReturn,
    ChangeRenderParam,
    ChangeColumnType,
    RemoveTemplate,
    RemoveSource,
}
const EDITS: [(Edit, &str); 6] = [
    (Edit::ShiftLines, "shifted lines"),
    (Edit::WidenReturn, "another inferred return type"),
    (Edit::ChangeRenderParam, "another render parameter type"),
    (Edit::ChangeColumnType, "another column type"),
    (Edit::RemoveTemplate, "removed templates"),
    (Edit::RemoveSource, "removed classes and schemas"),
];

/// Never writes to `config.project_root`. `log` receives progress lines.
pub fn check(
    config: &Config,
    options: CheckOptions,
    log: &mut dyn FnMut(String),
) -> std::result::Result<Outcome, String> {
    let copy = ProjectCopy::new(config)?;
    let mut config = config.clone();
    config.project_root = copy.root.clone();
    let mut checker = Checker {
        service: AtlasService::new(
            options
                .repository
                .unwrap_or_else(|| Box::new(MemoryRepository::new())),
        ),
        coordinator: IndexCoordinator::with_plugins(config.clone(), (options.plugins)()),
        plugins: options.plugins,
        config,
        originals: BTreeMap::new(),
        outcome: Outcome::default(),
        log,
    };
    let stored = checker.service.source_files().map_err(|e| e.to_string())?;
    let paths = checker.service.source_paths().map_err(|e| e.to_string())?;
    if !stored.is_empty() || !paths.is_empty() {
        return Err("the check database already holds a graph; use an empty one".into());
    }
    checker.run(options.files)?;
    Ok(checker.outcome)
}

struct Checker<'a> {
    config: Config,
    plugins: fn() -> PluginRegistry,
    /// The incrementally maintained graph.
    service: AtlasService,
    coordinator: IndexCoordinator,
    /// Sources before the first edit.
    originals: BTreeMap<String, String>,
    outcome: Outcome,
    log: &'a mut dyn FnMut(String),
}
impl Checker<'_> {
    fn run(&mut self, files: usize) -> std::result::Result<(), String> {
        self.coordinator
            .set_memory(MemoryBudget::with_spill(Spill::Never));
        self.coordinator.index(&mut self.service)?;
        self.compare("spilled to disk")?;
        self.coordinator
            .set_memory(MemoryBudget::from_limit_mb(self.config.memory_limit_mb));
        let nodes = self.service.nodes().map_err(|e| e.to_string())?;
        let candidates = Candidates::new(nodes, &self.config);
        for (edit, title) in EDITS {
            let edited = self.series(edit, candidates.of(edit), files)?;
            if edited == 0 {
                (self.log)(format!("{title}: the project has no such files"));
                continue;
            }
            self.compare(title)?;
        }
        // A restart must not lose what the next edits depend on.
        self.coordinator = IndexCoordinator::with_plugins(self.config.clone(), (self.plugins)());
        self.coordinator.restore_from(&mut self.service)?;
        for (path, source) in std::mem::take(&mut self.originals) {
            self.write(&path, &source)?;
            self.index_edit(&format!("restore {path}"))?;
        }
        self.compare("restored sources after a restart")
    }

    /// Edits `files` candidates taken evenly from the list, one publication each.
    fn series(
        &mut self,
        edit: Edit,
        candidates: &[Candidate],
        files: usize,
    ) -> std::result::Result<usize, String> {
        let mut edited = BTreeSet::new();
        let size = candidates.len().div_ceil(files.max(1)).max(1);
        for range in candidates.chunks(size) {
            for candidate in range {
                if edited.contains(&candidate.path) || !self.apply(edit, candidate)? {
                    continue;
                }
                self.index_edit(&format!("{edit:?} {}", candidate.path))?;
                edited.insert(candidate.path.clone());
                break;
            }
        }
        Ok(edited.len())
    }
    fn apply(&mut self, edit: Edit, candidate: &Candidate) -> std::result::Result<bool, String> {
        let full = self.config.project_root.join(&candidate.path);
        let Ok(source) = fs::read_to_string(&full) else {
            return Ok(false);
        };
        let changed = match edit {
            Edit::ShiftLines => edits::shift_lines(&source),
            Edit::WidenReturn => edits::widen_return(&source, &candidate.name),
            Edit::ChangeRenderParam => edits::change_render_param(&source),
            Edit::ChangeColumnType => edits::change_column_type(&source),
            Edit::RemoveTemplate | Edit::RemoveSource => {
                fs::remove_file(&full).map_err(|e| e.to_string())?;
                self.originals
                    .entry(candidate.path.clone())
                    .or_insert(source);
                return Ok(true);
            }
        };
        let Some(changed) = changed else {
            return Ok(false);
        };
        self.originals
            .entry(candidate.path.clone())
            .or_insert(source);
        self.write(&candidate.path, &changed)?;
        Ok(true)
    }
    fn write(&self, path: &str, source: &str) -> std::result::Result<(), String> {
        fs::write(self.config.project_root.join(path), source).map_err(|e| e.to_string())
    }
    fn index_edit(&mut self, title: &str) -> std::result::Result<(), String> {
        let started = Instant::now();
        self.coordinator.index_changes(&mut self.service)?;
        self.outcome.edits += 1;
        let scope = match self.coordinator.last_scope() {
            Some(scope) => format!("{} files", scope.len()),
            None => "full rebuild".into(),
        };
        (self.log)(format!(
            "{title}: {scope}, {:.1} s",
            started.elapsed().as_secs_f32()
        ));
        Ok(())
    }

    /// The maintained graph against a full rebuild of the same sources.
    fn compare(&mut self, title: &str) -> std::result::Result<(), String> {
        let started = Instant::now();
        let mut service = AtlasService::new(Box::new(MemoryRepository::new()));
        let mut coordinator = IndexCoordinator::with_plugins(self.config.clone(), (self.plugins)());
        coordinator.set_memory(MemoryBudget::with_spill(Spill::Always));
        let report = coordinator.index(&mut service)?;
        let found = differences(&mut self.service, &mut service).map_err(|e| e.to_string())?;
        drop(service);
        (self.log)(format!(
            "{title}: {} nodes, {} edges, {} kinds of differences, {:.1} s",
            report.nodes,
            report.edges,
            found.len(),
            started.elapsed().as_secs_f32()
        ));
        for difference in &found {
            (self.log)(format!("DIFFERENCE {difference}"));
        }
        if !found.is_empty() {
            // The next series must report only its own differences.
            self.coordinator.index(&mut self.service)?;
        }
        self.outcome
            .differences
            .extend(found.into_iter().map(|line| format!("{title}: {line}")));
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    path: String,
    /// Function to edit, when the edit needs one.
    name: String,
}
/// Files suitable for each kind of edit, sorted by path.
struct Candidates {
    sources: Vec<Candidate>,
    functions: Vec<Candidate>,
    templates: Vec<Candidate>,
    schemas: Vec<Candidate>,
    /// Files that declare classes or tables.
    declaring: Vec<Candidate>,
}
impl Candidates {
    fn new(nodes: Vec<Node>, config: &Config) -> Self {
        let options = AnalysisOptions {
            declaration_paths: config.declaration_paths.clone(),
            ..Default::default()
        };
        let select = |test: &dyn Fn(&Node) -> bool, named: bool| -> Vec<Candidate> {
            let found: BTreeSet<(String, String)> = nodes
                .iter()
                .filter(|n| !n.span.path.is_empty() && test(n))
                .filter(|n| !options.declaration_only(&n.span.path))
                .map(|n| {
                    let name = if named { n.name.clone() } else { String::new() };
                    (n.span.path.clone(), name)
                })
                .collect();
            let candidate = |(path, name)| Candidate { path, name };
            found.into_iter().map(candidate).collect()
        };
        let sql = |n: &Node| n.span.path.ends_with(".sql");
        let class = |n: &Node| matches!(n.kind.as_str(), "class" | "interface" | "trait");
        Self {
            sources: select(&|n| n.span.path.ends_with(".php") || sql(n), false),
            functions: select(
                &|n| n.metadata[INFERRED_RETURN].is_string() && n.metadata["closure"] != true,
                true,
            ),
            templates: select(&|n| n.kind == "view", false),
            schemas: select(&sql, false),
            declaring: select(&|n| class(n) || sql(n), false),
        }
    }
    fn of(&self, edit: Edit) -> &[Candidate] {
        match edit {
            Edit::ShiftLines | Edit::ChangeRenderParam => &self.sources,
            Edit::WidenReturn => &self.functions,
            Edit::RemoveTemplate => &self.templates,
            Edit::RemoveSource => &self.declaring,
            Edit::ChangeColumnType => &self.schemas,
        }
    }
}

/// Groups of equal differences: count, what differs, one example. Graphs are compared by
/// hashes, so only one copy of one table is in memory at a time.
fn differences(actual: &mut AtlasService, expected: &mut AtlasService) -> Result<Vec<String>> {
    let mut groups: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut add = |what: String, example: String| {
        groups.entry(what).or_insert((0, example)).0 += 1;
    };
    let stored = digests(actual.nodes()?, |n| &n.id);
    let changes = Changes::new(stored, digests(expected.nodes()?, |n| &n.id));
    changes.describe(
        "node",
        &mut |id| actual.stored_node(id).map(to_row),
        &mut |id| expected.stored_node(id).map(to_row),
        &mut add,
    )?;
    let stored = digests(actual.edges()?, |e| &e.id);
    let changes = Changes::new(stored, digests(expected.edges()?, |e| &e.id));
    changes.describe(
        "edge",
        &mut |id| actual.stored_edge(id).map(to_row),
        &mut |id| expected.stored_edge(id).map(to_row),
        &mut add,
    )?;
    let texts = |diagnostics: Vec<Diagnostic>| -> BTreeSet<String> {
        let text = |d: Diagnostic| format!("{}:{} {} {}", d.path, d.line, d.code, d.message);
        diagnostics.into_iter().map(text).collect()
    };
    let (left, right) = (texts(actual.diagnostics()?), texts(expected.diagnostics()?));
    for text in right.difference(&left) {
        add("missing diagnostic".into(), text.clone());
    }
    for text in left.difference(&right) {
        add("extra diagnostic".into(), text.clone());
    }
    Ok(groups
        .into_iter()
        .map(|(what, (count, example))| format!("{count} × {what}, e.g. {example}"))
        .collect())
}

fn to_row<T: serde::Serialize>(item: Option<T>) -> Value {
    serde_json::to_value(item).unwrap_or_default()
}

/// Content hash by ID. Revisions count publications, not facts.
fn digests<T: serde::Serialize>(items: Vec<T>, id: impl Fn(&T) -> &str) -> HashMap<String, u64> {
    let digest = |item: T| {
        let key = id(&item).to_owned();
        let mut row = to_row(Some(item));
        row["id"] = Value::Null;
        row["revision"] = Value::Null;
        let mut hasher = DefaultHasher::new();
        row.to_string().hash(&mut hasher);
        (key, hasher.finish())
    };
    items.into_iter().map(digest).collect()
}

/// IDs that differ between two graphs.
#[derive(Default)]
struct Changes {
    missing: Vec<String>,
    extra: Vec<String>,
    changed: Vec<String>,
}
impl Changes {
    fn new(mut actual: HashMap<String, u64>, expected: HashMap<String, u64>) -> Self {
        let mut changes = Self::default();
        let mut missing = Vec::new();
        for (id, digest) in expected {
            match actual.remove(&id) {
                None => missing.push((id, digest)),
                Some(stored) if stored != digest => changes.changed.push(id),
                Some(_) => {}
            }
        }
        // Publication keeps the ID of a fact it recognizes, so corrections stay attached.
        let mut renamed: HashMap<u64, Vec<String>> = HashMap::new();
        for (id, digest) in actual {
            renamed.entry(digest).or_default().push(id);
        }
        for (id, digest) in missing {
            if renamed.get_mut(&digest).and_then(Vec::pop).is_none() {
                changes.missing.push(id);
            }
        }
        changes.extra = renamed.into_values().flatten().collect();
        for ids in [
            &mut changes.missing,
            &mut changes.extra,
            &mut changes.changed,
        ] {
            ids.sort();
        }
        changes
    }
    fn describe(
        &self,
        object: &str,
        actual: &mut dyn FnMut(&str) -> Result<Value>,
        expected: &mut dyn FnMut(&str) -> Result<Value>,
        add: &mut dyn FnMut(String, String),
    ) -> Result<()> {
        for id in &self.missing {
            let (kind, example) = summary(&expected(id)?);
            add(format!("missing {object} `{kind}`"), example);
        }
        for id in &self.extra {
            let (kind, example) = summary(&actual(id)?);
            add(format!("extra {object} `{kind}`"), example);
        }
        for id in &self.changed {
            let row = expected(id)?;
            let (kind, example) = summary(&row);
            let changes = changed_fields(&actual(id)?, &row);
            let fields: Vec<&str> = changes.iter().map(|(field, _)| field.as_str()).collect();
            let values: Vec<&str> = changes.iter().map(|(_, values)| values.as_str()).collect();
            add(
                format!("{object} `{kind}` differs in {}", fields.join(", ")),
                format!("{example}: {}", values.join("; ")),
            );
        }
        Ok(())
    }
}

/// Kind and a line that identifies the object to a reader.
fn summary(row: &Value) -> (String, String) {
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    let mut example = format!(
        "{} ({}:{})",
        text(&row["id"]),
        text(&row["span"]["path"]),
        row["span"]["start_line"]
    );
    if let Some(from) = row["from"].as_str() {
        example += &format!(" from {from} to {}", row["to"]);
    }
    (text(&row["kind"]), example)
}

/// `(field, "actual instead of expected")`.
fn changed_fields(actual: &Value, expected: &Value) -> Vec<(String, String)> {
    let empty = serde_json::Map::new();
    let fields = |value: &Value| value.as_object().unwrap_or(&empty).clone();
    let mut changes = Vec::new();
    let mut compare = |prefix: &str, left: &Value, right: &Value| {
        let (left, right) = (fields(left), fields(right));
        let names: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        for name in names {
            let skipped = prefix.is_empty() && matches!(name.as_str(), "revision" | "metadata");
            let (a, b) = (left.get(name), right.get(name));
            if !skipped && a != b {
                let text = |v: Option<&Value>| {
                    let text = v.map(Value::to_string).unwrap_or_else(|| "nothing".into());
                    text.chars().take(160).collect::<String>()
                };
                changes.push((
                    format!("{prefix}{name}"),
                    format!("{name} {} instead of {}", text(a), text(b)),
                ));
            }
        }
    };
    compare("", actual, expected);
    compare("metadata.", &actual["metadata"], &expected["metadata"]);
    changes
}

/// Copy of the indexed sources; removed on drop.
struct ProjectCopy {
    root: PathBuf,
}
impl ProjectCopy {
    fn new(config: &Config) -> std::result::Result<Self, String> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "atlas-check-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let temporary = std::env::temp_dir();
        let root = temporary
            .canonicalize()
            .map_err(|e| e.to_string())?
            .join(name);
        fs::create_dir(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
        let copy = Self { root };
        for dir in config.watch_dirs.iter().chain(&config.declaration_paths) {
            if config.project_root.join(dir).is_dir() {
                fs::create_dir_all(copy.root.join(dir)).map_err(|e| e.to_string())?;
            }
        }
        for path in discover(config)?.files.keys() {
            let target = copy.root.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            copy_contents(&config.project_root.join(path), &target)?;
        }
        Ok(copy)
    }
}
impl Drop for ProjectCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
/// Without permissions: a read-only source must stay editable in the copy.
fn copy_contents(from: &Path, to: &Path) -> std::result::Result<(), String> {
    let bytes = fs::read(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    fs::write(to, bytes).map_err(|e| format!("cannot write {}: {e}", to.display()))
}
