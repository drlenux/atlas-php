//! WORKTREE-02, WORKTREE-05, INDEX-12: linked worktrees as Git records them.
use code_atlas::{
    config::Config,
    docs,
    project::{discover, list_source_paths},
    worktree::{self, Selection, Worktree},
};
use std::{collections::BTreeMap, fs, path::Path};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// What `git worktree add` leaves behind; `gitdir` is the path Git records.
fn register(main: &Path, checkout: &Path, id: &str, branch: &str, gitdir: &str) {
    let admin = main.join(".git/worktrees").join(id);
    write(&admin.join("gitdir"), &format!("{gitdir}\n"));
    write(&admin.join("HEAD"), &format!("ref: refs/heads/{branch}\n"));
    write(&admin.join("commondir"), "../..\n");
    write(
        &checkout.join(".git"),
        &format!("gitdir: {}\n", admin.display()),
    );
}

fn project() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("project");
    write(&root.join(".git/HEAD"), "ref: refs/heads/master\n");
    write(&root.join("app/a.php"), "<?php function a() {}");
    (dir, root)
}

fn ids(list: &[Worktree]) -> Vec<&str> {
    list.iter().map(|w| w.id.as_str()).collect()
}

#[test]
fn relative_and_absolute_records_are_found() {
    let (dir, root) = project();
    let inner = root.join(".claude/worktrees/one");
    register(
        &root,
        &inner,
        "one",
        "feature/one",
        "../../../.claude/worktrees/one/.git",
    );
    let outer = dir.path().canonicalize().unwrap().join("outer");
    register(
        &root,
        &outer,
        "outer",
        "two",
        &outer.join(".git").display().to_string(),
    );

    let found = worktree::list(&root, None).unwrap();

    assert_eq!(ids(&found), ["one", "outer"]);
    assert_eq!(found[0].root.as_deref(), Some(inner.as_path()));
    assert_eq!(found[0].branch.as_deref(), Some("feature/one"));
    assert_eq!(found[1].root.as_deref(), Some(outer.as_path()));
}

#[test]
fn host_paths_are_translated_into_the_container() {
    let (_dir, root) = project();
    let host = Path::new("/host/project");
    register(
        &root,
        &root.join(".wt/abs"),
        "abs",
        "abs",
        "/host/project/.wt/abs/.git",
    );
    register(
        &root,
        &root.join(".wt/rel"),
        "rel",
        "rel",
        "../../../.wt/rel/.git",
    );

    let found = worktree::list(&root, Some(host)).unwrap();

    assert!(found.iter().all(|w| w.root.is_some()), "{found:?}");
    for (given, id) in [
        ("/host/project/.wt/abs/app", "abs"),
        ("/host/project/.wt/rel", "rel"),
    ] {
        match worktree::select(&found, given, &root, Some(host)).unwrap() {
            Selection::Worktree(w) => assert_eq!(w.id, id),
            Selection::Main => panic!("{given} selected the main checkout"),
        }
    }
    assert!(matches!(
        worktree::select(&found, "/host/project/app", &root, Some(host)),
        Ok(Selection::Main)
    ));
}

#[test]
fn an_unreachable_or_foreign_folder_has_no_root() {
    let (_dir, root) = project();
    let gone = root.join("gone");
    register(&root, &gone, "gone", "gone", "/elsewhere/gone/.git");
    let reused = root.join("reused");
    register(
        &root,
        &reused,
        "reused",
        "reused",
        &reused.join(".git").display().to_string(),
    );
    fs::write(
        reused.join(".git"),
        "gitdir: /other/.git/worktrees/another\n",
    )
    .unwrap();

    let found = worktree::list(&root, None).unwrap();

    assert!(found.iter().all(|w| w.root.is_none()), "{found:?}");
    let error = worktree::select(&found, "gone", &root, None).unwrap_err();
    assert!(error.contains("/elsewhere/gone"), "{error}");
}

#[test]
fn selection_by_id_branch_and_main() {
    let (_dir, root) = project();
    register(
        &root,
        &root.join(".wt/x"),
        "x",
        "feature/x",
        "../../../.wt/x/.git",
    );
    let found = worktree::list(&root, None).unwrap();
    for given in ["x", "feature/x"] {
        assert!(matches!(
            worktree::select(&found, given, &root, None),
            Ok(Selection::Worktree(w)) if w.id == "x"
        ));
    }
    assert!(matches!(
        worktree::select(&found, "main", &root, None),
        Ok(Selection::Main)
    ));
    for unknown in ["y", "/somewhere/else", "/project-two", "../x"] {
        let error = worktree::select(&found, unknown, &root, None).unwrap_err();
        assert!(
            error.contains(unknown) && error.contains("x (feature/x)"),
            "{error}"
        );
    }
}

#[test]
fn a_project_without_worktrees_is_empty_and_an_unreadable_one_fails() {
    let (_dir, root) = project();
    assert!(worktree::list(&root, None).unwrap().is_empty());
    let plain = tempfile::tempdir().unwrap();
    assert!(worktree::list(plain.path(), None).unwrap().is_empty());
    // Not a directory: the state of Git is unknown, so nothing may be concluded from it.
    fs::write(root.join(".git/worktrees"), "").unwrap();
    assert!(worktree::list(&root, None).is_err());
}

/// The project root is itself a linked worktree (bare repository with sibling checkouts).
#[test]
fn siblings_of_a_linked_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    for id in ["main", "feature"] {
        let checkout = base.join(id);
        let admin = base.join(".bare/worktrees").join(id);
        write(
            &admin.join("gitdir"),
            &checkout.join(".git").display().to_string(),
        );
        write(&admin.join("HEAD"), &format!("ref: refs/heads/{id}\n"));
        write(&admin.join("commondir"), "../..\n");
        write(
            &checkout.join(".git"),
            &format!("gitdir: ../.bare/worktrees/{id}\n"),
        );
    }
    let found = worktree::list(&base.join("main"), None).unwrap();
    assert_eq!(ids(&found), ["feature"]);
}

