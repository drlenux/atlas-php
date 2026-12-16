//! incremental-indexing: watcher rebuilds only changed and dependent files (INDEX-09).
use code_atlas::{
    config::Config, domain::Node, indexer::IndexCoordinator, repository::MemoryRepository,
    service::AtlasService,
};
use std::{collections::BTreeMap, fs, path::Path};

fn config(root: &Path) -> Config {
    config_with(root, "[]")
}
fn config_with(root: &Path, plugins: &str) -> Config {
    Config::from_map(&BTreeMap::from([
        ("ATLAS_PROJECT_ROOT".into(), root.display().to_string()),
        ("ATLAS_DATABASE_URL".into(), "dbname=test".into()),
        ("ATLAS_AGENT_TOKEN".into(), "agent".into()),
        ("ATLAS_REVIEW_TOKEN".into(), "reviewer".into()),
        ("ATLAS_FRAMEWORK_PLUGINS".into(), plugins.into()),
    ]))
    .unwrap()
}
fn write(root: &Path, path: &str, source: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, source).unwrap();
}
struct Project {
    dir: tempfile::TempDir,
    coordinator: IndexCoordinator,
    service: AtlasService,
}
impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (path, source) in files {
            write(dir.path(), path, source);
        }
        let mut coordinator = IndexCoordinator::new(config(dir.path()));
        let mut service = AtlasService::new(Box::new(MemoryRepository::new()));
        coordinator.index(&mut service).unwrap();
        Self {
            dir,
            coordinator,
            service,
        }
    }
    fn change(&mut self, path: &str, source: &str) {
        write(self.dir.path(), path, source);
        self.coordinator.index_changes(&mut self.service).unwrap();
    }
    fn remove(&mut self, path: &str) {
        fs::remove_file(self.dir.path().join(path)).unwrap();
        self.coordinator.index_changes(&mut self.service).unwrap();
    }
    fn scope(&self) -> Vec<String> {
        self.coordinator
            .last_scope()
            .expect("incremental publication")
            .iter()
            .cloned()
            .collect()
    }
    fn node(&mut self, id: &str) -> Option<Node> {
        self.service
            .context(id, 0, 10)
            .ok()
            .and_then(|c| c.nodes.into_iter().find(|n| n.id == id))
    }
    fn methods_named(&mut self, name: &str) -> Vec<String> {
        let search = code_atlas::domain::NodeSearch {
            text: name.into(),
            kinds: vec!["method".into()],
            mode: code_atlas::domain::SearchMode::Symbol,
            limit: 10,
            ..Default::default()
        };
        self.service
            .search_page(&search, code_atlas::domain::Detail::Summary)
            .unwrap()
            .nodes
            .into_iter()
            .map(|n| n.qualified_name)
            .collect()
    }
    fn call(&mut self, method: &str, member: &str) -> code_atlas::domain::Edge {
        let context = self.service.context(method, 1, 100).unwrap();
        context
            .edges
            .into_iter()
            .find(|e| e.kind == "calls" && e.metadata["member_name"] == member)
            .unwrap_or_else(|| panic!("no call {member} in {method}"))
    }
}

const A: &str = "<?php\nnamespace app;\nclass A {\n  public function run() { return 1; }\n}\n";
const B: &str =
    "<?php\nnamespace app;\nclass B {\n  public function go(A $a) { $a->run(); $a->fresh(); }\n}\n";
const OTHER: &str =
    "<?php\nnamespace app;\nclass Other {\n  public function idle() { return 0; }\n}\n";

#[test]
fn body_edit_republishes_only_the_edited_file() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B), ("app/Other.php", OTHER)]);
    let call_before = p.call("method:app\\B::go", "run");
    let other_before = p.node("method:app\\Other::idle").unwrap().revision;
    p.change("app/A.php", &A.replace("return 1;", "return 1 + 1;"));
    assert_eq!(p.scope(), ["app/A.php"]);
    assert_eq!(
        p.call("method:app\\B::go", "run").revision,
        call_before.revision
    );
    assert_eq!(
        p.node("method:app\\Other::idle").unwrap().revision,
        other_before
    );
    let returns = p
        .service
        .context("method:app\\A::run", 1, 50)
        .unwrap()
        .nodes
        .into_iter()
        .filter(|n| n.kind == "return_site")
        .map(|n| n.name)
        .collect::<Vec<_>>();
    assert_eq!(returns, ["1 + 1"]);
}

