//! Code graph from an external SCIP index, bound to a source bundle by a provenance record
//! (#1743, D1127, D1190, D1205; design: `docs/SCIP-READER-DESIGN.md` section 3a, spike: `docs/SCIP-SPIKE-RESULT.md`).
//!
//! The index is untrusted evidence produced outside PI (D10, D11). It carries no repository or commit, so
//! a record signed off by the operator binds its exact bytes and the whole bundle to a repository and
//! commit. Any binding mismatch refuses and writes nothing; no record is `unbound` and never fresh or
//! complete. The result is a `portfolio-code-graph-v1` document with `indexed` edges (additive, D1205).
use crate::code_graph::{
    check_bundle, CodeGraphDoc, Edge, FileRec, Gap, ProvState, Provenance, Resolution,
    SourceBundle, Symbol, Tool, GRAPH_CONTRACT, MAX_FILE_BYTES,
};
use crate::impact_graph::LoadError;
use portfolio_domain::code::{module_path, DefKind, RefKind};
use portfolio_domain::scip::{self, Range, ScipError, ROLE_DEFINITION, ROLE_IMPORT};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const RECORD_CONTRACT: &str = "portfolio-scip-provenance-v1";
pub const ANALYZER: &str = "scip-reader/1";
/// Indexers PI will read, by the name the index and the record both carry (D1190).
pub const ALLOWED_TOOLS: &[&str] = &["rust-analyzer"];

/// The operator's statement that this index belongs to this bundle. Unknown fields are refused.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub contract: String,
    pub repository_id: String,
    pub commit: String,
    pub index_sha256: String,
    pub bundle_digest: String,
    pub tool: Tool,
    pub produced_by: String,
    pub produced_at: String,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ScipGraphError {
    Bundle(LoadError),
    Scip(ScipError),
    /// The indexer is not on the allow-list.
    Tool(String),
    /// A provenance binding did not match; nothing is written.
    Mismatch(&'static str),
}

impl std::fmt::Display for ScipGraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bundle(e) => e.fmt(f),
            Self::Scip(e) => e.fmt(f),
            Self::Tool(t) => write!(
                f,
                "indexer {t:?} is not on the allow-list {ALLOWED_TOOLS:?}"
            ),
            Self::Mismatch(w) => write!(f, "provenance record does not match: {w}"),
        }
    }
}
impl std::error::Error for ScipGraphError {}

fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

