//! Read-only agent tools over the impact graphs (#1719 slice 3, D138, D151).
//!
//! Three tools for an MCP host or CLI: `impact` (Layer 1 dependents or dependencies), `callers` (Layer 2
//! callers or callees) and `change_impact` (what a set of changed files touches, both layers). Pure: the
//! caller loads and verifies nothing here, reads no files and holds no state. Every call is checked
//! against the reader's grant first (D43): a repository outside it behaves exactly as if it did not
//! exist, so a hidden repository leaves no count, name or hint. Answers stay advisory and carry the
//! commit each graph was built from; nothing is ever served as current without being compared (D10).
use crate::code_graph::{self, CodeGraphDoc, Direction as CodeDirection, ProvState};
use crate::depgraph::{Graph, NodeId};
use crate::impact_graph::{self, restrict, Direction, Freshness, GraphDoc};
use portfolio_domain::code::DefKind;
use serde_json::{json, Map, Value as Json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const CONFIG_CONTRACT: &str = "portfolio-impact-config-v1";
pub const MAX_PATHS: usize = 200;
pub const MAX_DEPTH: usize = 5;
pub const MAX_AFFECTED: usize = 500;

/// Which graph files the tools read. Paths are the operator's; the host loads and verifies them.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub contract: String,
    #[serde(default)]
    pub graph: Option<String>,
    #[serde(default)]
    pub code_graphs: Vec<String>,
}

/// Verified graphs ready to query.
#[derive(Debug, Default)]
pub struct Loaded {
    pub graph: Option<GraphDoc>,
    pub code: Vec<CodeGraphDoc>,
}

fn text(d: &str) -> Json {
    json!({"type": "string", "description": d})
}

pub fn tool_specs() -> Vec<Json> {
    let current = json!({"type": "object", "additionalProperties": {"type": "string"},
        "description": "Your current commit per repository id. Without it every answer is reported unchecked, never fresh."});
    let tool = |name: &str, description: &str, props: Json, required: &[&str]| {
        json!({"name": name, "description": description,
            "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false}})
    };
    vec![
        tool(
            "impact",
            "Which packages depend on a package (dependents) or what it depends on (dependencies), across repositories, from Cargo manifests. Read-only and advisory; stale or unchecked graphs and repositories with gaps are named, never served as current.",
            json!({"repository_id": text("Repository id of the package"), "package": text("Package name"),
                "direction": {"type": "string", "enum": ["dependents", "dependencies"]}, "current": current}),
            &["repository_id", "package"],
        ),
        tool(
            "callers",
            "Who calls or uses a symbol (callers) or what it calls (callees) inside a repository. Every edge is inferred from names and says how it was resolved; macro and trait dispatch are not followed.",
            json!({"symbol": text("`::` path matched against the end of symbol paths, e.g. Graph::build"),
                "repository_id": text("Limit to one repository; every readable one if omitted"),
                "direction": {"type": "string", "enum": ["callers", "callees"]}, "current": current}),
            &["symbol"],
        ),
        tool(
            "change_impact",
            "What a change will touch: given changed file paths in one repository, the symbols defined there, their transitive callers, and the packages that depend on any changed package. Advisory; it never acts on a result.",
            json!({"repository_id": text("Repository the files are in"),
                "paths": {"type": "array", "items": {"type": "string", "minLength": 1}, "minItems": 1, "maxItems": MAX_PATHS,
                    "description": "Changed file paths relative to the repository root, for example from git diff --name-only"},
                "depth": {"type": "integer", "minimum": 1, "maximum": MAX_DEPTH, "description": "How many caller hops to follow; 2 if omitted"},
                "current": current}),
            &["repository_id", "paths"],
        ),
    ]
}

/// Reject any argument that is not in `allowed`, so a typo never silently changes the question.
fn only(args: &Json, allowed: &[&str]) -> Result<(), String> {
    let Some(obj) = args.as_object() else {
        return Err("arguments must be an object".into());
    };
    match obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(format!("unknown argument {k}")),
        None => Ok(()),
    }
}
fn string<'a>(args: &'a Json, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) if !s.is_empty() => Ok(Some(s)),
        Some(_) => Err(format!("{key} must be a non-empty string")),
    }
}
fn required<'a>(args: &'a Json, key: &str) -> Result<&'a str, String> {
    string(args, key)?.ok_or_else(|| format!("{key} is required"))
}
fn current(args: &Json) -> Result<BTreeMap<String, String>, String> {
    match args.get("current") {
        None | Some(Json::Null) => Ok(BTreeMap::new()),
        Some(Json::Object(m)) => m
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|c| (k.clone(), c.to_string()))
                    .ok_or_else(|| "current values must be strings".to_string())
            })
            .collect(),
        Some(_) => Err("current must be an object of repository id to commit".into()),
    }
}

