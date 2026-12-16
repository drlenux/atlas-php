//! Incremental analysis scope. Pure, language-neutral functions over declaration nodes,
//! shared by language plugins (to limit body analysis) and the index coordinator (to
//! filter and publish), so that both arrive at the same scope.
use super::{shared::Shared, SourceFile};
use crate::domain::{Edge, Node};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Declaration entries per source path.
pub type Surface = BTreeMap<String, BTreeSet<String>>;

const DECLARATIONS: [&str; 8] = [
    "class",
    "interface",
    "trait",
    "enum",
    "method",
    "function",
    "property",
    "constant",
];
const CLASS_LIKE: [&str; 4] = ["class", "interface", "trait", "enum"];
/// Metadata that other files' analysis depends on (types, members, hierarchy).
const SURFACE_FIELDS: [&str; 12] = [
    "type",
    "type_source",
    "declared_return_type",
    "annotated_return_type",
    "parameters",
    "parent",
    "interfaces",
    "traits",
    "magic",
    "access",
    "relation",
    "implemented_by",
];

/// What other files can observe of each file's declarations: ids and their types,
/// without positions, fingerprints or bodies (a body edit leaves it unchanged).
pub fn declaration_surface(nodes: &[Node]) -> Surface {
    let mut surface = Surface::new();
    for node in nodes {
        // A property that follows from a column is compared by `Shared`.
        if !DECLARATIONS.contains(&node.kind.as_str())
            || node.metadata["closure"] == true
            || node.metadata["framework_evidence"] == "ddl_column"
        {
            continue;
        }
        let fields: Map<String, Value> = SURFACE_FIELDS
            .iter()
            .filter_map(|key| {
                node.metadata
                    .get(*key)
                    .filter(|v| !v.is_null())
                    .map(|v| ((*key).to_owned(), v.clone()))
            })
            .collect();
        surface
            .entry(node.span.path.clone())
            .or_default()
            .insert(format!("{}|{}", node.id, Value::Object(fields)));
    }
    surface
}

/// Return types read from bodies, by function ID.
pub type InferredReturns = BTreeMap<String, String>;

/// Metadata of a function whose type neither a declaration nor PHPDoc states.
pub const INFERRED_RETURN: &str = "inferred_return_type";

/// What bodies told about return types. Not a part of the surface: a body edit does not
/// rebuild dependents, but their next rebuild must know these types.
pub fn inferred_returns(nodes: &[Node]) -> InferredReturns {
    nodes
        .iter()
        .filter_map(|n| {
            Some((
                n.id.clone(),
                n.metadata.get(INFERRED_RETURN)?.as_str()?.into(),
            ))
        })
        .collect()
}

/// Files whose bodies give facts to another file: `target path → source path → facts`.
pub type Feeders = BTreeMap<String, BTreeMap<String, BTreeSet<String>>>;

/// `render()` passes parameter types into a template and proves that it is a view.
pub const FEEDING_EDGE: &str = "renders";

/// `class → files` with calls that list every field of the class without naming it, like
/// `$model->save()`.
pub type Listings = BTreeMap<String, BTreeSet<String>>;

/// Metadata of the facts such a call produces, one per field.
pub const LISTING: &str = "mass_load";

fn listings(edges: &[Edge]) -> Listings {
    let mut listings = Listings::new();
    for edge in edges.iter().filter(|e| e.metadata[LISTING] == true) {
        let classes = edge.metadata["receiver_class"].as_str().unwrap_or("");
        for class in classes.split('|') {
            let class = class.split('<').next().unwrap_or(class);
            listings
                .entry(class.trim_start_matches(['\\', '?']).to_ascii_lowercase())
                .or_default()
                .insert(edge.span.path.clone());
        }
    }
    listings
}