#[test]
fn new_method_resolves_an_existing_call_in_an_unchanged_file() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B), ("app/Other.php", OTHER)]);
    assert_eq!(p.call("method:app\\B::go", "fresh").to, None);
    p.change(
        "app/A.php",
        &A.replace(
            "  public function run()",
            "  public function fresh() {}\n  public function run()",
        ),
    );
    assert_eq!(p.scope(), ["app/A.php", "app/B.php"]);
    assert_eq!(
        p.call("method:app\\B::go", "fresh").to.as_deref(),
        Some("method:app\\A::fresh")
    );
}

#[test]
fn rename_and_removal_drop_old_nodes_and_rebuild_callers() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B), ("app/Other.php", OTHER)]);
    p.change("app/A.php", &A.replace("function run()", "function walk()"));
    assert_eq!(p.scope(), ["app/A.php", "app/B.php"]);
    // Identity survives a rename (trust and corrections stay); names change.
    assert_eq!(p.methods_named("run"), Vec::<String>::new());
    assert_eq!(p.methods_named("walk").len(), 1);
    assert_eq!(p.call("method:app\\B::go", "run").to, None);

    p.remove("app/A.php");
    assert_eq!(p.scope(), ["app/B.php"]);
    assert!(p.node("class:app\\A").is_none());
    assert!(p.node("method:app\\Other::idle").is_some());
}

#[test]
fn inherited_member_reaches_a_descendant_that_does_not_name_it() {
    let child = "<?php\nnamespace app;\nclass Child extends A {}\n";
    let mut p = Project::new(&[
        ("app/A.php", A),
        ("app/Child.php", child),
        ("app/Other.php", OTHER),
    ]);
    p.change(
        "app/A.php",
        &A.replace(
            "  public function run()",
            "  public function fresh() {}\n  public function run()",
        ),
    );
    assert_eq!(p.scope(), ["app/A.php", "app/Child.php"]);
    let available = p
        .service
        .context("class:app\\Child", 1, 50)
        .unwrap()
        .edges
        .into_iter()
        .filter(|e| e.kind == "available_via")
        .filter_map(|e| e.to)
        .collect::<Vec<_>>();
    assert!(
        available.contains(&"method:app\\A::fresh".to_owned()),
        "{available:?}"
    );
}

#[test]
fn manual_reindex_is_a_full_rebuild() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B)]);
    p.coordinator.index(&mut p.service).unwrap();
    assert!(p.coordinator.last_scope().is_none());
}

#[test]
fn restart_skips_unchanged_files_by_path_md5() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B), ("app/Other.php", OTHER)]);
    let hashes = p.service.source_files().unwrap();
    assert!(hashes.contains_key("app/A.php") && hashes.contains_key("app/B.php"));
    let before = p.node("method:app\\Other::idle").unwrap().revision;

    // New process: restore path→MD5 baseline from the repository, then incremental pass.
    let mut restarted = IndexCoordinator::new(config(p.dir.path()));
    assert!(restarted.restore_from(&mut p.service).unwrap());
    let report = restarted.index_changes(&mut p.service).unwrap();
    assert_eq!(report.nodes, 0);
    assert_eq!(report.edges, 0);
    assert_eq!(restarted.last_scope().map(|s| s.len()), Some(0));
    assert_eq!(
        p.node("method:app\\Other::idle").unwrap().revision,
        before,
        "unchanged graph must not be rewritten on restart"
    );

    write(
        p.dir.path(),
        "app/A.php",
        &A.replace("return 1;", "return 2;"),
    );
    restarted.index_changes(&mut p.service).unwrap();
    assert_eq!(
        restarted
            .last_scope()
            .expect("incremental after edit")
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        ["app/A.php"]
    );
}

#[test]
fn edit_of_a_caller_publishes_edges_into_unchanged_files() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B), ("app/Other.php", OTHER)]);
    p.change(
        "app/B.php",
        &B.replace("$a->run();", "$a->run(); $a->run();"),
    );
    assert_eq!(p.scope(), ["app/B.php"]);
    let context = p.service.context("method:app\\B::go", 1, 100).unwrap();
    let runs = context
        .edges
        .iter()
        .filter(|e| e.kind == "calls" && e.to.as_deref() == Some("method:app\\A::run"))
        .count();
    assert_eq!(runs, 2, "{context:#?}");
}

