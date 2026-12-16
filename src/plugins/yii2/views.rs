//! Yii2 `$this->render` / `renderPartial` / `renderAjax` / `renderFile` → view files + params.
use super::graph_index::GraphIndex;
use crate::analyzer::{AnalysisOptions, SourceFile};
use crate::domain::{Edge, GraphSnapshot, Node, SourceSpan};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const RENDER_METHODS: &[&str] = &["render", "renderpartial", "renderajax", "renderfile"];

pub(super) fn is_render_method(member: &str) -> bool {
    RENDER_METHODS
        .iter()
        .any(|m| member.eq_ignore_ascii_case(m))
}

/// Files that may render one of `views`: they mention rendering (or a layout) and quote
/// the name of the view, alone or at the end of a path.
pub(super) fn files_naming(files: &[SourceFile], views: &BTreeSet<String>) -> BTreeSet<String> {
    let names: BTreeSet<&str> = views
        .iter()
        .filter(|path| path.contains("/views/") || path.contains("/themes/"))
        .filter_map(|path| path.rsplit('/').next()?.strip_suffix(".php"))
        .collect();
    if names.is_empty() {
        return BTreeSet::new();
    }
    let quoted = |source: &str, name: &str| {
        source.match_indices(name).any(|(at, _)| {
            let after = &source[at + name.len()..];
            source[..at].ends_with(['\'', '"', '/'])
                && after
                    .strip_prefix(".php")
                    .unwrap_or(after)
                    .starts_with(['\'', '"'])
        })
    };
    let renders = |file: &&SourceFile| {
        let source = file.source.as_ref();
        (source.contains("render") || source.contains("layout"))
            && names.iter().any(|name| quoted(source, name))
    };
    let found = files.iter().filter(renders);
    found.map(|file| file.path.clone()).collect()
}