/// What an incremental run must know about the previous publication.
#[derive(Clone, Debug, Default)]
pub struct Baseline {
    pub files: BTreeSet<String>,
    pub surface: Surface,
    /// Bodies outside the scope are not read again.
    pub returns: InferredReturns,
    pub feeders: Feeders,
    pub listings: Listings,
    pub shared: Shared,
}
impl Baseline {
    pub fn new(files: BTreeSet<String>, nodes: &[Node], edges: &[Edge]) -> Self {
        Self {
            files,
            surface: declaration_surface(nodes),
            returns: inferred_returns(nodes),
            feeders: feeders(edges),
            listings: listings(edges),
            shared: Shared::new(nodes, edges),
        }
    }
    /// A partial run reads bodies only in its scope; what others state stays known.
    pub fn keep_outside(&mut self, scope: &BTreeSet<String>, previous: &Self) {
        let unchanged = |path: &str| !scope.contains(path) && self.files.contains(path);
        self.shared.keep_outside(unchanged, &previous.shared.uses);
        for sources in self.feeders.values_mut() {
            sources.retain(|path, _| scope.contains(path));
        }
        for paths in self.listings.values_mut() {
            paths.retain(|path| scope.contains(path));
        }
        for (class, paths) in &previous.listings {
            let unchanged = paths.iter().filter(|path| unchanged(path)).cloned();
            let current = self.listings.entry(class.clone()).or_default();
            current.extend(unchanged);
        }
        for (target, sources) in &previous.feeders {
            let unchanged = sources.iter().filter(|(path, _)| unchanged(path));
            self.feeders
                .entry(target.clone())
                .or_default()
                .extend(unchanged.map(|(path, facts)| (path.clone(), facts.clone())));
        }
        self.feeders.retain(|_, sources| !sources.is_empty());
    }
}

fn feeders(edges: &[Edge]) -> Feeders {
    let mut feeders = Feeders::new();
    for edge in edges.iter().filter(|e| e.kind == FEEDING_EDGE) {
        let target = edge.to.as_deref().and_then(|id| id.split_once(':'));
        if let Some((_, path)) = target {
            let params = edge.metadata["params"].as_array();
            feeders
                .entry(path.to_owned())
                .or_default()
                .entry(edge.span.path.clone())
                .or_default()
                .extend(params.into_iter().flatten().map(Value::to_string));
        }
    }
    feeders
}

/// Unchanged files that the analysis of `scope` proved outdated: templates got other
/// parameters, a function they mention returns another type, or a database object they
/// name changed.
pub fn stale_dependents(
    context: &super::Incremental,
    scope: &BTreeSet<String>,
    files: &[SourceFile],
    nodes: &[Node],
    edges: &[Edge],
) -> BTreeSet<String> {
    let read = |path: &String| scope.contains(path) || context.removed.contains(path);
    let previous = &context.previous;
    let current = feeders(edges);
    let nothing = BTreeMap::new();
    let mut stale: BTreeSet<String> = previous
        .feeders
        .keys()
        .chain(current.keys())
        .filter(|target| {
            let facts = |feeders: &'_ Feeders| -> BTreeMap<String, BTreeSet<String>> {
                let sources = feeders.get(*target).unwrap_or(&nothing).iter();
                let sources = sources.filter(|(path, _)| read(path));
                sources.map(|(p, f)| (p.clone(), f.clone())).collect()
            };
            facts(&previous.feeders) != facts(&current)
        })
        .cloned()
        .collect();
    let returns = inferred_returns(nodes);
    let retyped: BTreeSet<&str> = nodes
        .iter()
        .filter(|n| matches!(n.kind.as_str(), "method" | "function"))
        .filter(|n| scope.contains(&n.span.path) && n.metadata["closure"] != true)
        .filter(|n| previous.returns.get(&n.id) != returns.get(&n.id))
        .map(|n| n.id.as_str())
        .collect();
    let implements = |n: &Node| {
        let method = n.metadata["implemented_by"].as_str();
        method.is_some_and(|id| retyped.contains(id))
    };
    let names: BTreeSet<&str> = nodes
        .iter()
        .filter(|n| retyped.contains(n.id.as_str()) || implements(n))
        .map(|n| n.name.trim_start_matches('$'))
        .collect();
    stale.extend(mentioning(files, &names));
    stale.extend(Shared::new(nodes, edges).stale(&previous.shared, files));
    let known: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    stale.retain(|path| known.contains(path.as_str()) && !scope.contains(path));
    stale
}

pub struct ScopeInput<'a> {
    /// Existing files whose content changed since the last publication.
    pub changed: &'a BTreeSet<String>,
    /// Files that no longer exist.
    pub removed: &'a BTreeSet<String>,
    pub previous: &'a Surface,
    pub feeders: &'a Feeders,
    pub listings: &'a Listings,
    /// Files known to be outdated for another reason.
    pub stale: &'a BTreeSet<String>,
    pub current: &'a Surface,
    /// Every analyzed source (for name mentions).
    pub files: &'a [SourceFile],
    /// Current declaration nodes (for the class hierarchy).
    pub nodes: &'a [Node],
}

