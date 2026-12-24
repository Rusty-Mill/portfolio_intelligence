//! `impact-build` and `impact`: offline, token-free Layer 1 impact graph (#1719 slice 1, D138, D142).
use portfolio_app::depgraph::NodeId;
use portfolio_app::impact_graph::{build, query, Bundle, Direction, GraphDoc};
use portfolio_domain::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// Flags after the positional arguments: `--name value` pairs, each allowed once, from `allowed`.
fn flags<'a>(args: &'a [String], allowed: &[&str]) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut out = BTreeMap::new();
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        if !allowed.contains(&flag.as_str()) {
            return Err(format!("unknown flag {flag}").into());
        }
        let value = rest.next().ok_or("a flag needs a value")?;
        if out.insert(flag.as_str(), value.as_str()).is_some() {
            return Err(format!("{flag} given twice").into());
        }
    }
    Ok(out)
}

/// `impact-build BUNDLE_JSON GRAPH_JSON [--now RFC3339]`: rebuild the graph file from the bundle.
/// Returns the report and the bytes to write; `now` is injected by the caller (excluded from the digest).
pub fn build_command(args: &[String], now: String) -> Result<(Value, Vec<u8>)> {
    let opts = flags(&args[2..], &["--now"])?;
    let bundle: Bundle = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    let doc = build(&bundle, opts.get("--now").copied().unwrap_or(&now))?;
    let bytes = serde_json::to_vec_pretty(&doc)?;
    let incomplete: Vec<_> = doc
        .repositories
        .iter()
        .filter(|r| !r.complete)
        .map(|r| r.repository_id.as_str())
        .collect();
    let report = json!({
        "schema_version": 1,
        "contract": doc.contract,
        "output": args[1],
        "digest": doc.digest,
        "repositories": doc.repositories.len(),
        "packages": doc.nodes.len(),
        "edges": doc.edges.len(),
        "incomplete_repositories": incomplete,
    });
    Ok((report, bytes))
}

/// `impact GRAPH_JSON REPOSITORY_ID PACKAGE [--current CURRENT_JSON] [--direction dependents|dependencies]`.
/// Read-only and offline. Returns the answer and whether it is complete (exit 0) or partial (exit 2).
pub fn query_command(args: &[String]) -> Result<(Value, bool)> {
    let opts = flags(&args[3..], &["--current", "--direction"])?;
    let direction = match opts.get("--direction").copied().unwrap_or("dependents") {
        "dependents" => Direction::Dependents,
        "dependencies" => Direction::Dependencies,
        other => return Err(format!("unknown direction {other}").into()),
    };
    let current: BTreeMap<String, String> = match opts.get("--current") {
        Some(file) => serde_json::from_slice(&std::fs::read(Path::new(file))?)?,
        None => BTreeMap::new(),
    };
    let doc: GraphDoc = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    let start = NodeId {
        repository_id: args[1].clone(),
        package: args[2].clone(),
    };
    let answer = query(&doc, &start, direction, &current)?;
    let complete = answer.complete;
    Ok((serde_json::to_value(answer)?, complete))
}