#[test]
fn unrelated_file_change_during_incremental_prepare_does_not_abort_publish() {
    let mut p = Project::new(&[("app/A.php", A), ("app/B.php", B), ("app/Other.php", OTHER)]);
    write(
        p.dir.path(),
        "app/B.php",
        &B.replace("$a->run();", "$a->run(); $a->run();"),
    );
    let prepared = p.coordinator.prepare_changes().unwrap();
    // Touch a file outside the incremental scope while analysis is already done.
    write(
        p.dir.path(),
        "app/Other.php",
        &OTHER.replace("return 0;", "return 9;"),
    );
    p.coordinator
        .publish(&mut p.service, prepared)
        .expect("edit outside scope must not fail publish");
    assert_eq!(p.scope(), ["app/B.php"]);
}

const MAILER: &str = "<?php\nnamespace app;\nclass Mailer {\n  public function send($to) { return $to === 'x'; }\n}\n";
fn caller(extra: &str) -> String {
    format!("<?php\nnamespace app;\nclass Caller {{\n  public function run(Mailer $m) {{\n    $sent = $m->send('x');{extra}\n    return $sent;\n  }}\n}}\n")
}
const SENT: &str = "variable:method:app\\Caller::run:$sent";

#[test]
fn inferred_types_of_unchanged_files_survive_an_edit() {
    let mut p = Project::new(&[("Mailer.php", MAILER), ("Caller.php", &caller(""))]);
    assert_eq!(p.node(SENT).unwrap().metadata["type"], "bool");
    p.change("Caller.php", &caller("\n    $x = 1;"));
    assert_eq!(p.scope(), ["Caller.php"]);
    assert_eq!(p.node(SENT).unwrap().metadata["type"], "bool");
    // The first edit must hand the types over to the next one.
    p.change("Caller.php", &caller("\n    $x = 2;"));
    assert_eq!(p.node(SENT).unwrap().metadata["type"], "bool");
}

#[test]
fn inferred_types_survive_a_restart() {
    let mut p = Project::new(&[("Mailer.php", MAILER), ("Caller.php", &caller(""))]);
    p.coordinator = IndexCoordinator::new(config(p.dir.path()));
    assert!(p.coordinator.restore_from(&mut p.service).unwrap());
    p.change("Caller.php", &caller("\n    $x = 1;"));
    assert_eq!(p.scope(), ["Caller.php"]);
    assert_eq!(p.node(SENT).unwrap().metadata["type"], "bool");
}

const VIEW: &str = "view:admin/views/user/index.php";
fn controller(extra: &str) -> String {
    format!("<?php\nnamespace admin\\controllers;\nclass UserController extends \\yii\\base\\Controller {{\n  public function actionIndex(\\app\\User $user) {{{extra}\n    return $this->render('index', ['user' => $user]);\n  }}\n  public function actionAll() {{ return $this->render('all'); }}\n}}\n")
}
const TEMPLATE: &str = "<?php\necho $user->name;\necho $this->render('_row', ['row' => $user]);\n";
fn yii_project() -> Project {
    let dir = tempfile::tempdir().unwrap();
    for (path, source) in [
        (
            "yii/Controller.php",
            "<?php\nnamespace yii\\base;\nclass Controller {\n  public function render($v, $p = []) {}\n}\n",
        ),
        ("User.php", "<?php\nnamespace app;\nclass User { public $name; }\n"),
        ("admin/controllers/UserController.php", &controller("")),
        ("admin/views/user/index.php", TEMPLATE),
        (
            "admin/views/user/all.php",
            "<?php\necho $this->render('_row', ['row' => 1]);\n",
        ),
        ("admin/views/user/_row.php", "<?php echo $row->name;\n"),
    ] {
        write(dir.path(), path, source);
    }
    let mut coordinator = IndexCoordinator::new(config_with(dir.path(), "[\"yii2\"]"));
    let mut service = AtlasService::new(Box::new(MemoryRepository::new()));
    coordinator.index(&mut service).unwrap();
    Project {
        dir,
        coordinator,
        service,
    }
}
/// Links of the view and the type its template variable got from `render()`.
fn view_facts(p: &mut Project) -> (Vec<String>, String) {
    let context = p.service.context(VIEW, 1, 100).unwrap();
    let mut links: Vec<String> = context
        .edges
        .iter()
        .filter(|e| e.to.as_deref() == Some(VIEW))
        .map(|e| format!("{} {}", e.kind, e.span.path))
        .collect();
    links.sort();
    let variable = p
        .node("variable:function:file:admin/views/user/index.php:$user")
        .unwrap();
    (
        links,
        variable.metadata["type"].as_str().unwrap_or("").to_owned(),
    )
}

