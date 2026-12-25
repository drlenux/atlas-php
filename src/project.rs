use crate::config::Config;
use md5::{Digest, Md5};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// path → MD5 hex of file contents (same as `atlas_source_files.content_hash`).
pub type FileHashes = BTreeMap<String, String>;

#[derive(Debug, Default)]
pub struct Discovery {
    pub files: FileHashes,
    pub diagnostics: Vec<String>,
}

pub fn discover(config: &Config) -> Result<Discovery, String> {
    if !config.project_root.is_dir() {
        return Err("project root unavailable".into());
    }
    let extensions = crate::plugins::registry()
        .extensions(&config.language_plugins, &config.framework_plugins)?;
    let mut scan = Discovery::default();
    for (relative, path, metadata) in iter_source_files(config, Some(&extensions))? {
        if metadata.len() > config.max_file_bytes {
            scan.diagnostics
                .push(format!("{relative}: file exceeds ATLAS_MAX_FILE_BYTES"));
            continue;
        }
        let mut file =
            fs::File::open(&path).map_err(|error| format!("cannot read {relative}: {error}"))?;
        let mut hasher = Md5::new();
        let mut buffer = [0_u8; 16_384];
        let mut bytes = 0;
        loop {
            let length = file.read(&mut buffer).map_err(|error| error.to_string())?;
            if length == 0 {
                break;
            }
            bytes += length as u64;
            if bytes > config.max_file_bytes {
                return Err(format!("{relative}: file grew beyond size limit"));
            }
            hasher.update(&buffer[..length]);
        }
        scan.files
            .insert(relative, format!("{:x}", hasher.finalize()));
    }
    Ok(scan)
}

/// Every file under the watched tree (same exclusion rules as indexing, any extension).
/// Text search decides itself about size and binary content.
pub fn list_source_paths(config: &Config) -> Result<Vec<String>, String> {
    if !config.project_root.is_dir() {
        return Err("project root unavailable".into());
    }
    let mut paths: Vec<String> = iter_source_files(config, None)?
        .into_iter()
        .map(|(relative, _, _)| relative)
        .collect();
    paths.sort();
    // A path can appear twice when it is both a watch root and a declaration root.
    paths.dedup();
    Ok(paths)
}

/// Parts of `roots` that intersect `prefix`: the prefix itself when a root contains it,
/// or the root when the prefix contains that root.
fn clip_roots(roots: &[String], prefix: &str) -> Vec<String> {
    let within = |path: &str, base: &str| path == base || path.starts_with(&format!("{base}/"));
    let mut clipped = BTreeSet::new();
    for root in roots {
        let root = root.trim_end_matches('/');
        if root.is_empty() || root == "." || within(prefix, root) {
            clipped.insert(prefix.to_owned());
        } else if within(root, prefix) {
            clipped.insert(root.to_owned());
        }
    }
    clipped.into_iter().collect()
}

/// Discovery knobs for withGrep without a full runtime [`Config`].
pub struct SourceWalk<'a> {
    pub project_root: &'a Path,
    pub watch_dirs: &'a [String],
    pub excludes: &'a [String],
    pub include_vendor: bool,
    pub declaration_paths: &'a [String],
    pub language_plugins: &'a [String],
    pub framework_plugins: &'a [String],
    pub max_file_bytes: u64,
}