/// At most `limit` bytes of a file, so an enormous file cannot exhaust memory before the size check.
fn read_bounded(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// `code-bundle DIR REPOSITORY_ID COMMIT OUTPUT_JSON`: read the `*.rs` files of an operator's local
/// directory into a `portfolio-source-bundle-v1` file. No git, no network, nothing executed; symlinks,
/// hidden directories and `target` are skipped, and files that are too large or not UTF-8 are listed
/// as skipped (exit 2) rather than silently dropped.
pub fn code_bundle_command(
    args: &[String],
) -> Result<(Value, Vec<u8>, bool, Vec<std::path::PathBuf>)> {
    use portfolio_app::code_graph::{
        SkippedFile, SourceBundle, SourceFile, BUNDLE_CONTRACT, MAX_FILES, MAX_FILE_BYTES,
    };
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, std::path::PathBuf)>) -> Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            let kind = std::fs::symlink_metadata(&path)?.file_type();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if !name.starts_with('.') && name != "target" {
                    walk(root, &path, out)?;
                }
            } else if name.ends_with(".rs") {
                let rel = path
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, path));
            }
        }
        Ok(())
    }
    let root = Path::new(&args[0]);
    let mut found = Vec::new();
    walk(root, root, &mut found)?;
    let inputs: Vec<_> = found.iter().map(|(_, p)| p.clone()).collect();
    let (mut files, mut skipped) = (Vec::new(), Vec::new());
    for (rel, path) in found {
        match read_bounded(&path, MAX_FILE_BYTES + 1) {
            Ok(bytes) if bytes.len() <= MAX_FILE_BYTES => match String::from_utf8(bytes) {
                Ok(text) => files.push(SourceFile { path: rel, text }),
                Err(_) => skipped.push(json!({"path": rel, "why": "not UTF-8"})),
            },
            Ok(_) => skipped.push(json!({"path": rel, "why": "over the size bound"})),
            Err(e) => skipped.push(json!({"path": rel, "why": e.to_string()})),
        }
    }
    if files.len() > MAX_FILES {
        return Err(format!("{} files exceeds the bound of {MAX_FILES}", files.len()).into());
    }
    let report = json!({
        "schema_version": 1,
        "contract": BUNDLE_CONTRACT,
        "output": args[3],
        "files": files.len(),
        "skipped": skipped,
    });
    let bundle = SourceBundle {
        contract: BUNDLE_CONTRACT.into(),
        repository_id: args[1].clone(),
        commit: args[2].clone(),
        files,
        skipped: skipped
            .iter()
            .map(|s| SkippedFile {
                path: s["path"].as_str().unwrap_or_default().into(),
                why: s["why"].as_str().unwrap_or_default().into(),
            })
            .collect(),
    };
    Ok((
        report,
        serde_json::to_vec_pretty(&bundle)?,
        skipped.is_empty(),
        inputs,
    ))
}

/// `code-graph-build SOURCE_BUNDLE GRAPH_JSON [--now RFC3339]`.
pub fn code_graph_build_command(args: &[String], now: String) -> Result<(Value, Vec<u8>)> {
    use portfolio_app::code_graph::{build, SourceBundle};
    let opts = flags(&args[2..], &["--now"])?;
    let bundle: SourceBundle = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    let doc = build(&bundle, opts.get("--now").copied().unwrap_or(&now))?;
    let report = json!({
        "schema_version": 1,
        "contract": doc.contract,
        "output": args[1],
        "digest": doc.digest,
        "commit": doc.commit,
        "files": doc.files.len(),
        "symbols": doc.symbols.len(),
        "edges": doc.edges.len(),
        "gaps": doc.gaps.len(),
    });
    Ok((report, serde_json::to_vec_pretty(&doc)?))
}

