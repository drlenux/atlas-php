//! Linked Git worktrees of the project, read from Git's own files (no `git` process).
//!
//! Git keeps one record per worktree in `<git dir>/worktrees/<id>/`: `gitdir` holds the path of
//! the checkout's `.git` file as seen by the host, absolute or relative to the record.
use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

/// Selects the main checkout explicitly, e.g. to override a client-wide header.
pub const MAIN: &str = "main";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// Name of the Git record; unique within the repository.
    pub id: String,
    /// `None` for a detached HEAD.
    pub branch: Option<String>,
    /// Checkout folder as the host names it: what agents send and what messages show.
    pub location: PathBuf,
    /// The same folder as this process reaches it; `None` when it cannot.
    pub root: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Main,
    Worktree(Worktree),
}

/// Registered worktrees ordered by id, without the project root itself.
///
/// An error means that Git's records could not be read, not that there are none.
/// `host_root` is the host path of `project_root` when Atlas runs in a container.
pub fn list(project_root: &Path, host_root: Option<&Path>) -> Result<Vec<Worktree>, String> {
    let Some(git) = common_git_dir(project_root)? else {
        return Ok(Vec::new());
    };
    let records = git.join("worktrees");
    let entries = match fs::read_dir(&records) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("cannot read {}: {error}", records.display())),
    };
    let mut found = Vec::new();
    for entry in entries {
        let record = entry.map_err(|error| error.to_string())?.path();
        let Some(id) = record.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        // A record being created or removed right now is incomplete: not a worktree yet.
        let Ok(gitdir) = fs::read_to_string(record.join("gitdir")) else {
            continue;
        };
        let (location, reachable) = locate(&record, gitdir.trim(), project_root, host_root);
        let root = Some(reachable).filter(|root| points_back(root, id));
        if root.as_deref() == Some(project_root) {
            continue;
        }
        found.push(Worktree {
            id: id.to_owned(),
            branch: branch(&record),
            location,
            root,
        });
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

/// Resolves what an agent sent: an id, a branch, `main` or an absolute path.
pub fn select(
    worktrees: &[Worktree],
    given: &str,
    project_root: &Path,
    host_root: Option<&Path>,
) -> Result<Selection, String> {
    let path = Path::new(given);
    let unknown = |reason: &str| {
        format!(
            "unknown worktree {given}{reason}; available: {}",
            names(worktrees)
        )
    };
    let found = if path.is_absolute() {
        // The deepest match: a worktree usually lies inside the main checkout.
        worktrees
            .iter()
            .filter(|w| path.starts_with(&w.location) || within(path, w.root.as_deref()))
            .max_by_key(|w| w.location.components().count())
    } else {
        let by_id = worktrees.iter().find(|w| w.id == given);
        by_id.or_else(|| {
            worktrees
                .iter()
                .find(|w| w.branch.as_deref() == Some(given))
        })
    };
    let owner = found.map_or(Some(project_root), |w| w.root.as_deref());
    if owner.is_some_and(|owner| crosses_linked(&reachable(path, project_root, host_root), owner)) {
        return Err(unknown(
            ": Git does not know a linked worktree at this place, run `git worktree repair` in it",
        ));
    }
    match found {
        Some(worktree) if worktree.root.is_none() => Err(format!(
            "worktree {}: folder {} is not available to Atlas. In a container, pass ATLAS_HOST_PROJECT_ROOT and mount a folder outside the project read-only at the same path",
            worktree.id,
            worktree.location.display()
        )),
        Some(worktree) => Ok(Selection::Worktree(worktree.clone())),
        None if given == MAIN || within(path, host_root) || within(path, Some(project_root)) => {
            Ok(Selection::Main)
        }
        None => Err(unknown("")),
    }
}

/// `dir/.git` is the pointer file of a linked worktree, not of a submodule.
///
/// The name of the record's folder is not enough: a submodule `worktrees/x` is kept in
/// `modules/worktrees/x`. Only a worktree's record has `commondir`. A record out of reach (a
/// host path inside a container) is judged by its name; a submodule's pointer is relative.
pub fn is_linked(dir: &Path) -> bool {
    pointer(dir).is_some_and(|target| {
        let record = dir.join(&target);
        record_id(&target).is_some() && (!record.is_dir() || record.join("commondir").is_file())
    })
}

/// A linked worktree lies on the way from `owner` down to `path`: another checkout.
fn crosses_linked(path: &Path, owner: &Path) -> bool {
    path.starts_with(owner)
        && path
            .ancestors()
            .take_while(|dir| *dir != owner)
            .any(is_linked)
}

/// A host path as this process sees it.
fn reachable(path: &Path, project_root: &Path, host_root: Option<&Path>) -> PathBuf {
    match host_root.and_then(|host| path.strip_prefix(host).ok()) {
        Some(inside) => project_root.join(inside),
        None => path.to_path_buf(),
    }
}

fn names(worktrees: &[Worktree]) -> String {
    let names: Vec<_> = worktrees
        .iter()
        .map(|w| match &w.branch {
            Some(branch) if *branch != w.id => format!("{} ({branch})", w.id),
            _ => w.id.clone(),
        })
        .collect();
    if names.is_empty() {
        "none".into()
    } else {
        names.join(", ")
    }
}

fn within(path: &Path, base: Option<&Path>) -> bool {
    base.is_some_and(|base| path.starts_with(base))
}

/// The repository's shared Git directory; `None` without Git.
fn common_git_dir(project_root: &Path) -> Result<Option<PathBuf>, String> {
    let git = project_root.join(".git");
    match fs::metadata(&git) {
        Ok(metadata) if metadata.is_dir() => return Ok(Some(git)),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot inspect {}: {error}", git.display())),
    }
    let Some(target) = pointer(project_root) else {
        return Ok(None);
    };
    let own = normalize(&project_root.join(target));
    // A submodule has no `commondir`: its Git directory is its own.
    Ok(Some(match fs::read_to_string(own.join("commondir")) {
        Ok(common) => normalize(&own.join(common.trim())),
        Err(_) => own,
    }))
}

/// Host path and reachable path of a checkout.
fn locate(
    record: &Path,
    gitdir: &str,
    project_root: &Path,
    host_root: Option<&Path>,
) -> (PathBuf, PathBuf) {
    let recorded = normalize(&record.join(gitdir));
    let recorded = recorded.parent().unwrap_or(&recorded).to_path_buf();
    let Some(host_root) = host_root else {
        return (recorded.clone(), recorded);
    };
    // Seen from the record, a relative path leads through the container's own folders.
    let location = match record.strip_prefix(project_root) {
        Ok(inside) if Path::new(gitdir).is_relative() => {
            let host = normalize(&host_root.join(inside).join(gitdir));
            host.parent().unwrap_or(&host).to_path_buf()
        }
        _ => recorded,
    };
    let reachable = reachable(&location, project_root, Some(host_root));
    (location, reachable)
}

/// The folder is still the checkout of record `id`, not something that replaced it.
fn points_back(root: &Path, id: &str) -> bool {
    pointer(root).is_some_and(|target| record_id(&target).as_deref() == Some(id))
}

/// Target of a `.git` file: `gitdir: <path>`.
fn pointer(dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dir.join(".git")).ok()?;
    Some(PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim()))
}

/// `…/worktrees/<id>` → `<id>`.
fn record_id(target: &Path) -> Option<String> {
    (target.parent()?.file_name()? == "worktrees")
        .then(|| target.file_name()?.to_str().map(str::to_owned))?
}

fn branch(record: &Path) -> Option<String> {
    let head = fs::read_to_string(record.join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/")?.to_owned())
}

/// Resolves `.` and `..` without the file system: host folders may not exist here.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}