/// SHA-256 over the bundle's repository ID, commit and the sorted `(path, sha256(text))` of every file.
/// A change to any file changes it; skipped files are not part of it.
pub fn bundle_digest(bundle: &SourceBundle) -> String {
    let mut files: Vec<FileRec> = bundle
        .files
        .iter()
        .map(|f| FileRec {
            path: f.path.clone(),
            sha256: sha(f.text.as_bytes()),
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let parts = (&bundle.repository_id, &bundle.commit, &files);
    sha(&serde_json::to_vec(&parts).unwrap_or_default())
}

enum Suffix {
    Namespace,
    Type,
    Term,
    Method,
    Macro,
    Other,
}

/// Split SCIP descriptors (`board_file/impl#[Self][Trait]cards().`) into name and suffix.
fn descriptors(d: &str) -> Option<Vec<(String, Suffix)>> {
    let c: Vec<char> = d.chars().collect();
    let (mut i, mut out) = (0, Vec::new());
    let until = |from: usize, open: char, close: char| -> Option<usize> {
        let mut depth = 0;
        for (k, &ch) in c.iter().enumerate().skip(from) {
            depth += i32::from(ch == open) - i32::from(ch == close);
            if depth == 0 {
                return Some(k);
            }
        }
        None
    };
    while i < c.len() {
        if c[i] == '[' || c[i] == '(' {
            let close = if c[i] == '[' { ']' } else { ')' };
            let end = until(i, c[i], close)?;
            out.push((c[i + 1..end].iter().collect(), Suffix::Other));
            i = end + 1;
            continue;
        }
        let start = i;
        if c[i] == '`' {
            i += 1 + c[i + 1..].iter().position(|&x| x == '`')?;
            i += 1;
        } else {
            while i < c.len() && (c[i].is_alphanumeric() || "_+-$".contains(c[i])) {
                i += 1;
            }
        }
        let name: String = c[start..i].iter().filter(|&&x| x != '`').collect();
        let suffix = match *c.get(i)? {
            '/' => Suffix::Namespace,
            '#' => Suffix::Type,
            '.' => Suffix::Term,
            '!' => Suffix::Macro,
            ':' => Suffix::Other,
            '(' => {
                i = until(i, '(', ')')?;
                if c.get(i + 1) != Some(&'.') {
                    return None;
                }
                i += 1;
                Suffix::Method
            }
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        i += 1;
        out.push((name, suffix));
    }
    Some(out)
}

enum Mapped {
    Def(Vec<String>, DefKind),
    /// A parameter, type parameter or field: not a graph symbol, not a gap.
    Skip,
    Unmapped,
}

/// Best-effort `crate::mod::Type::name` from a SCIP symbol string; what it cannot map is a gap, not a guess.
fn map_symbol(sym: &str) -> Mapped {
    let parts: Vec<&str> = sym.splitn(5, ' ').collect();
    let [_, _, pkg, _, desc] = parts[..] else {
        return Mapped::Unmapped;
    };
    let Some(ds) = descriptors(desc) else {
        return Mapped::Unmapped;
    };
    let mut segs = vec![pkg.replace('-', "_")];
    let (mut kind, mut in_type) = (DefKind::Module, false);
    let mut it = ds.into_iter().peekable();
    while let Some((name, suffix)) = it.next() {
        match suffix {
            Suffix::Namespace => {
                if name != "crate" {
                    segs.push(name);
                }
                kind = DefKind::Module;
            }
            Suffix::Type if name == "impl" => {
                // `impl#[SelfType][Trait]`: the first bracket is the type the impl is for.
                let mut params = Vec::new();
                while let Some((p, Suffix::Other)) = it.peek() {
                    params.push(p.clone());
                    it.next();
                }
                let Some(first) = params.into_iter().next() else {
                    return Mapped::Unmapped;
                };
                segs.push(first);
                (kind, in_type) = (DefKind::Impl, true);
            }
            Suffix::Type => {
                segs.push(name);
                (kind, in_type) = (DefKind::Type, true);
            }
            Suffix::Term if !in_type => {
                segs.push(name);
                kind = DefKind::Const;
            }
            Suffix::Method => {
                segs.push(name);
                kind = if in_type {
                    DefKind::Method
                } else {
                    DefKind::Fn
                };
            }
            Suffix::Macro => {
                segs.push(name);
                kind = DefKind::Macro;
            }
            Suffix::Term | Suffix::Other => return Mapped::Skip,
        }
    }
    Mapped::Def(segs, kind)
}

struct Item {
    symbol: Symbol,
    scip: Option<String>,
    enclosing: Option<Range>,
}

fn gap(path: &str, line: u32, what: impl Into<String>) -> Gap {
    Gap {
        path: path.into(),
        line,
        what: what.into(),
    }
}

/// How the index is bound: a record the operator wrote, or nothing (`unbound`).
pub enum Binding<'a> {
    Record(&'a Record),
    Unbound,
}

fn provenance(
    bundle: &SourceBundle,
    idx: &scip::Index,
    bytes: &[u8],
    binding: &Binding,
) -> Result<Provenance, ScipGraphError> {
    if !ALLOWED_TOOLS.contains(&idx.tool_name.as_str()) {
        return Err(ScipGraphError::Tool(idx.tool_name.clone()));
    }
    let index_sha256 = sha(bytes);
    let Binding::Record(r) = binding else {
        let tool = Tool {
            name: idx.tool_name.clone(),
            version: idx.tool_version.clone(),
        };
        return Ok(Provenance {
            state: ProvState::Unbound,
            tool,
            index_sha256,
            produced_by: None,
            produced_at: None,
        });
    };
    let checks = [
        (r.contract == RECORD_CONTRACT, "contract"),
        (r.repository_id == bundle.repository_id, "repository_id"),
        (r.commit == bundle.commit, "commit"),
        (r.index_sha256 == index_sha256, "index_sha256"),
        (r.bundle_digest == bundle_digest(bundle), "bundle_digest"),
        (r.tool.name == idx.tool_name, "tool name"),
    ];
    if let Some((_, what)) = checks.iter().find(|(ok, _)| !ok) {
        return Err(ScipGraphError::Mismatch(what));
    }
    Ok(Provenance {
        state: ProvState::Attested,
        tool: r.tool.clone(),
        index_sha256,
        produced_by: Some(r.produced_by.clone()),
        produced_at: Some(r.produced_at.clone()),
    })
}

fn ref_kind(kind: DefKind, roles: u32) -> RefKind {
    match kind {
        _ if roles & ROLE_IMPORT != 0 => RefKind::Use,
        DefKind::Macro => RefKind::Macro,
        DefKind::Method => RefKind::Method,
        DefKind::Fn => RefKind::Call,
        _ => RefKind::Use,
    }
}

/// Build the graph from a bundle, an index and its binding. Deterministic apart from `built_at`.
pub fn build(
    bundle: &SourceBundle,
    index_bytes: &[u8],
    binding: &Binding,
    built_at: &str,
) -> Result<CodeGraphDoc, ScipGraphError> {
    check_bundle(bundle).map_err(ScipGraphError::Bundle)?;
    let idx = scip::decode(index_bytes).map_err(ScipGraphError::Scip)?;
    let prov = provenance(bundle, &idx, index_bytes, binding)?;

    let mut files: Vec<_> = bundle.files.iter().collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let (mut recs, mut gaps, mut items) = (Vec::new(), Vec::new(), Vec::new());
    let mut module_of: BTreeMap<&str, usize> = BTreeMap::new();
    for f in &files {
        recs.push(FileRec {
            path: f.path.clone(),
            sha256: sha(f.text.as_bytes()),
        });
        let (krate, module) = module_path(&f.path);
        let segs: Vec<String> = std::iter::once(krate).chain(module).collect();
        module_of.insert(&f.path, items.len());
        items.push(Item {
            symbol: Symbol {
                kind: DefKind::Module,
                name: segs.last().cloned().unwrap_or_default(),
                path: segs.join("::"),
                file: f.path.clone(),
                line: 1,
            },
            scip: None,
            enclosing: None,
        });
        if f.text.len() > MAX_FILE_BYTES {
            gaps.push(gap(
                &f.path,
                0,
                "file over the size bound, text not compared with the index",
            ));
        }
    }
    for k in &bundle.skipped {
        gaps.push(gap(&k.path, 0, format!("not scanned: {}", k.why)));
    }
    let texts: BTreeMap<&str, &str> = files
        .iter()
        .map(|f| (f.path.as_str(), f.text.as_str()))
        .collect();
    let indexed: BTreeSet<&str> = idx.documents.iter().map(|d| d.path.as_str()).collect();
    for f in &files {
        if !indexed.contains(f.path.as_str()) {
            gaps.push(gap(
                &f.path,
                0,
                "no document for this file in the index (stale or partial index)",
            ));
        }
    }

    // Definitions first, so every occurrence can be resolved whichever file it is in.
    let mut seen = BTreeSet::new();
    let mut docs = Vec::new();
    for d in &idx.documents {
        let Some(&text) = texts.get(d.path.as_str()) else {
            gaps.push(gap(
                &d.path,
                0,
                "index document is not a file of the bundle, ignored",
            ));
            continue;
        };
        if d.text.as_deref().is_some_and(|t| t != text) {
            gaps.push(gap(&d.path, 0, "index text differs from the bundle's text"));
        }
        docs.push(d);
        for o in d
            .occurrences
            .iter()
            .filter(|o| o.roles & ROLE_DEFINITION != 0)
        {
            if o.symbol.starts_with("local ") {
                continue;
            }
            let line = o.range.start.0 + 1;
            if !seen.insert((o.symbol.as_str(), d.path.as_str(), line)) {
                continue;
            }
            match map_symbol(&o.symbol) {
                Mapped::Skip => {}
                Mapped::Unmapped => {
                    gaps.push(gap(&d.path, line, "SCIP symbol could not be mapped"))
                }
                Mapped::Def(segs, kind) => {
                    let path = segs.join("::");
                    // The index also defines the file's own module: bind it to the record
                    // already made for the file instead of listing that module twice.
                    let own = &mut items[module_of[d.path.as_str()]];
                    if own.scip.is_none()
                        && (kind, line) == (DefKind::Module, 1)
                        && own.symbol.path == path
                    {
                        own.scip = Some(o.symbol.clone());
                        own.enclosing = o.enclosing;
                        continue;
                    }
                    items.push(Item {
                        symbol: Symbol {
                            kind,
                            name: segs.last().cloned().unwrap_or_default(),
                            path,
                            file: d.path.clone(),
                            line,
                        },
                        scip: Some(o.symbol.clone()),
                        enclosing: o.enclosing,
                    });
                }
            }
        }
    }

    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&items[a].symbol, &items[b].symbol);
        (&x.file, x.line, x.kind, &x.path).cmp(&(&y.file, y.line, y.kind, &y.path))
    });
    let mut pos = vec![0u32; items.len()];
    order
        .iter()
        .enumerate()
        .for_each(|(p, &old)| pos[old] = p as u32);
    let mut by_scip: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, it) in items.iter().enumerate() {
        if let Some(s) = &it.scip {
            by_scip.entry(s).or_default().push(i);
        }
    }

    let mut edges = BTreeSet::new();
    for d in docs {
        let module = module_of[d.path.as_str()];
        let owners: Vec<usize> = (0..items.len())
            .filter(|&i| items[i].symbol.file == d.path && items[i].enclosing.is_some())
            .collect();
        for o in d
            .occurrences
            .iter()
            .filter(|o| o.roles & ROLE_DEFINITION == 0)
        {
            let Some(targets) = by_scip.get(o.symbol.as_str()) else {
                continue;
            };
            let inner = owners
                .iter()
                .filter(|&&i| {
                    items[i]
                        .enclosing
                        .is_some_and(|r| r.contains(o.range.start))
                })
                .max_by_key(|&&i| items[i].enclosing.map(|r| r.start));
            let (from, resolution) = match inner {
                Some(&i) => (i, Resolution::Indexed),
                None => (module, Resolution::IndexedModule),
            };
            // A symbol defined in several files (a crate root shared with its tests, a helper
            // each test file repeats) resolves to the copy in the referring file when there
            // is one; only a reference from a file with no copy keeps an edge to each.
            let local: Vec<usize> = targets
                .iter()
                .copied()
                .filter(|&t| items[t].symbol.file == d.path)
                .collect();
            let targets = if local.is_empty() { targets } else { &local };
            for &to in targets {
                edges.insert(Edge {
                    from: pos[from],
                    to: pos[to],
                    kind: ref_kind(items[to].symbol.kind, o.roles),
                    resolution,
                    file: d.path.clone(),
                    line: o.range.start.0 + 1,
                });
            }
        }
    }
    gaps.sort();
    let mut slots: Vec<Option<Item>> = items.into_iter().map(Some).collect();
    let symbols = order
        .iter()
        .filter_map(|&i| slots[i].take())
        .map(|i| i.symbol)
        .collect();
    let mut doc = CodeGraphDoc {
        contract: GRAPH_CONTRACT.into(),
        analyzer: ANALYZER.into(),
        built_at: built_at.into(),
        digest: String::new(),
        repository_id: bundle.repository_id.clone(),
        commit: bundle.commit.clone(),
        files: recs,
        symbols,
        edges: edges.into_iter().collect(),
        gaps,
        provenance: Some(prov),
    };
    doc.digest = doc.compute_digest();
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_rust_analyzer_symbols() {
        let m = |s: &str| match map_symbol(s) {
            Mapped::Def(p, k) => Some((p.join("::"), k)),
            _ => None,
        };
        let ra = "rust-analyzer cargo portfolio-adapters 0.1.0 ";
        assert_eq!(
            m(&format!(
                "{ra}board_file/impl#[FileBoard][BoardRead]cards()."
            )),
            Some((
                "portfolio_adapters::board_file::FileBoard::cards".into(),
                DefKind::Method
            ))
        );
        assert_eq!(
            m(&format!("{ra}board_file/build().")),
            Some(("portfolio_adapters::board_file::build".into(), DefKind::Fn))
        );
        assert_eq!(
            m(&format!("{ra}registry/new_times!")),
            Some((
                "portfolio_adapters::registry::new_times".into(),
                DefKind::Macro
            ))
        );
        assert_eq!(
            m(&format!("{ra}crate/")),
            Some(("portfolio_adapters".into(), DefKind::Module))
        );
        assert_eq!(
            m(&format!("{ra}board_file/Board#")),
            Some((
                "portfolio_adapters::board_file::Board".into(),
                DefKind::Type
            ))
        );
        assert_eq!(
            m(&format!("{ra}x/MAX.")),
            Some(("portfolio_adapters::x::MAX".into(), DefKind::Const))
        );
        assert_eq!(
            m(&format!("{ra}x/impl#[Board]")),
            Some(("portfolio_adapters::x::Board".into(), DefKind::Impl))
        );
        // A field, a type parameter and a local are not graph symbols; a malformed one is a gap.
        assert!(matches!(
            map_symbol(&format!("{ra}x/Board#field.")),
            Mapped::Skip
        ));
        assert!(matches!(
            map_symbol(&format!("{ra}x/f().[T]")),
            Mapped::Skip
        ));
        assert!(matches!(map_symbol(&format!("{ra}x/f")), Mapped::Unmapped));
        assert!(matches!(
            map_symbol("rust-analyzer cargo p 1 x/impl#"),
            Mapped::Unmapped
        ));
        assert!(matches!(map_symbol("not a symbol"), Mapped::Unmapped));
    }
}