impl SourceWalk<'_> {
    pub fn list_paths(&self) -> Result<Vec<String>, String> {
        self.list_paths_under(None)
    }

    /// When `under` is set (atlas_grep `path_prefix`), walk only that file or subtree.
    ///
    /// The prefix is clipped to the same roots as a full walk: `watch_dirs`, plus `vendor`
    /// when `include_vendor`. `declaration_paths` are for indexing only — grep does not
    /// treat them as an implicit vendor allow-list; callers must pass `include_vendor`.
    /// When the prefix is under vendor, it is stored as `declaration_paths` with
    /// `include_vendor = false` so `excluded()` allows that subtree without opening all
    /// of `vendor/`.
    pub fn list_paths_under(&self, under: Option<&str>) -> Result<Vec<String>, String> {
        let under = under
            .map(|p| p.trim_end_matches('/'))
            .filter(|p| !p.is_empty());
        let (watch_dirs, include_vendor, declaration_paths) = match under {
            Some(prefix) => {
                let library_roots = if self.include_vendor {
                    vec!["vendor".to_owned()]
                } else {
                    Vec::new()
                };
                (
                    clip_roots(self.watch_dirs, prefix),
                    false,
                    clip_roots(&library_roots, prefix),
                )
            }
            None => (
                self.watch_dirs.to_vec(),
                self.include_vendor,
                // Grep scope ignores declaration_paths; indexing uses Config directly.
                Vec::new(),
            ),
        };
        let config = Config {
            database_url: String::new(),
            project_root: self.project_root.to_path_buf(),
            bind: "127.0.0.1:0".parse().expect("bind"),
            debounce_ms: 0,
            poll_ms: 1,
            watch_dirs,
            excludes: self.excludes.to_vec(),
            grep_excludes: self.excludes.to_vec(),
            read_excludes: Vec::new(),
            areas: Vec::new(),
            include_vendor,
            declaration_paths,
            language_plugins: self.language_plugins.to_vec(),
            framework_plugins: self.framework_plugins.to_vec(),
            language_versions: BTreeMap::new(),
            max_file_bytes: self.max_file_bytes,
            grep_max_file_bytes: self.max_file_bytes,
            test_paths: Vec::new(),
            max_analysis_bytes: self.max_file_bytes,
            max_graph_elements: 1,
            analysis_timeout_secs: 1,
            cpu_limit: 1.0,
            index_workers: 1,
            memory_limit_mb: 64,
            max_context_nodes: 1,
            max_context_depth: 0,
            max_request_bytes: 1024,
            agent_token: "x".into(),
            review_token: "y".into(),
            allowed_origins: vec![],
            logging: crate::logging::LoggingConfig::default(),
            mcp_hook: crate::mcp_hook::McpHook::default(),
            omit_resolutions: Vec::new(),
            ollama_enabled: false,
            ollama_model: "nomic-embed-text".into(),
            ollama_url: "http://127.0.0.1:11434".into(),
            max_worktree_graphs: 0,
            check_updates: false,
            host_project_root: None,
        };
        list_source_paths(&config)
    }
}

/// `extensions: None` lists every regular file (text search); `Some` only analyzer inputs.
fn iter_source_files(
    config: &Config,
    extensions: Option<&BTreeSet<String>>,
) -> Result<Vec<(String, PathBuf, fs::Metadata)>, String> {
    let mut files = Vec::new();
    let mut visited = HashSet::new();
    // Compare against the real root: on macOS /var → /private/var, so a
    // non-canonical project_root would make every directory look escaped.
    let root = config
        .project_root
        .canonicalize()
        .map_err(|error| format!("cannot resolve project root: {error}"))?;
    let mut pending: Vec<PathBuf> = config.watch_dirs.iter().map(|dir| root.join(dir)).collect();
    if config.include_vendor && root.join("vendor").is_dir() {
        pending.push(root.join("vendor"));
    } else {
        // Declaration-only library paths; a missing path is simply absent.
        pending.extend(config.declaration_paths.iter().map(|dir| root.join(dir)));
    }
    while let Some(path) = pending.pop() {
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| "path escaped project")?
            .to_string_lossy()
            .replace('\\', "/");
        if excluded(&relative, config) {
            continue;
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("cannot inspect {relative}: {error}")),
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            let canonical = path.canonicalize().map_err(|error| error.to_string())?;
            if !canonical.starts_with(&root) || !visited.insert(canonical) {
                continue;
            }
            let entries: Vec<PathBuf> = fs::read_dir(&path)
                .map_err(|error| format!("cannot read {relative}: {error}"))?
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<_, _>>()
                .map_err(|error| error.to_string())?;
            // A linked worktree inside the project is another checkout of the same code.
            if path != root
                && entries.iter().any(|entry| entry.ends_with(".git"))
                && crate::worktree::is_linked(&path)
            {
                continue;
            }
            pending.extend(entries);
        } else if metadata.is_file()
            && extensions.is_none_or(|extensions| {
                path.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|extension| extensions.contains(&extension.to_ascii_lowercase()))
            })
        {
            files.push((relative, path, metadata));
        }
    }
    Ok(files)
}