#[test]
fn editing_a_template_keeps_its_controller_and_param_types() {
    let mut p = yii_project();
    let before = view_facts(&mut p);
    assert_eq!(before.1, "app\\User");
    assert_eq!(before.0.len(), 2, "{before:?}");
    p.change(
        "admin/views/user/index.php",
        &format!("{TEMPLATE}\n// edit\n$x = 1;"),
    );
    assert_eq!(view_facts(&mut p), before);
    // The renderer is known from the previous incremental run as well.
    p.change("admin/views/user/index.php", TEMPLATE);
    assert_eq!(view_facts(&mut p), before);

    p.coordinator = IndexCoordinator::new(config_with(p.dir.path(), "[\"yii2\"]"));
    assert!(p.coordinator.restore_from(&mut p.service).unwrap());
    p.change("admin/views/user/index.php", &format!("{TEMPLATE}$y = 1;"));
    assert_eq!(view_facts(&mut p), before);
}

#[test]
fn editing_a_controller_keeps_its_views() {
    let mut p = yii_project();
    let before = view_facts(&mut p);
    p.change(
        "admin/controllers/UserController.php",
        &controller("\n    $x = 1;"),
    );
    assert_eq!(view_facts(&mut p), before);
}

/// Files that prove the controller owns the partial both templates render.
fn partial_owners(p: &mut Project) -> Vec<String> {
    let context = p
        .service
        .context("view:admin/views/user/_row.php", 1, 100)
        .unwrap();
    let mut paths: Vec<String> = context
        .edges
        .iter()
        .filter(|e| e.kind == "contains" && e.from.starts_with("class:"))
        .map(|e| e.span.path.clone())
        .collect();
    paths.sort();
    paths
}

#[test]
fn a_partial_belongs_to_the_controller_while_any_template_renders_it() {
    let mut p = yii_project();
    let both = ["admin/views/user/all.php", "admin/views/user/index.php"];
    assert_eq!(partial_owners(&mut p), both);
    let class = "class:admin\\controllers\\UserController";
    let members = p.service.outline(class).unwrap().members;
    let partials = members.iter().filter(|m| m.contains("_row")).count();
    assert_eq!(partials, 1, "{members:?}");
    for path in both {
        let source = fs::read_to_string(p.dir.path().join(path)).unwrap();
        p.change(path, &format!("{source}$x = 1;"));
        assert_eq!(partial_owners(&mut p), both, "edit of {path}");
    }
    p.change(both[0], "<?php echo 1;\n");
    assert_eq!(partial_owners(&mut p), both[1..]);
}

#[test]
fn deleting_a_file_nobody_mentions_removes_its_facts() {
    let mut p = Project::new(&[("app/A.php", A), ("app/Other.php", OTHER)]);
    p.remove("app/Other.php");
    assert!(p.node("class:app\\Other").is_none());
    assert!(p.node("class:app\\A").is_some());
}

const ROW_TYPE: &str = "variable:function:file:admin/views/user/_row.php:$row";
fn type_of(p: &mut Project, id: &str) -> String {
    let node = p.node(id).unwrap_or_else(|| panic!("no {id}"));
    node.metadata["type"].as_str().unwrap_or("").to_owned()
}

#[test]
fn a_changed_render_parameter_reaches_unchanged_templates() {
    let mut p = yii_project();
    write(
        p.dir.path(),
        "Admin.php",
        "<?php\nnamespace app;\nclass Admin { public $name; }\n",
    );
    p.coordinator.index_changes(&mut p.service).unwrap();
    let path = "admin/controllers/UserController.php";
    p.change(path, &controller("\n    $x = 1;"));
    assert_eq!(p.scope(), [path], "the same parameters");
    p.change(path, &controller("").replace("\\app\\User", "\\app\\Admin"));
    assert_eq!(view_facts(&mut p).1, "app\\Admin");
    assert!(!p.scope().contains(&"User.php".to_owned()));
}