pub(super) fn enrich_views(
    files: &[SourceFile],
    graph: &mut GraphIndex<'_>,
    options: &AnalysisOptions,
) -> Result<(), String> {
    options
        .progress
        .phase("analysis", "yii2_views", Some(files.len()), "files");
    let workers = options.workers.min(files.len().max(1)).max(1);
    options.progress.set_workers(workers);
    let file_paths: BTreeSet<String> = files.iter().map(|f| f.path.clone()).collect();
    let controller_paths: BTreeMap<String, String> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "class")
        .filter(|n| n.qualified_name.ends_with("Controller"))
        .map(|n| (n.qualified_name.clone(), n.span.path.clone()))
        .collect();

    let mut renders: Vec<RenderFact> = Vec::new();
    // Flow file-scope now analyzes top-level `$this->render`; token-scan is fallback
    // only for view paths that still lack a render call_site.
    let flow_render_paths: BTreeSet<String> = graph
        .edges
        .iter()
        .filter(|e| e.kind == "calls")
        .filter(|e| is_render_method(e.metadata["member_name"].as_str().unwrap_or("")))
        .map(|e| e.span.path.clone())
        .collect();
    renders.extend(
        scan_view_source_renders(
            files,
            graph,
            &controller_paths,
            &file_paths,
            options,
            workers,
        )?
        .into_iter()
        .filter(|fact| !flow_render_paths.contains(&fact.path)),
    );
    for edge in graph.edges.iter().filter(|e| e.kind == "calls") {
        options.check(graph.nodes.len() + graph.edges.len())?;
        let member = edge.metadata["member_name"].as_str().unwrap_or("");
        if !is_render_method(member) {
            continue;
        }
        let Some(view_arg) = edge.metadata["arguments"]
            .as_array()
            .and_then(|a| a.first())
        else {
            continue;
        };
        let Some(view_name) = view_name_from_arg(view_arg, &edge.metadata) else {
            continue;
        };
        let params = params_from_args(edge.metadata["arguments"].as_array());
        let receiver = edge.metadata["receiver_class"].as_str().unwrap_or("");
        let owner = enclosing_controller(graph, &edge.from)
            .or_else(|| class_if_controller(receiver))
            .or_else(|| controller_owning_view_file(graph, &edge.span.path));
        let candidates = resolve_view_paths(
            &view_name,
            member,
            owner.as_deref(),
            &edge.span.path,
            &controller_paths,
            &file_paths,
        );
        if candidates.is_empty() {
            continue;
        }
        renders.push(RenderFact {
            from: edge.from.clone(),
            call_id: edge.id.clone(),
            path: edge.span.path.clone(),
            line: edge.span.start_line,
            view_name,
            params,
            candidates,
            method: member.to_owned(),
            controller: owner,
        });
    }

    let mut sites = ViewSites::new(graph, renders.iter().flat_map(|fact| &fact.candidates));
    for fact in &renders {
        options.check(graph.nodes.len() + graph.edges.len())?;
        // Token-scan facts use `from: view:{path}`; ensure that source node exists
        // even when no controller `render` created it yet (nested-only views).
        if let Some(source_path) = fact.from.strip_prefix("view:") {
            if can_publish_view_path(options, source_path) {
                ensure_view_node(graph, source_path);
                if let Some(controller) = &fact.controller {
                    ensure_view_owned(graph, fact, source_path, controller);
                }
            }
        }
        for view_path in &fact.candidates {
            let view_id = format!("view:{view_path}");
            // View-path nodes (view/variable/contains) must only be emitted when that
            // path is in the incremental publish scope — otherwise retain drops them
            // and leaves controller-path `provides`/`renders` edges dangling.
            let publish_view = can_publish_view_path(options, view_path);
            if publish_view {
                ensure_view_node(graph, view_path);
            }
            // Belongs to the rendering file, like `renders`: the view may be stored already.
            if let Some(controller) = &fact.controller {
                ensure_view_owned(graph, fact, view_path, controller);
            }
            let edge_id = format!("edge:renders:{}:{view_id}:{}", fact.call_id, fact.line);
            if !graph.has_edge(&edge_id) {
                graph.push_edge(Edge {
                    id: edge_id,
                    kind: "renders".into(),
                    from: fact.from.clone(),
                    to: Some(view_id.clone()),
                    span: SourceSpan {
                        path: fact.path.clone(),
                        start_line: fact.line,
                        end_line: fact.line,
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": "render",
                        "method": fact.method,
                        "view": fact.view_name,
                        "params": fact.params.iter().map(Value::from).collect::<Vec<_>>(),
                        "resolution": if fact.candidates.len() == 1 { "resolved" } else { "candidate" },
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            // Always emit provides (controller path). Create view-path variables only
            // when the view is in publish scope — otherwise DB must already hold them.
            inject_view_params(graph, &mut sites, view_path, &view_id, fact, publish_view);
        }
    }
    // `$this->layout = 'main'` / writes to layout → layouts/<name>.php owned by controller.
    link_layout_views(graph, &file_paths, &controller_paths);
    // Nested `$this->render` inside a view inherits the controller that owns the parent view.
    propagate_view_ownership(graph);
    Ok(())
}

fn propagate_view_ownership(graph: &mut GraphIndex<'_>) {
    let mut pending: Vec<(String, String, String, usize, String)> = Vec::new();
    for edge in graph.edges.iter().filter(|e| e.kind == "renders") {
        let Some(view_id) = edge.to.clone() else {
            continue;
        };
        let Some(controller) = controller_owning_view_file(graph, &edge.span.path) else {
            continue;
        };
        let class_id = format!("class:{controller}");
        // Rendered by the controller itself: that link is enough.
        if graph.has_edge(&format!("edge:contains:{class_id}:{view_id}")) {
            continue;
        }
        pending.push((
            class_id,
            view_id,
            edge.span.path.clone(),
            edge.span.start_line,
            controller,
        ));
    }
    for (class_id, view_id, path, line, controller) in pending {
        if !graph.has_node(&class_id) {
            continue;
        }
        let owns_id = ownership_id(graph, &class_id, &view_id, &path);
        if graph.has_edge(&owns_id) {
            continue;
        }
        graph.push_edge(Edge {
            id: owns_id,
            kind: "contains".into(),
            from: class_id,
            to: Some(view_id),
            span: SourceSpan {
                path,
                start_line: line,
                end_line: line,
            },
            metadata: json!({
                "framework": "yii2",
                "framework_evidence": "nested_render",
                "controller": controller,
                "resolution": "resolved",
            }),
            trust: 1,
            revision: 0,
        });
    }
}

fn ensure_view_node(graph: &mut GraphIndex<'_>, view_path: &str) {
    let view_id = format!("view:{view_path}");
    if graph.has_node(&view_id) {
        return;
    }
    graph.push_node(Node {
        id: view_id,
        kind: "view".into(),
        name: view_path.rsplit('/').next().unwrap_or(view_path).to_owned(),
        qualified_name: view_path.to_owned(),
        span: SourceSpan {
            path: view_path.to_owned(),
            start_line: 1,
            end_line: 1,
        },
        metadata: json!({
            "framework": "yii2",
            "path": view_path,
            "commented": false,
        }),
        trust: 1,
        revision: 0,
    });
}

/// Every file that proves the ownership has its own link: an edit of one file must not
/// take away what another one states.
fn ownership_id(graph: &GraphIndex<'_>, class_id: &str, view_id: &str, path: &str) -> String {
    let id = format!("edge:contains:{class_id}:{view_id}");
    match graph.node(class_id) {
        Some(class) if class.span.path != path => format!("{id}:{path}"),
        _ => id,
    }
}

fn ensure_view_owned(
    graph: &mut GraphIndex<'_>,
    fact: &RenderFact,
    view_path: &str,
    controller: &str,
) {
    let class_id = format!("class:{controller}");
    if !graph.has_node(&class_id) {
        return;
    }
    let view_id = format!("view:{view_path}");
    let owns_id = ownership_id(graph, &class_id, &view_id, &fact.path);
    if graph.has_edge(&owns_id) {
        return;
    }
    graph.push_edge(Edge {
        id: owns_id,
        kind: "contains".into(),
        from: class_id,
        to: Some(view_id),
        span: SourceSpan {
            path: fact.path.clone(),
            start_line: fact.line,
            end_line: fact.line,
        },
        metadata: json!({
            "framework": "yii2",
            "framework_evidence": "render",
            "view": fact.view_name,
            "resolution": if fact.candidates.len() == 1 {
                "resolved"
            } else {
                "candidate"
            },
        }),
        trust: 1,
        revision: 0,
    });
}

fn scan_view_source_renders(
    files: &[SourceFile],
    graph: &GraphSnapshot,
    controller_paths: &BTreeMap<String, String>,
    file_paths: &BTreeSet<String>,
    options: &AnalysisOptions,
    workers: usize,
) -> Result<Vec<RenderFact>, String> {
    use crate::plugins::php::tokens::{tokenize, TokenKind};
    let mut slots: Vec<Option<Result<Vec<RenderFact>, String>>> =
        files.iter().map(|_| None).collect();
    crate::parallel::try_for_each_mut(
        &mut slots,
        workers,
        || (),
        |_, position, slot| {
            let file = &files[position];
            options.progress.work_started(&file.path);
            let outcome = (|| {
                if !(file.path.contains("/views/") || file.path.contains("/themes/"))
                    || !can_publish_view_path(options, &file.path)
                {
                    return Ok(Vec::new());
                }
                options.check(0)?;
                let Ok(tokens) = tokenize(&file.source, options) else {
                    return Ok(Vec::new());
                };
                let mut out = Vec::new();
                let mut i = 0;
                while i + 4 < tokens.len() {
                    // $this->render('x' / $this->renderPartial(
                    let is_this = tokens[i].kind == TokenKind::Variable
                        && tokens[i].text.eq_ignore_ascii_case("$this");
                    if !(is_this
                        && tokens[i + 1].text == "->"
                        && tokens[i + 2].kind == TokenKind::Ident
                        && tokens[i + 3].text == "(")
                    {
                        i += 1;
                        continue;
                    }
                    let method = tokens[i + 2].text.to_ascii_lowercase();
                    if !RENDER_METHODS.contains(&method.as_str()) {
                        i += 1;
                        continue;
                    }
                    let arg = &tokens[i + 4];
                    let Some(view_name) = matches!(arg.kind, TokenKind::String)
                        .then(|| string_literal_at_start(&arg.text))
                        .flatten()
                    else {
                        i += 1;
                        continue;
                    };
                    let controller = controller_owning_view_file(graph, &file.path)
                        .or_else(|| controller_from_view_path(&file.path, controller_paths));
                    let candidates = resolve_view_paths(
                        &view_name,
                        &method,
                        controller.as_deref(),
                        &file.path,
                        controller_paths,
                        file_paths,
                    );
                    if candidates.is_empty() {
                        i += 1;
                        continue;
                    }
                    out.push(RenderFact {
                        from: format!("view:{}", file.path),
                        call_id: format!("view-src:{}:{}:{method}", file.path, arg.line),
                        path: file.path.clone(),
                        line: arg.line.max(1),
                        view_name,
                        params: Vec::new(),
                        candidates,
                        method,
                        controller,
                    });
                    i += 5;
                }
                Ok(out)
            })();
            options.progress.work_finished(&file.path);
            *slot = Some(outcome);
            Ok(())
        },
    )?;
    let mut out = Vec::new();
    for slot in slots {
        out.extend(slot.expect("yii2 views worker filled its slot")?);
    }
    Ok(out)
}

fn controller_from_view_path(
    path: &str,
    controller_paths: &BTreeMap<String, String>,
) -> Option<String> {
    // partner/views/site/index.php → partner\controllers\SiteController
    // partner/themes/slot/site/index.php → partner\controllers\SiteController
    let path = path.replace('\\', "/");
    let (app, rest) = if let Some(r) = path.split_once("/views/") {
        r
    } else if let Some((app, after)) = path.split_once("/themes/") {
        let rest = after.split_once('/')?.1; // drop theme domain
        (app, rest)
    } else {
        return None;
    };
    let folder = rest.split('/').next()?.to_owned();
    if folder.is_empty() || folder == "layouts" {
        return None;
    }
    // my-bonus → MyBonusController
    let class_short = folder
        .split('-')
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<String>()
        + "Controller";
    let qn = format!("{app}\\controllers\\{class_short}").replace('/', "\\");
    if controller_paths.contains_key(&qn) {
        return Some(qn);
    }
    // Case-insensitive match on short name.
    controller_paths
        .keys()
        .find(|k| {
            k.rsplit('\\').next().is_some_and(|short| {
                short.eq_ignore_ascii_case(&class_short)
                    && k.to_ascii_lowercase().contains(&format!(
                        "\\controllers\\{}",
                        class_short.to_ascii_lowercase()
                    ))
            })
        })
        .cloned()
}

fn controller_owning_view_file(graph: &GraphSnapshot, path: &str) -> Option<String> {
    let view_id = format!("view:{path}");
    graph.edges.iter().find_map(|e| {
        (e.kind == "contains"
            && e.to.as_deref() == Some(view_id.as_str())
            && e.from.starts_with("class:")
            && e.from.contains("Controller"))
        .then(|| e.from.strip_prefix("class:").unwrap_or(&e.from).to_owned())
    })
}

fn link_layout_views(
    graph: &mut GraphIndex<'_>,
    files: &BTreeSet<String>,
    controller_paths: &BTreeMap<String, String>,
) {
    #[derive(Clone)]
    struct LayoutFact {
        from: String,
        edge_id: String,
        path: String,
        line: usize,
        name: String,
        controller: String,
    }
    let facts: Vec<LayoutFact> = graph
        .edges
        .iter()
        .filter(|e| {
            matches!(e.kind.as_str(), "writes" | "property_access")
                && e.metadata["member_name"]
                    .as_str()
                    .is_some_and(|m| m.eq_ignore_ascii_case("layout"))
        })
        .filter_map(|edge| {
            let raw = edge.metadata["value_expression"]
                .as_str()
                .or_else(|| edge.metadata["value_constant"].as_str())
                .unwrap_or("");
            let name = literal_layout_name(raw)?;
            let controller = enclosing_controller(graph, &edge.from).or_else(|| {
                edge.metadata["receiver_class"]
                    .as_str()
                    .and_then(class_if_controller)
            })?;
            Some(LayoutFact {
                from: edge.from.clone(),
                edge_id: edge.id.clone(),
                path: edge.span.path.clone(),
                line: edge.span.start_line,
                name,
                controller,
            })
        })
        .collect();
    for fact in facts {
        let ctrl_file = controller_paths.get(&fact.controller).map(String::as_str);
        let bases = controller_view_bases(&fact.controller, ctrl_file);
        let layout = name_from_layout(&fact.name);
        let mut candidates = Vec::new();
        for base in bases {
            if let Some((app_views, _)) = base.rsplit_once('/') {
                push_existing(
                    &mut candidates,
                    &format!("{app_views}/layouts/{layout}.php"),
                    files,
                );
            }
            if let Some(app) = app_root_from_views_base(&base) {
                push_existing(
                    &mut candidates,
                    &format!("{app}/views/layouts/{layout}.php"),
                    files,
                );
            }
        }
        for view_path in candidates {
            let view_id = format!("view:{view_path}");
            if !graph.has_node(&view_id) {
                graph.push_node(Node {
                    id: view_id.clone(),
                    kind: "view".into(),
                    name: view_path
                        .rsplit('/')
                        .next()
                        .unwrap_or(&view_path)
                        .to_owned(),
                    qualified_name: view_path.clone(),
                    span: SourceSpan {
                        path: view_path.clone(),
                        start_line: 1,
                        end_line: 1,
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "path": view_path,
                        "layout": true,
                        "commented": false,
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            let class_id = format!("class:{}", fact.controller);
            let owns_id = format!("edge:contains:{class_id}:{view_id}");
            if graph.has_node(&class_id) && !graph.has_edge(&owns_id) {
                graph.push_edge(Edge {
                    id: owns_id,
                    kind: "contains".into(),
                    from: class_id,
                    to: Some(view_id.clone()),
                    span: SourceSpan {
                        path: fact.path.clone(),
                        start_line: fact.line,
                        end_line: fact.line,
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": "layout",
                        "view": fact.name,
                        "resolution": "resolved",
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
            let edge_id = format!("edge:renders:{}:{view_id}:{}", fact.edge_id, fact.line);
            if !graph.has_edge(&edge_id) {
                graph.push_edge(Edge {
                    id: edge_id,
                    kind: "renders".into(),
                    from: fact.from.clone(),
                    to: Some(view_id),
                    span: SourceSpan {
                        path: fact.path.clone(),
                        start_line: fact.line,
                        end_line: fact.line,
                    },
                    metadata: json!({
                        "framework": "yii2",
                        "framework_evidence": "layout",
                        "view": fact.name,
                        "resolution": "resolved",
                    }),
                    trust: 1,
                    revision: 0,
                });
            }
        }
    }
}

fn literal_layout_name(raw: &str) -> Option<String> {
    let t = raw.trim().trim_end_matches(';').trim();
    let bytes = t.as_bytes();
    if bytes.len() >= 2
        && (bytes[0] == b'\'' || bytes[0] == b'"')
        && bytes[0] == bytes[bytes.len() - 1]
    {
        let inner = &t[1..t.len() - 1];
        return (!inner.is_empty()).then(|| inner.to_owned());
    }
    None
}

fn name_from_layout(name: &str) -> &str {
    name.trim_start_matches('/')
        .trim_start_matches("layouts/")
        .trim_end_matches(".php")
}

struct RenderFact {
    from: String,
    call_id: String,
    path: String,
    line: usize,
    view_name: String,
    params: Vec<Param>,
    candidates: Vec<String>,
    method: String,
    controller: Option<String>,
}

#[derive(Clone)]
struct Param {
    name: String,
    type_name: String,
    type_source: String,
}

impl From<&Param> for Value {
    fn from(p: &Param) -> Self {
        json!({
            "name": p.name,
            "type": p.type_name,
            "type_source": p.type_source,
        })
    }
}

fn params_from_args(args: Option<&Vec<Value>>) -> Vec<Param> {
    let Some(args) = args else {
        return Vec::new();
    };
    // render($view, $params) — params is 2nd; renderFile same.
    let params_arg = args.get(1).or_else(|| args.first());
    let Some(items) = params_arg
        .and_then(|a| a.get("items"))
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            Some(Param {
                name: item.get("name")?.as_str()?.to_owned(),
                type_name: item
                    .get("type")
                    .and_then(|t| t.as_str())
                    .unwrap_or("unknown")
                    .to_owned(),
                type_source: item
                    .get("type_source")
                    .and_then(|t| t.as_str())
                    .unwrap_or("code")
                    .to_owned(),
            })
        })
        .collect()
}

fn view_name_from_arg(_arg: &Value, metadata: &Value) -> Option<String> {
    // Prefer literal from expression: render('index', …) / render("index", …
    let expr = metadata.get("expression")?.as_str()?;
    let after = expr.split_once('(')?.1;
    string_literal_at_start(after.trim_start())
}

fn string_literal_at_start(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let quote = bytes[0];
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let mut out = String::new();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return (!out.is_empty()).then_some(out);
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    None
}

fn enclosing_controller(graph: &GraphIndex<'_>, site_id: &str) -> Option<String> {
    let mut current = site_id.to_owned();
    for _ in 0..4 {
        let parent = graph.edges.iter().find_map(|e| {
            (e.kind == "contains" && e.to.as_deref() == Some(current.as_str()))
                .then(|| e.from.clone())
        })?;
        let node = graph.node(&parent)?;
        if node.kind == "method" {
            let class = node.qualified_name.rsplit_once("::")?.0;
            if class.ends_with("Controller") {
                return Some(class.to_owned());
            }
            current = parent;
            continue;
        }
        if node.kind == "class" && node.qualified_name.ends_with("Controller") {
            return Some(node.qualified_name.clone());
        }
        current = parent;
    }
    None
}

fn class_if_controller(receiver: &str) -> Option<String> {
    let part = receiver
        .split('|')
        .map(str::trim)
        .find(|p| p.ends_with("Controller") && !p.is_empty())?;
    Some(part.split('<').next().unwrap_or(part).to_owned())
}

fn resolve_view_paths(
    view: &str,
    method: &str,
    controller: Option<&str>,
    call_path: &str,
    controller_paths: &BTreeMap<String, String>,
    files: &BTreeSet<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let method_l = method.to_ascii_lowercase();
    if method_l == "renderfile" {
        for path in expand_alias_or_path(view, call_path) {
            push_existing(&mut out, &path, files);
        }
        return out;
    }
    // Alias / absolute application view
    if view.starts_with('@') || view.starts_with('/') {
        for path in expand_alias_or_path(view, call_path) {
            push_existing(&mut out, &path, files);
        }
        return out;
    }
    // Relative to controller viewPath (and theme overrides from BaseController pathMap).
    if let Some(class) = controller {
        let ctrl_file = controller_paths.get(class).map(String::as_str);
        let bases = controller_view_bases(class, ctrl_file);
        for base in bases {
            let path = format!("{base}/{view}.php");
            push_existing(&mut out, &path, files);
            // Theme override: @app/views → @app/themes/<domain>/… (domain unknown → all themes)
            if let Some(app) = app_root_from_views_base(&base) {
                for theme in theme_view_candidates(app, &base, view, files) {
                    push_existing(&mut out, &theme, files);
                }
            }
        }
    }
    // View::render from inside a view file — same directory / relative
    if call_path.contains("/views/") || call_path.contains("/themes/") {
        if let Some(dir) = call_path.rsplit_once('/').map(|(d, _)| d) {
            push_existing(&mut out, &format!("{dir}/{view}.php"), files);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn controller_view_bases(class: &str, controller_file: Option<&str>) -> Vec<String> {
    let mut bases = Vec::new();
    let id = controller_id(class);
    // partner\controllers\MyBonusController + file partner/controllers/… → partner/views/my-bonus
    if let Some(file) = controller_file {
        if let Some(root) = file.split_once("/controllers/").map(|(r, _)| r) {
            if let Some(id) = &id {
                bases.push(format!("{root}/views/{id}"));
            }
        }
        // modules/.../controllers/... → modules/.../views/{id}
        if let Some(idx) = file.find("/modules/") {
            if let Some(controllers_at) = file[idx..].find("/controllers/") {
                let module_root = &file[..idx + controllers_at];
                if let Some(id) = &id {
                    // api subfolder controllers: views may live under views/api/…
                    if let Some(sub) = file.split("/controllers/").nth(1).and_then(|rest| {
                        rest.rsplit_once('/')
                            .map(|(dir, _)| dir)
                            .filter(|d| !d.is_empty())
                    }) {
                        bases.push(format!("{module_root}/views/{sub}/{id}"));
                    }
                    bases.push(format!("{module_root}/views/{id}"));
                }
            }
        }
    }
    // Namespace fallback: partner\controllers\X → partner/views/…
    if let Some(id) = id {
        if let Some(ns) = class.rsplit_once("\\controllers\\").map(|(n, _)| n) {
            let root = ns.replace('\\', "/");
            let candidate = format!("{root}/views/{id}");
            if !bases.contains(&candidate) {
                bases.push(candidate);
            }
        }
    }
    bases
}

fn controller_id(class: &str) -> Option<String> {
    let short = class.rsplit('\\').next()?;
    let name = short.strip_suffix("Controller")?;
    if name.is_empty() {
        return None;
    }
    Some(camel_to_id(name))
}

fn camel_to_id(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn expand_alias_or_path(view: &str, call_path: &str) -> Vec<String> {
    let mut raw = view.trim().trim_matches('/').to_owned();
    if let Some(alias) = raw.strip_prefix('@') {
        // @partner/views/foo → partner/views/foo; @particles/x → particles/x (approx)
        raw = alias.replace('\\', "/");
    } else if view.starts_with('/') {
        // /layouts/main → {app}/views/layouts/main from call site app
        if let Some(app) = call_path.split('/').next() {
            raw = format!("{app}/views{}", view);
        } else {
            raw = format!("views{}", view);
        }
    }
    if !raw.ends_with(".php") {
        raw.push_str(".php");
    }
    vec![normalize_path(&raw)]
}

fn app_root_from_views_base(base: &str) -> Option<&str> {
    base.split_once("/views/").map(|(app, _)| app)
}

fn theme_view_candidates(
    app: &str,
    views_base: &str,
    view: &str,
    files: &BTreeSet<String>,
) -> Vec<String> {
    // BaseController pathMap: '@partner/views' => '@partner/themes/' . $domain
    // So partner/views/my-bonus/index.php ↔ partner/themes/<domain>/my-bonus/index.php
    let suffix = views_base
        .strip_prefix(&format!("{app}/views"))
        .unwrap_or("")
        .trim_start_matches('/');
    let mut out = Vec::new();
    let prefix = format!("{app}/themes/");
    for path in files {
        if !path.starts_with(&prefix) || !path.ends_with(&format!("/{view}.php")) {
            continue;
        }
        // themes/<domain>/<suffix>/<view>.php
        let rest = &path[prefix.len()..];
        let Some((domain, rem)) = rest.split_once('/') else {
            continue;
        };
        let expected = if suffix.is_empty() {
            format!("{view}.php")
        } else {
            format!("{suffix}/{view}.php")
        };
        if rem == expected || rem.ends_with(&format!("/{expected}")) {
            let _ = domain;
            out.push(path.clone());
        }
    }
    out
}

fn push_existing(out: &mut Vec<String>, path: &str, files: &BTreeSet<String>) {
    let path = normalize_path(path);
    if files.contains(&path) {
        out.push(path);
    }
}

fn normalize_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// Whether view-path facts may be added to this snapshot (full build or path in scope).
fn can_publish_view_path(options: &AnalysisOptions, view_path: &str) -> bool {
    let Some(incremental) = &options.incremental else {
        return true;
    };
    match incremental.scope() {
        None => true,
        Some(paths) => paths.contains(view_path),
    }
}

/// Positions of the edges and variables inside rendered views: params are matched against
/// the view they reach, not against the whole graph.
struct ViewSites {
    by_path: BTreeMap<String, PathSites>,
}
#[derive(Default)]
struct PathSites {
    edges: Vec<usize>,
    variables: Vec<usize>,
}
impl ViewSites {
    fn new<'a>(graph: &GraphIndex<'_>, views: impl Iterator<Item = &'a String>) -> Self {
        let mut by_path: BTreeMap<String, PathSites> = views
            .map(|path| (path.clone(), PathSites::default()))
            .collect();
        for (at, edge) in graph.edges.iter().enumerate() {
            if let Some(sites) = by_path.get_mut(&edge.span.path) {
                sites.edges.push(at);
            }
        }
        for (at, node) in graph.nodes.iter().enumerate() {
            if node.kind == "variable" {
                if let Some(sites) = by_path.get_mut(&node.span.path) {
                    sites.variables.push(at);
                }
            }
        }
        Self { by_path }
    }
}

/// Params become typed view variables + annotate matching read_sites in the view file.
fn inject_view_params(
    graph: &mut GraphIndex<'_>,
    sites: &mut ViewSites,
    view_path: &str,
    view_id: &str,
    fact: &RenderFact,
    publish_view_nodes: bool,
) {
    let sites = sites.by_path.entry(view_path.to_owned()).or_default();
    for param in &fact.params {
        let var_id = format!("variable:{view_id}:${}", param.name);
        if publish_view_nodes && !graph.has_node(&var_id) {
            sites.variables.push(graph.nodes.len());
            graph.push_node(Node {
                id: var_id.clone(),
                kind: "variable".into(),
                name: format!("${}", param.name),
                qualified_name: format!("{view_path}::${}", param.name),
                span: SourceSpan {
                    path: view_path.to_owned(),
                    start_line: 1,
                    end_line: 1,
                },
                metadata: json!({
                    "type": param.type_name,
                    "type_source": "framework",
                    "framework": "yii2",
                    "framework_evidence": "render_param",
                    "commented": false,
                }),
                trust: 1,
                revision: 0,
            });
            graph.push_edge(Edge {
                id: format!("edge:contains:{view_id}:{var_id}"),
                kind: "contains".into(),
                from: view_id.to_owned(),
                to: Some(var_id.clone()),
                span: SourceSpan {
                    path: view_path.to_owned(),
                    start_line: 1,
                    end_line: 1,
                },
                metadata: json!({}),
                trust: 1,
                revision: 0,
            });
        }
        let provide_id = format!("edge:provides:{}:{var_id}:{}", fact.call_id, fact.line);
        if !graph.has_edge(&provide_id) {
            graph.push_edge(Edge {
                id: provide_id,
                kind: "provides".into(),
                from: fact.from.clone(),
                to: Some(var_id.clone()),
                span: SourceSpan {
                    path: fact.path.clone(),
                    start_line: fact.line,
                    end_line: fact.line,
                },
                metadata: json!({
                    "framework": "yii2",
                    "framework_evidence": "render_param",
                    "name": param.name,
                    "type": param.type_name,
                }),
                trust: 1,
                revision: 0,
            });
        }
        if !publish_view_nodes {
            continue;
        }
        // Annotate existing occurrence sites in the view that mention $name.
        for &at in &sites.edges {
            let metadata = graph.edge_metadata_mut(at);
            let member = metadata["member_name"].as_str().unwrap_or("");
            let expr = metadata["expression"].as_str().unwrap_or("");
            let is_var = member == param.name
                || expr == format!("${}", param.name)
                || expr.starts_with(&format!("${}->", param.name))
                || expr.starts_with(&format!("${}::", param.name));
            if !is_var {
                continue;
            }
            if metadata["receiver_class"]
                .as_str()
                .is_none_or(|c| c.is_empty() || c == "unknown" || c == "mixed")
                && param.type_name != "unknown"
                && !param.type_name.is_empty()
            {
                metadata["receiver_class"] = json!(param.type_name);
                metadata["type_source"] = json!("framework");
                metadata["framework"] = json!("yii2");
                metadata["framework_evidence"] = json!("render_param");
            }
        }
        let name = format!("${}", param.name);
        for &at in &sites.variables {
            if graph.nodes[at].name == name {
                let metadata = graph.node_metadata_mut(at);
                let ty = metadata["type"].as_str().unwrap_or("unknown");
                if ty == "unknown" || ty.is_empty() || ty == "mixed" {
                    metadata["type"] = json!(param.type_name);
                    metadata["type_source"] = json!("framework");
                    metadata["framework"] = json!("yii2");
                    metadata["framework_evidence"] = json!("render_param");
                }
            }
        }
    }
}