/// Tool, VCS and IDE directories: never project source.
const INTERNAL: &[&str] = &[
    ".git",
    ".idea",
    ".vscode",
    ".agents",
    ".codex",
    ".claude",
    ".atlas",
    "node_modules",
    "target",
];

/// Tool/VCS/IDE directories and `.env` files: never indexed, searched or read.
pub fn always_excluded(relative: &str) -> bool {
    relative.split('/').any(|part| INTERNAL.contains(&part))
        || Path::new(relative)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == ".env" || name.starts_with(".env."))
}

/// Where `relative` really is under `root`, with every symbolic link resolved; `None` when
/// that is outside. Scope rules apply to this path: a link's own name proves nothing.
pub fn real_path(root: &Path, relative: &str) -> std::io::Result<Option<String>> {
    let root = root.canonicalize()?;
    let target = root.join(relative).canonicalize()?;
    Ok(target
        .strip_prefix(&root)
        .ok()
        .map(|inside| inside.to_string_lossy().replace('\\', "/")))
}

/// `relative` falls under one of `patterns` (prefix, wildcard path or file-name pattern).
pub fn matches_exclusion(relative: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim_end_matches('/');
        relative == pattern
            || relative.starts_with(&format!("{pattern}/"))
            || wildcard(pattern.as_bytes(), relative.as_bytes())
            || (!pattern.contains('/')
                && Path::new(relative).file_name().is_some_and(|name| {
                    wildcard(pattern.as_bytes(), name.to_string_lossy().as_bytes())
                }))
    })
}

fn excluded(relative: &str, config: &Config) -> bool {
    if always_excluded(relative) {
        return true;
    }
    let declared = config.declaration_paths.iter().any(|prefix| {
        let prefix = prefix.trim_end_matches('/');
        relative == prefix || relative.starts_with(&format!("{prefix}/"))
    });
    if relative
        .split('/')
        .any(|part| part == "vendor" && !config.include_vendor && !declared)
    {
        return true;
    }
    matches_exclusion(relative, &config.excludes)
}

// '*' matches any sequence (including '/'); '?' matches one byte. No shell is used.
fn wildcard(pattern: &[u8], value: &[u8]) -> bool {
    let (mut p, mut v, mut star, mut matched) = (0, 0, None, 0);
    while v < value.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            matched = v;
        } else if let Some(position) = star {
            p = position + 1;
            matched += 1;
            v = matched;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// Files whose content differs from the published build, including new and removed
/// files, in path order.
pub fn pending_paths(published: &FileHashes, current: &FileHashes) -> Vec<String> {
    let mut paths: Vec<String> = current
        .iter()
        .filter(|(path, hash)| published.get(*path) != Some(hash))
        .map(|(path, _)| path.clone())
        .chain(
            published
                .keys()
                .filter(|path| !current.contains_key(*path))
                .cloned(),
        )
        .collect();
    paths.sort();
    paths
}

pub struct Debouncer {
    delay_ms: u64,
    observed: Option<FileHashes>,
    changed_at: Option<u64>,
}
impl Debouncer {
    pub fn new(delay_ms: u64) -> Self {
        Self {
            delay_ms,
            observed: None,
            changed_at: None,
        }
    }
    /// Seed from a restored DB baseline so the first scan does not force a full rebuild.
    pub fn seed(&mut self, files: FileHashes) {
        self.observed = Some(files);
        self.changed_at = None;
    }
    /// A change was observed and is waiting for the debounce delay.
    pub fn pending(&self) -> bool {
        self.changed_at.is_some()
    }
    pub fn retry_after(&mut self, now_ms: u64) {
        self.changed_at = Some(now_ms);
    }
    pub fn observe(&mut self, files: &FileHashes, now_ms: u64) -> bool {
        match &self.observed {
            None => {
                self.observed = Some(files.clone());
                return true;
            }
            Some(previous) if previous != files => {
                self.observed = Some(files.clone());
                self.changed_at = Some(now_ms);
            }
            _ => {}
        }
        if self
            .changed_at
            .is_some_and(|changed| now_ms.saturating_sub(changed) >= self.delay_ms)
        {
            self.changed_at = None;
            return true;
        }
        false
    }
}