/// `scip-graph-build SOURCE_BUNDLE SCIP_INDEX GRAPH_JSON (--provenance RECORD_JSON | --allow-unbound) [--now RFC3339]`
/// (#1743). Returns the report, the bytes to write, the input paths and whether the graph is `attested` with no gap.
/// A binding mismatch is an error and nothing is written; `--allow-unbound` writes unverified edges (never complete).
pub fn scip_graph_build_command(
    args: &[String],
    now: String,
) -> Result<(Value, Vec<u8>, bool, Vec<std::path::PathBuf>)> {
    use portfolio_app::code_graph::SourceBundle;
    use portfolio_app::scip_graph::{build, Binding, Record};
    let unbound = args.iter().any(|a| a == "--allow-unbound");
    let rest: Vec<String> = args[3..]
        .iter()
        .filter(|a| *a != "--allow-unbound")
        .cloned()
        .collect();
    let opts = flags(&rest, &["--provenance", "--now"])?;
    let mut inputs = vec![args[0].clone().into(), args[1].clone().into()];
    let record: Option<Record> = match (opts.get("--provenance"), unbound) {
        (Some(p), false) => {
            inputs.push((*p).into());
            Some(serde_json::from_slice(&std::fs::read(p)?)?)
        }
        (None, true) => None,
        _ => return Err("give exactly one of --provenance RECORD_JSON or --allow-unbound".into()),
    };
    let bundle: SourceBundle = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    let size = std::fs::metadata(&args[1])?.len();
    if size > portfolio_domain::scip::MAX_INDEX_BYTES as u64 {
        return Err("SCIP index over the size cap".into());
    }
    let index = std::fs::read(&args[1])?;
    let binding = record.as_ref().map_or(Binding::Unbound, Binding::Record);
    let doc = build(
        &bundle,
        &index,
        &binding,
        opts.get("--now").copied().unwrap_or(&now),
    )?;
    let state = doc.provenance.as_ref().map(|p| p.state);
    let report = json!({
        "schema_version": 1,
        "contract": doc.contract,
        "output": args[2],
        "digest": doc.digest,
        "commit": doc.commit,
        "provenance": state,
        "files": doc.files.len(),
        "symbols": doc.symbols.len(),
        "edges": doc.edges.len(),
        "gaps": doc.gaps.len(),
        "completeness": "not claimed: no coverage receipt for the index",
    });
    // A SCIP graph is never complete: bindings prove which bytes, not that the export covered everything.
    let complete = false;
    Ok((report, serde_json::to_vec_pretty(&doc)?, complete, inputs))
}

/// `scip-bundle-digest SOURCE_BUNDLE`: the `bundle_digest` an operator's provenance record must carry.
pub fn scip_bundle_digest_command(path: &str) -> Result<Value> {
    let bundle: portfolio_app::code_graph::SourceBundle =
        serde_json::from_slice(&std::fs::read(path)?)?;
    portfolio_app::code_graph::check_bundle(&bundle)?;
    Ok(json!({
        "schema_version": 1,
        "repository_id": bundle.repository_id,
        "commit": bundle.commit,
        "bundle_digest": portfolio_app::scip_graph::bundle_digest(&bundle),
    }))
}

/// `callers GRAPH_JSON SYMBOL [--current COMMIT] [--direction callers|callees]`.
pub fn callers_command(args: &[String]) -> Result<(Value, bool)> {
    use portfolio_app::code_graph::{query, CodeGraphDoc, Direction};
    let opts = flags(&args[2..], &["--current", "--direction"])?;
    let direction = match opts.get("--direction").copied().unwrap_or("callers") {
        "callers" => Direction::Callers,
        "callees" => Direction::Callees,
        other => return Err(format!("unknown direction {other}").into()),
    };
    let doc: CodeGraphDoc = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    let answer = query(&doc, &args[1], direction, opts.get("--current").copied())?;
    let complete = answer.complete;
    Ok((serde_json::to_value(answer)?, complete))
}

/// Load and verify the graph files a `portfolio-impact-config-v1` names. A missing, foreign or edited
/// file is an error without its path, so an agent never learns the operator's file layout.
pub fn load(config: &Path) -> Result<portfolio_app::impact_tools::Loaded> {
    use portfolio_app::code_graph::CodeGraphDoc;
    use portfolio_app::impact_tools::{Config, Loaded, CONFIG_CONTRACT};
    let cfg: Config = serde_json::from_slice(&std::fs::read(config)?)?;
    if cfg.contract != CONFIG_CONTRACT {
        return Err(format!("impact config must declare contract {CONFIG_CONTRACT}").into());
    }
    let dir = config.parent().unwrap_or(Path::new("."));
    let read = |p: &str| -> Result<Vec<u8>> {
        std::fs::read(dir.join(p)).map_err(|_| "a configured graph file could not be read".into())
    };
    let graph = match &cfg.graph {
        Some(p) => {
            let doc: GraphDoc = serde_json::from_slice(&read(p)?)?;
            doc.graph()?;
            Some(doc)
        }
        None => None,
    };
    let mut code = Vec::new();
    for p in &cfg.code_graphs {
        let doc: CodeGraphDoc = serde_json::from_slice(&read(p)?)?;
        doc.verify()?;
        code.push(doc);
    }
    Ok(Loaded { graph, code })
}