#[test]
fn nested_worktrees_stay_out_of_the_main_index_and_submodules_stay_in() {
    let (_dir, root) = project();
    let nested = root.join(".worktrees/feature");
    register(
        &root,
        &nested,
        "feature",
        "feature",
        "../../../.worktrees/feature/.git",
    );
    write(&nested.join("app/a.php"), "<?php function nested() {}");
    write(&nested.join("notes.md"), "# nested");
    write(&root.join("lib/.git"), "gitdir: ../.git/modules/lib\n");
    write(&root.join("lib/b.php"), "<?php function b() {}");
    write(&root.join("lib/readme.md"), "# lib");
    let config = Config::from_map(&BTreeMap::from([
        ("ATLAS_PROJECT_ROOT".into(), root.display().to_string()),
        ("ATLAS_DATABASE_URL".into(), "dbname=test".into()),
        ("ATLAS_AGENT_TOKEN".into(), "agent".into()),
        ("ATLAS_REVIEW_TOKEN".into(), "reviewer".into()),
    ]))
    .unwrap();

    let sources: Vec<_> = discover(&config).unwrap().files.into_keys().collect();
    assert_eq!(sources, ["app/a.php", "lib/b.php"]);
    let text = list_source_paths(&config).unwrap();
    assert!(
        text.iter().all(|path| !path.starts_with(".worktrees")),
        "{text:?}"
    );
    assert_eq!(docs::markdown_paths(&root).unwrap(), ["lib/readme.md"]);

    // The worktree itself is an ordinary project root.
    let own = Config {
        project_root: nested,
        ..config
    };
    let sources: Vec<_> = discover(&own).unwrap().files.into_keys().collect();
    assert_eq!(sources, ["app/a.php"]);
}

/// WORKTREE-08
#[test]
fn a_moved_worktree_is_an_error_until_git_knows_its_place() {
    let (_dir, root) = project();
    let host = Path::new("/host/project");
    register(
        &root,
        &root.join(".wt/moved"),
        "a",
        "a",
        "/host/project/.wt/old/.git",
    );
    // Another worktree around the moved one is not its owner either.
    register(
        &root,
        &root.join(".wt/outer"),
        "outer",
        "outer",
        "/host/project/.wt/outer/.git",
    );
    // Git inside a container names a record by its host path, which is not reachable.
    let pointer = "gitdir: /host/project/.git/worktrees/a\n";
    write(&root.join(".wt/outer/inner/.git"), pointer);
    write(&root.join(".wt/moved/.git"), pointer);
    let select = |given: &str| {
        let found = worktree::list(&root, Some(host)).unwrap();
        worktree::select(&found, given, &root, Some(host))
    };

    let inside = root.join(".wt/moved/app").display().to_string();
    for given in [
        "/host/project/.wt/moved",
        "/host/project/.wt/moved/app",
        "/host/project/.wt/outer/inner",
        &inside,
    ] {
        let error = select(given).unwrap_err();
        assert!(
            error.contains(given) && error.contains("git worktree repair"),
            "{error}"
        );
        assert!(error.contains("available: a, outer"), "{error}");
    }
    assert!(matches!(
        select("/host/project/.wt/outer/app"),
        Ok(Selection::Worktree(w)) if w.id == "outer"
    ));

    // What `git worktree repair` does.
    write(
        &root.join(".git/worktrees/a/gitdir"),
        "/host/project/.wt/moved/.git\n",
    );
    assert!(matches!(
        select("/host/project/.wt/moved/app"),
        Ok(Selection::Worktree(w)) if w.id == "a"
    ));
}

/// WORKTREE-09
#[test]
fn a_submodule_in_a_folder_named_worktrees_belongs_to_the_project() {
    let (_dir, root) = project();
    let submodule = root.join("worktrees/billing");
    write(
        &submodule.join(".git"),
        "gitdir: ../../.git/modules/worktrees/billing\n",
    );
    let git = root.join(".git/modules/worktrees/billing");
    write(&git.join("HEAD"), "ref: refs/heads/master\n");
    write(&submodule.join("b.php"), "<?php function b() {}");
    write(&submodule.join("readme.md"), "# billing");
    // A worktree of that submodule is still another checkout.
    let copy = root.join("copy");
    write(&git.join("worktrees/copy/commondir"), "../..\n");
    write(
        &copy.join(".git"),
        "gitdir: ../.git/modules/worktrees/billing/worktrees/copy\n",
    );
    write(&copy.join("b.php"), "<?php function b() {}");
    let config = Config::from_map(&BTreeMap::from([
        ("ATLAS_PROJECT_ROOT".into(), root.display().to_string()),
        ("ATLAS_DATABASE_URL".into(), "dbname=test".into()),
        ("ATLAS_AGENT_TOKEN".into(), "agent".into()),
        ("ATLAS_REVIEW_TOKEN".into(), "reviewer".into()),
    ]))
    .unwrap();

    let sources: Vec<_> = discover(&config).unwrap().files.into_keys().collect();
    assert_eq!(sources, ["app/a.php", "worktrees/billing/b.php"]);
    assert_eq!(
        docs::markdown_paths(&root).unwrap(),
        ["worktrees/billing/readme.md"]
    );
    let given = submodule.display().to_string();
    assert!(matches!(
        worktree::select(&[], &given, &root, None),
        Ok(Selection::Main)
    ));
}