/// Run one tool call. `allow` is the reader's grant over repository ids.
pub fn call(
    name: &str,
    args: &Json,
    loaded: &Loaded,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Json, String> {
    match name {
        "impact" => impact(args, loaded, allow),
        "callers" => callers(args, loaded, allow),
        "change_impact" => change_impact(args, loaded, allow),
        other => Err(format!("unknown tool {other}")),
    }
}

fn granted_graph(
    loaded: &Loaded,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Option<GraphDoc>, String> {
    let Some(doc) = &loaded.graph else {
        return Ok(None);
    };
    doc.graph().map_err(|e| e.to_string())?;
    Ok(Some(restrict(doc, allow)))
}

fn impact(args: &Json, loaded: &Loaded, allow: &dyn Fn(&str) -> bool) -> Result<Json, String> {
    only(args, &["repository_id", "package", "direction", "current"])?;
    let (repo, package) = (required(args, "repository_id")?, required(args, "package")?);
    let direction = match string(args, "direction")?.unwrap_or("dependents") {
        "dependents" => Direction::Dependents,
        "dependencies" => Direction::Dependencies,
        other => return Err(format!("unknown direction {other}")),
    };
    let cur = current(args)?;
    let unknown = || format!("unknown package {package} in repository {repo}");
    if !allow(repo) {
        return Err(unknown());
    }
    let doc = granted_graph(loaded, allow)?.ok_or_else(unknown)?;
    let cur: BTreeMap<_, _> = cur.into_iter().filter(|(r, _)| allow(r)).collect();
    let start = NodeId {
        repository_id: repo.into(),
        package: package.into(),
    };
    let answer = impact_graph::query(&doc, &start, direction, &cur).map_err(|e| e.to_string())?;
    serde_json::to_value(answer).map_err(|e| e.to_string())
}

fn callers(args: &Json, loaded: &Loaded, allow: &dyn Fn(&str) -> bool) -> Result<Json, String> {
    only(args, &["symbol", "repository_id", "direction", "current"])?;
    let symbol = required(args, "symbol")?;
    let only_repo = string(args, "repository_id")?;
    let direction = match string(args, "direction")?.unwrap_or("callers") {
        "callers" => CodeDirection::Callers,
        "callees" => CodeDirection::Callees,
        other => return Err(format!("unknown direction {other}")),
    };
    let cur = current(args)?;
    let mut results = Vec::new();
    for doc in &loaded.code {
        if !allow(&doc.repository_id) || only_repo.is_some_and(|r| r != doc.repository_id) {
            continue;
        }
        let at = cur.get(&doc.repository_id).map(String::as_str);
        match code_graph::query(doc, symbol, direction, at) {
            Ok(a) => results.push(serde_json::to_value(a).map_err(|e| e.to_string())?),
            Err(code_graph::QueryError::UnknownSymbol(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    if results.is_empty() {
        return Err(format!("unknown symbol {symbol}"));
    }
    Ok(json!({"contract": "portfolio-impact-query-v1", "results": results}))
}

/// Directory of a manifest path: `crates/a/Cargo.toml` is `crates/a`, the root manifest is `""`.
fn manifest_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}
fn under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.starts_with(&format!("{dir}/"))
}

fn change_impact(
    args: &Json,
    loaded: &Loaded,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Json, String> {
    only(args, &["repository_id", "paths", "depth", "current"])?;
    let repo = required(args, "repository_id")?;
    let paths: Vec<&str> = match args.get("paths") {
        Some(Json::Array(a)) if !a.is_empty() && a.len() <= MAX_PATHS => a
            .iter()
            .map(|p| {
                p.as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("paths must be non-empty strings")
            })
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(format!(
                "paths must be a list of 1 to {MAX_PATHS} file paths"
            ))
        }
    };
    let depth = match args.get("depth") {
        None | Some(Json::Null) => 2,
        Some(v) => v
            .as_u64()
            .filter(|d| (1..=MAX_DEPTH as u64).contains(d))
            .ok_or(format!("depth must be 1 to {MAX_DEPTH}"))? as usize,
    };
    let cur = current(args)?;
    let code = loaded
        .code
        .iter()
        .find(|d| d.repository_id == repo && allow(repo));
    let graph = if allow(repo) {
        granted_graph(loaded, allow)?
    } else {
        None
    };
    let in_graph = graph
        .as_ref()
        .is_some_and(|g| g.repositories.iter().any(|s| s.repository_id == repo));
    if code.is_none() && !in_graph {
        return Err(format!("unknown repository {repo}"));
    }
    let mut out = Map::new();
    out.insert("contract".into(), "portfolio-impact-query-v1".into());
    out.insert("repository_id".into(), repo.into());
    let mut unknown_paths: BTreeSet<&str> = paths.iter().copied().collect();
    let mut complete = true;
    let mut unknown_repositories = BTreeSet::new();

    if let Some(doc) = code {
        doc.verify().map_err(|e| e.to_string())?;
        let layer = code_layer(
            doc,
            &paths,
            depth,
            cur.get(repo).map(String::as_str),
            &mut unknown_paths,
        );
        complete &= layer.complete;
        out.insert("code".into(), layer.json);
    }
    if let Some(doc) = graph.as_ref().filter(|_| in_graph) {
        let cur: BTreeMap<_, _> = cur
            .iter()
            .filter(|(r, _)| allow(r))
            .map(|(r, c)| (r.clone(), c.clone()))
            .collect();
        let layer = package_layer(doc, repo, &paths, &cur, &mut unknown_paths)?;
        complete &= layer.complete;
        unknown_repositories.extend(layer.unknown);
        out.insert("packages".into(), layer.json);
    }
    // A layer that is not configured for this repository is named, and the answer is never complete without it.
    let missing: Vec<&str> = [("code", code.is_some()), ("packages", in_graph)]
        .into_iter()
        .filter(|(_, present)| !present)
        .map(|(name, _)| name)
        .collect();
    out.insert("missing_layers".into(), json!(missing));
    out.insert("unmatched_paths".into(), json!(unknown_paths));
    out.insert("unknown_repositories".into(), json!(unknown_repositories));
    out.insert(
        "complete".into(),
        (complete
            && missing.is_empty()
            && unknown_repositories.is_empty()
            && unknown_paths.is_empty())
        .into(),
    );
    Ok(Json::Object(out))
}

struct Layer {
    json: Json,
    complete: bool,
    unknown: BTreeSet<String>,
}

fn freshness_of(commit: &str, current: Option<&str>) -> (Freshness, Option<String>) {
    match current {
        None => (Freshness::Unchecked, None),
        Some(c) if c == commit => (Freshness::Fresh, None),
        Some(c) => (Freshness::Stale, Some(c.into())),
    }
}

/// Symbols defined in the changed files and their transitive callers, breadth first, shortest chain.
fn code_layer(
    doc: &CodeGraphDoc,
    paths: &[&str],
    depth: usize,
    current: Option<&str>,
    unmatched: &mut BTreeSet<&str>,
) -> Layer {
    let changed: Vec<usize> = (0..doc.symbols.len())
        .filter(|&i| {
            let s = &doc.symbols[i];
            paths.contains(&s.file.as_str()) && !matches!(s.kind, DefKind::Module | DefKind::Impl)
        })
        .collect();
    for f in doc.files.iter().map(|f| f.path.as_str()) {
        unmatched.remove(f);
    }
    let mut callers: BTreeMap<usize, Vec<&code_graph::Edge>> = BTreeMap::new();
    for e in &doc.edges {
        if doc.symbols[e.from as usize].kind != DefKind::Module {
            callers.entry(e.to as usize).or_default().push(e);
        }
    }
    let mut seen: BTreeSet<usize> = changed.iter().copied().collect();
    let mut queue: VecDeque<(usize, usize)> = changed.iter().map(|&i| (i, 0)).collect();
    let mut affected = Vec::new();
    while let Some((at, hops)) = queue.pop_front() {
        if hops == depth {
            continue;
        }
        for e in callers.get(&at).into_iter().flatten() {
            let from = e.from as usize;
            if seen.insert(from) {
                let s = &doc.symbols[from];
                affected.push(json!({"path": s.path, "kind": s.kind, "file": s.file, "line": s.line,
                    "hops": hops + 1, "via": doc.symbols[at].path, "reference": e.kind, "resolution": e.resolution}));
                queue.push_back((from, hops + 1));
            }
        }
    }
    let truncated = affected.len() > MAX_AFFECTED;
    affected.truncate(MAX_AFFECTED);
    // Same rules as `code_graph::query`: an unbound graph is never fresh, and a SCIP graph
    // (any provenance) never claims completeness.
    let unbound = matches!(&doc.provenance, Some(p) if p.state == ProvState::Unbound);
    let (freshness, now) = match unbound {
        true => (Freshness::Unchecked, None),
        false => freshness_of(&doc.commit, current),
    };
    let complete = freshness == Freshness::Fresh
        && doc.gaps.is_empty()
        && !truncated
        && doc.provenance.is_none();
    Layer {
        json: json!({
            "commit": doc.commit, "freshness": freshness, "current": now, "graph_digest": doc.digest,
            "changed_symbols": changed.iter().map(|&i| &doc.symbols[i].path).collect::<Vec<_>>(),
            "affected": affected, "truncated": truncated, "gaps": doc.gaps, "depth": depth, "provenance": doc.provenance,
            "note": "edges are inferred from names; macro expansion and trait dispatch are not followed",
        }),
        complete,
        unknown: BTreeSet::new(),
    }
}

/// Packages whose directory holds a changed file, and everything that depends on them.
fn package_layer<'a>(
    doc: &GraphDoc,
    repo: &str,
    paths: &[&'a str],
    current: &BTreeMap<String, String>,
    unmatched: &mut BTreeSet<&'a str>,
) -> Result<Layer, String> {
    let nodes: Vec<&impact_graph::NodeRec> = doc
        .nodes
        .iter()
        .filter(|n| n.repository_id == repo)
        .collect();
    let mut changed = BTreeSet::new();
    for p in paths {
        let best = nodes
            .iter()
            .filter(|n| under(p, manifest_dir(&n.path)))
            .max_by_key(|n| manifest_dir(&n.path).len());
        if let Some(n) = best {
            changed.insert(n.package.clone());
            unmatched.remove(p);
        }
    }
    let graph: Graph = doc.graph().map_err(|e| e.to_string())?;
    let (mut reached, mut unknown) = (BTreeMap::new(), BTreeSet::new());
    for package in &changed {
        let start = NodeId {
            repository_id: repo.into(),
            package: package.clone(),
        };
        let impact = graph.impact(&start, current).map_err(|e| e.0.package)?;
        unknown.extend(impact.unknown_repositories);
        for r in impact.reached {
            let key = (r.node.repository_id.clone(), r.node.package.clone());
            let entry = reached.entry(key).or_insert((r.certain, package.clone()));
            if r.certain && !entry.0 {
                // The cause must support the certainty: a certain chain replaces an inferred one.
                *entry = (true, package.clone());
            }
        }
    }
    let built_from: Vec<Json> = doc
        .repositories
        .iter()
        .map(|s| {
            let (fresh, now) = freshness_of(&s.commit, current.get(&s.repository_id).map(String::as_str));
            json!({"repository_id": s.repository_id, "commit": s.commit, "complete": s.complete, "freshness": fresh, "current": now})
        })
        .collect();
    unknown.extend(
        doc.repositories
            .iter()
            .filter(|s| !s.complete || current.get(&s.repository_id) != Some(&s.commit))
            .map(|s| s.repository_id.clone()),
    );
    Ok(Layer {
        json: json!({
            "graph_digest": doc.digest, "built_from": built_from,
            "changed_packages": changed,
            "dependents": reached.into_iter().map(|((r, p), (certain, via))| json!({"repository_id": r, "package": p, "certain": certain, "because_of": via})).collect::<Vec<_>>(),
        }),
        complete: unknown.is_empty(),
        unknown,
    })
}