#[test]
fn a_new_template_is_linked_to_its_unchanged_controller() {
    let mut p = yii_project();
    let path = "admin/views/user/index.php";
    let before = view_facts(&mut p);
    p.remove(path);
    assert!(p.node(VIEW).is_none());
    p.change(path, TEMPLATE);
    assert_eq!(view_facts(&mut p), before);
}

#[test]
fn a_template_loses_the_parameter_type_of_a_deleted_renderer() {
    let mut p = yii_project();
    assert_eq!(type_of(&mut p, ROW_TYPE), "int");
    p.remove("admin/views/user/all.php");
    assert_eq!(type_of(&mut p, ROW_TYPE), "unknown");
}

#[test]
fn a_changed_inferred_type_reaches_callers_through_a_chain() {
    const RELAY: &str = "<?php\nnamespace app;\nclass Relay {\n  public function pass(Mailer $m) { return $m->send('x'); }\n}\n";
    const FINAL: &str = "<?php\nnamespace app;\nclass Last {\n  public function run(Relay $r, Mailer $m) { $got = $r->pass($m); return 1; }\n}\n";
    const GOT: &str = "variable:method:app\\Last::run:$got";
    let mut p = Project::new(&[
        ("Mailer.php", MAILER),
        ("Caller.php", &caller("")),
        ("Relay.php", RELAY),
        ("Last.php", FINAL),
        ("Other.php", OTHER),
    ]);
    assert_eq!(type_of(&mut p, GOT), "bool");
    p.change("Mailer.php", &MAILER.replace("$to === 'x'", "$to !== 'x'"));
    assert_eq!(p.scope(), ["Mailer.php"], "the same type");
    p.change("Mailer.php", &MAILER.replace("$to === 'x'", "1 + 1"));
    assert_eq!(type_of(&mut p, SENT), "int");
    assert_eq!(type_of(&mut p, GOT), "int");
    assert_eq!(
        p.scope(),
        ["Caller.php", "Last.php", "Mailer.php", "Relay.php"]
    );
}

const RECORD: &str = "<?php\nnamespace yii\\db;\nclass ActiveRecord {\n  public static function findBySql($sql) {}\n}\n";
const MODEL: &str = "<?php\nnamespace app;\nclass Order extends \\yii\\db\\ActiveRecord {\n  public static function tableName() { return 'public.orders'; }\n}\n";
fn report(class: &str, sql: &str) -> String {
    format!("<?php\nnamespace app;\nclass {class} {{\n  public function run() {{ return Order::findBySql('{sql}'); }}\n}}\n")
}
fn sql_project() -> Project {
    let dir = tempfile::tempdir().unwrap();
    for (path, source) in [
        ("yii/ActiveRecord.php", RECORD),
        ("Order.php", MODEL),
        (
            "First.php",
            &report("First", "SELECT total FROM public.orders"),
        ),
        (
            "Second.php",
            &report("Second", "SELECT total FROM public.orders"),
        ),
    ] {
        write(dir.path(), path, source);
    }
    let mut coordinator = IndexCoordinator::new(config_with(dir.path(), "[\"yii2\"]"));
    let mut service = AtlasService::new(Box::new(MemoryRepository::new()));
    coordinator.index(&mut service).unwrap();
    Project {
        dir,
        coordinator,
        service,
    }
}
const TOTAL: &str = "property:app\\Order::$total";
const COLUMN: &str = "column:public.orders.total";
/// Files whose SQL reads the property.
fn readers(p: &mut Project) -> Vec<String> {
    let context = p.service.context(TOTAL, 1, 100).unwrap();
    let mut paths: Vec<String> = context
        .edges
        .into_iter()
        .filter(|e| e.kind == "sql_reads" && e.to.as_deref() == Some(TOTAL))
        .map(|e| e.span.path)
        .collect();
    paths.sort();
    paths
}

#[test]
fn editing_a_model_keeps_columns_known_from_sql_in_other_files() {
    let mut p = sql_project();
    assert_eq!(readers(&mut p), ["First.php", "Second.php"]);
    p.change("Order.php", &format!("{MODEL}// edit\n"));
    assert_eq!(p.scope(), ["Order.php"]);
    assert_eq!(readers(&mut p), ["First.php", "Second.php"]);
    p.coordinator = IndexCoordinator::new(config_with(p.dir.path(), "[\"yii2\"]"));
    assert!(p.coordinator.restore_from(&mut p.service).unwrap());
    p.change("Order.php", MODEL);
    assert_eq!(readers(&mut p), ["First.php", "Second.php"]);
}