/// Files whose bodies must be analyzed again: the changed files, files that mention a
/// changed declaration by name, descendants of classes whose members changed, and the
/// files that feed any of them.
/// `None` means the scope is too wide and a full rebuild is the better choice.
pub fn incremental_scope(input: &ScopeInput) -> Option<BTreeSet<String>> {
    let empty = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut member_owners = BTreeSet::new();
    let mut relisted = BTreeSet::new();
    for path in input.changed.iter().chain(input.removed) {
        let previous = input.previous.get(path).unwrap_or(&empty);
        let current = input.current.get(path).unwrap_or(&empty);
        for entry in previous.symmetric_difference(current) {
            let id = entry.split('|').next().unwrap_or(entry);
            changed_names(id, &mut names, &mut member_owners);
            if let Some((class, _)) = id
                .strip_prefix("property:")
                .and_then(|p| p.rsplit_once("::"))
            {
                relisted.insert(class);
            }
        }
    }
    let mut scope: BTreeSet<String> = input.changed.union(input.stale).cloned().collect();
    for class in relisted {
        match input.listings.get(&class.to_ascii_lowercase()) {
            Some(paths) => scope.extend(paths.iter().cloned()),
            // No such call is known: the new field still matters where the class is named.
            None => drop(names.insert(short_name(class).to_owned())),
        }
    }
    let names = names.iter().map(String::as_str).collect();
    scope.extend(mentioning(input.files, &names));
    scope.extend(descendant_paths(input.nodes, &member_owners));
    add_feeders(&mut scope, input.removed, input.feeders);
    let limit = (input.files.len() / 4).max(50);
    (scope.len() <= limit).then_some(scope)
}

fn add_feeders(scope: &mut BTreeSet<String>, removed: &BTreeSet<String>, feeders: &Feeders) {
    let mut pending: Vec<String> = scope.union(removed).cloned().collect();
    while let Some(path) = pending.pop() {
        for source in feeders.get(&path).into_iter().flat_map(BTreeMap::keys) {
            if !removed.contains(source) && scope.insert(source.clone()) {
                pending.push(source.clone());
            }
        }
    }
}

/// `class:A\B` → `B` (class-level change); `method:A\B::m` → `m` and owner `A\B`.
fn changed_names(id: &str, names: &mut BTreeSet<String>, owners: &mut BTreeSet<String>) {
    let Some((kind, qualified)) = id.split_once(':') else {
        return;
    };
    if CLASS_LIKE.contains(&kind) {
        names.insert(short_name(qualified).to_owned());
        return;
    }
    match qualified.rsplit_once("::") {
        Some((owner, member)) => {
            names.insert(member.trim_start_matches('$').to_owned());
            owners.insert(owner.to_ascii_lowercase());
        }
        None => {
            names.insert(short_name(qualified).to_owned());
        }
    }
}

fn short_name(qualified: &str) -> &str {
    qualified.rsplit('\\').next().unwrap_or(qualified)
}

/// Paths of class-like declarations that extend, implement or use any of `owners`.
fn descendant_paths(nodes: &[Node], owners: &BTreeSet<String>) -> BTreeSet<String> {
    let mut children: HashMap<String, Vec<&Node>> = HashMap::new();
    for node in nodes
        .iter()
        .filter(|n| CLASS_LIKE.contains(&n.kind.as_str()))
    {
        let bases = node.metadata["parent"].as_str().into_iter().chain(
            ["interfaces", "traits"]
                .iter()
                .filter_map(|key| node.metadata[*key].as_array())
                .flatten()
                .filter_map(Value::as_str),
        );
        for base in bases {
            children
                .entry(base.trim_start_matches('\\').to_ascii_lowercase())
                .or_default()
                .push(node);
        }
    }
    let mut paths = BTreeSet::new();
    let mut pending: Vec<String> = owners.iter().cloned().collect();
    let mut seen = BTreeSet::new();
    while let Some(class) = pending.pop() {
        if !seen.insert(class.clone()) {
            continue;
        }
        for child in children.get(&class).into_iter().flatten() {
            paths.insert(child.span.path.clone());
            pending.push(child.qualified_name.to_ascii_lowercase());
        }
    }
    paths
}

/// Files where any of `names` occurs as a whole identifier. Like in PHP, every byte
/// outside ASCII belongs to an identifier.
pub(super) fn mentioning(files: &[SourceFile], names: &BTreeSet<&str>) -> BTreeSet<String> {
    if names.is_empty() {
        return BTreeSet::new();
    }
    let separator = |b: &u8| !(b.is_ascii_alphanumeric() || *b == b'_' || *b >= 0x80);
    let names: std::collections::HashSet<&[u8]> = names.iter().map(|n| n.as_bytes()).collect();
    let mentions = |file: &&SourceFile| {
        let mut words = file.source.as_bytes().split(separator);
        words.any(|word| !word.is_empty() && names.contains(word))
    };
    let found = files.iter().filter(mentions);
    found.map(|file| file.path.clone()).collect()
}