#[test]
fn a_column_stays_while_any_file_names_it() {
    let mut p = sql_project();
    assert_eq!(p.node(COLUMN).unwrap().span.path, "First.php");
    p.remove("First.php");
    assert_eq!(p.node(COLUMN).unwrap().span.path, "Second.php");
    assert_eq!(readers(&mut p), ["Second.php"]);
    p.remove("Second.php");
    assert!(p.node(COLUMN).is_none());
    assert!(p.node(TOTAL).is_none());
}

#[test]
fn a_new_column_in_sql_reaches_the_unchanged_model() {
    let mut p = sql_project();
    let sql = "SELECT total, state FROM public.orders";
    p.change("Second.php", &report("Second", sql));
    assert!(p.node("property:app\\Order::$state").is_some());
    p.remove("Order.php");
    p.change("Order.php", MODEL);
    assert_eq!(readers(&mut p), ["First.php", "Second.php"]);
}

#[test]
fn a_shifted_method_leaves_no_old_lines_in_functions_that_return_it() {
    const RELAY: &str = "<?php\nnamespace app;\nclass Relay {\n  public function pass(A $a) { return $a->run(); }\n}\n";
    let mut p = Project::new(&[("app/A.php", A), ("app/Relay.php", RELAY)]);
    p.change("app/A.php", &A.replace("<?php\n", "<?php\n\n\n"));
    assert_eq!(p.scope(), ["app/A.php"]);
    let after = p.node("method:app\\Relay::pass").unwrap().metadata["returns"].clone();
    let full = Project::new(&[
        ("app/A.php", &A.replace("<?php\n", "<?php\n\n\n")),
        ("app/Relay.php", RELAY),
    ])
    .node("method:app\\Relay::pass")
    .unwrap();
    assert_eq!(after[0]["origins"][0]["definition"]["path"], "app/A.php");
    assert_eq!(after, full.metadata["returns"]);
}

#[test]
fn a_call_that_lists_model_fields_follows_the_model() {
    let model = |fields: &str| {
        format!("<?php\nnamespace app;\nclass Order extends \\yii\\db\\ActiveRecord {{\n  public function rules() {{ return [[[{fields}], 'safe']]; }}\n}}\n")
    };
    let saver = "<?php\nnamespace app;\nclass Saver {\n  public function run(Holder $h) { $h->order()->save(); }\n}\n";
    let holder = "<?php\nnamespace app;\nclass Holder {\n  public function order(): Order { return new Order(); }\n}\n";
    let dir = tempfile::tempdir().unwrap();
    for (path, source) in [
        (
            "yii/ActiveRecord.php",
            "<?php\nnamespace yii\\db;\nclass ActiveRecord { public function save() {} }\n",
        ),
        ("Order.php", &*model("'total'")),
        ("Holder.php", holder),
        ("Saver.php", saver),
    ] {
        write(dir.path(), path, source);
    }
    let mut coordinator = IndexCoordinator::new(config_with(dir.path(), "[\"yii2\"]"));
    let mut service = AtlasService::new(Box::new(MemoryRepository::new()));
    coordinator.index(&mut service).unwrap();
    let mut p = Project {
        dir,
        coordinator,
        service,
    };
    fn saved(p: &mut Project) -> Vec<String> {
        let edges = p.service.edges().unwrap();
        let mut names: Vec<String> = edges
            .iter()
            .filter(|e| e.kind == "writes" && e.span.path == "Saver.php")
            .filter_map(|e| e.metadata["member_name"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    }
    assert_eq!(saved(&mut p), ["total"]);
    p.change("Order.php", &model("'total', 'state'"));
    assert_eq!(saved(&mut p), ["state", "total"]);
    p.coordinator = IndexCoordinator::new(config_with(p.dir.path(), "[\"yii2\"]"));
    assert!(p.coordinator.restore_from(&mut p.service).unwrap());
    p.change("Order.php", &model("'state'"));
    assert_eq!(saved(&mut p), ["state"]);
    p.change("Order.php", &model(""));
    assert_eq!(saved(&mut p), Vec::<String>::new());
    p.change("Order.php", &model("'total'"));
    assert_eq!(saved(&mut p), ["total"]);
}
