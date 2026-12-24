//! Persisted, commit-stamped Layer 2 code graph for one repository (#1719 slice 2, D139, D149, D150).
//!
//! Scans operator-supplied Rust source with the std-only scanner in [`portfolio_domain::code`], links
//! references to definitions by name, and answers read-only callers and callees queries. Every edge is
//! inferred, never observed: it carries how it was resolved, and an answer names the commit it was
//! built from and whether that is the caller's current one (D10). Nothing is compiled or executed (D11).
use crate::impact_graph::{Freshness, LoadError};
use portfolio_domain::code::{scan, DefKind, FileScan, RefKind, ANALYZER};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const GRAPH_CONTRACT: &str = "portfolio-code-graph-v1";
pub const BUNDLE_CONTRACT: &str = "portfolio-source-bundle-v1";
pub const MAX_FILES: usize = 5_000;
pub const MAX_FILE_BYTES: usize = 262_144;

/// Operator-supplied input: one repository at one exact commit and the text of its Rust files.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBundle {
    pub contract: String,
    pub repository_id: String,
    pub commit: String,
    pub files: Vec<SourceFile>,
    /// Rust files the producer could not include (oversized, not UTF-8, unreadable). Each becomes a gap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedFile>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedFile {
    pub path: String,
    pub why: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFile {
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileRec {
    pub path: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Symbol {
    pub kind: DefKind,
    pub name: String,
    /// Crate, module, enclosing type or trait, then name, joined by `::`.
    pub path: String,
    pub file: String,
    pub line: u32,
}

/// How a reference was tied to a definition, strongest first. None is exact: they are name-based.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    /// The segment before the name matched (`Type::name`, or a `use` path).
    Qualified,
    /// A bare name defined in the same module.
    Scope,
    /// A bare name only: every definition of that name is a candidate.
    Name,
    /// Resolved by an external SCIP index (#1743), caller from the occurrence's enclosing range.
    Indexed,
    /// As `Indexed`, but the index gave no enclosing definition: the caller is the file's module.
    IndexedModule,
}

/// Whether an external index was bound to the bundle by an operator's provenance record (D1190).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvState {
    /// Record present and its index, bundle, repository and commit bindings all matched. Still the
    /// operator's claim, never proof that the indexer ran on that checkout.
    Attested,
    /// No record: edges are unverified and never fresh or complete.
    Unbound,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub state: ProvState,
    pub tool: Tool,
    /// SHA-256 of the exact index bytes, computed by PI.
    pub index_sha256: String,
    pub produced_by: Option<String>,
    pub produced_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    /// Indexes into `symbols`.
    pub from: u32,
    pub to: u32,
    pub kind: RefKind,
    pub resolution: Resolution,
    pub file: String,
    pub line: u32,
}

/// Something that could not be established. Never evidence of absence.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub path: String,
    pub line: u32,
    pub what: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CodeGraphDoc {
    pub contract: String,
    pub analyzer: String,
    pub built_at: String,
    pub digest: String,
    pub repository_id: String,
    pub commit: String,
    pub files: Vec<FileRec>,
    pub symbols: Vec<Symbol>,
    pub edges: Vec<Edge>,
    pub gaps: Vec<Gap>,
    /// Present only on graphs read from an external index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
}

fn digest(d: &CodeGraphDoc) -> String {
    let parts = (
        &d.repository_id,
        &d.commit,
        &d.files,
        &d.symbols,
        &d.edges,
        &d.gaps,
    );
    // A scanner graph keeps its original digest; provenance is covered when present.
    let bytes = match &d.provenance {
        None => serde_json::to_vec(&parts),
        Some(p) => serde_json::to_vec(&(parts, p)),
    };
    format!("{:x}", Sha256::digest(bytes.unwrap_or_default()))
}

/// Everything resolution needs to know about one symbol.
struct Info {
    krate: String,
    module: Vec<String>,
    segments: Vec<String>,
    kind: DefKind,
}

struct Item {
    symbol: Symbol,
    info: Info,
    file: usize,
    def: Option<usize>,
}

fn compatible(r: RefKind, d: DefKind, qualified: bool) -> bool {
    match r {
        RefKind::Method => d == DefKind::Method,
        RefKind::Macro => d == DefKind::Macro,
        RefKind::Call => {
            matches!(d, DefKind::Fn | DefKind::Struct) || (qualified && d == DefKind::Method)
        }
        RefKind::Use => d != DefKind::Impl,
    }
}

/// Strip leading `crate`, `self` and `super` words; true when any were stripped.
fn strip_roots(segments: &mut Vec<String>) -> bool {
    let n = segments
        .iter()
        .take_while(|s| matches!(s.as_str(), "crate" | "self" | "super"))
        .count();
    segments.drain(..n);
    n > 0
}

struct Index {
    items: Vec<Item>,
    by_name: BTreeMap<String, Vec<usize>>,
}

impl Index {
    fn resolve(
        &self,
        r: &portfolio_domain::code::RawRef,
        scan: &FileScan,
    ) -> Vec<(usize, Resolution)> {
        let mut segs = r.segments.clone();
        if segs[0] == "Self" {
            match &r.self_type {
                Some(t) => segs[0] = t.clone(),
                None => return Vec::new(),
            }
        } else if let Some(full) = scan
            .uses
            .get(&segs[0])
            // A receiver call (`x.read()`) is never a path through an import.
            .filter(|_| r.kind != RefKind::Method && !scan.conflicting_uses.contains(&segs[0]))
        {
            segs.splice(..1, full.iter().cloned());
        }
        let local = strip_roots(&mut segs);
        let Some(last) = segs.last() else {
            return Vec::new();
        };
        let qualified = segs.len() >= 2;
        let cands = self
            .by_name
            .get(last)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| {
                let it = &self.items[i];
                compatible(r.kind, it.info.kind, qualified)
                    && (!local || it.info.krate == scan.crate_name)
            });
        if qualified {
            let q = &segs[segs.len() - 2];
            return cands
                .filter(|&i| {
                    let p = &self.items[i].info.segments;
                    p.len() >= 2 && p[p.len() - 2] == *q
                })
                .map(|i| (i, Resolution::Qualified))
                .collect();
        }
        let all: Vec<usize> = cands.collect();
        let same: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&i| {
                let it = &self.items[i].info;
                it.krate == scan.crate_name && it.module == scan.module
            })
            .collect();
        if !same.is_empty() {
            return same.into_iter().map(|i| (i, Resolution::Scope)).collect();
        }
        // `use a::b::*` makes a bare name qualified by the glob's last segment.
        let globbed: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&i| {
                let p = &self.items[i].info.segments;
                p.len() >= 2
                    && scan
                        .globs
                        .iter()
                        .any(|g| g.last().is_some_and(|l| *l == p[p.len() - 2]))
            })
            .collect();
        if globbed.is_empty() {
            all.into_iter().map(|i| (i, Resolution::Name)).collect()
        } else {
            globbed
                .into_iter()
                .map(|i| (i, Resolution::Qualified))
                .collect()
        }
    }
}

/// Refuse a foreign contract, too many files, an unsafe path or a repeated path.
pub fn check_bundle(bundle: &SourceBundle) -> Result<(), LoadError> {
    if bundle.contract != BUNDLE_CONTRACT {
        return Err(LoadError::Contract(bundle.contract.clone()));
    }
    if bundle.files.len() > MAX_FILES {
        return Err(LoadError::TooManyFiles(bundle.files.len()));
    }
    let mut seen = BTreeSet::new();
    for f in &bundle.files {
        if portfolio_domain::cargo::join("", &f.path).as_deref() != Some(f.path.as_str()) {
            return Err(LoadError::UnsafePath(f.path.clone()));
        }
        if !seen.insert(f.path.as_str()) {
            return Err(LoadError::DuplicateFile(f.path.clone()));
        }
    }
    Ok(())
}

/// Rebuild the code graph from a source bundle. Deterministic apart from the injected `built_at`.
pub fn build(bundle: &SourceBundle, built_at: &str) -> Result<CodeGraphDoc, LoadError> {
    check_bundle(bundle)?;
    let mut files: Vec<&SourceFile> = bundle.files.iter().collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let (mut recs, mut gaps, mut scans) = (Vec::new(), Vec::new(), Vec::new());
    for f in files {
        recs.push(FileRec {
            path: f.path.clone(),
            sha256: format!("{:x}", Sha256::digest(f.text.as_bytes())),
        });
        if f.text.len() > MAX_FILE_BYTES {
            let what = "file over the size bound, not scanned".to_string();
            gaps.push(Gap {
                path: f.path.clone(),
                line: 0,
                what,
            });
            continue;
        }
        match scan(&f.path, &f.text) {
            Ok(s) => {
                for line in &s.unsupported {
                    gaps.push(Gap {
                        path: f.path.clone(),
                        line: *line,
                        what: "unsupported generic arguments (braced const or array type): calls here may be missed".into(),
                    });
                }
                scans.push((f.path.clone(), s));
            }
            Err(e) => gaps.push(Gap {
                path: f.path.clone(),
                line: e.line,
                what: e.what.to_string(),
            }),
        }
    }

    for k in &bundle.skipped {
        gaps.push(Gap {
            path: k.path.clone(),
            line: 0,
            what: format!("not scanned: {}", k.why),
        });
    }

    let mut items = Vec::new();
    for (fi, (path, s)) in scans.iter().enumerate() {
        let module_segments: Vec<String> = std::iter::once(s.crate_name.clone())
            .chain(s.module.iter().cloned())
            .collect();
        let mut push = |kind, name: &str, segments: Vec<String>, line, def| {
            items.push(Item {
                symbol: Symbol {
                    kind,
                    name: name.into(),
                    path: segments.join("::"),
                    file: path.clone(),
                    line,
                },
                info: Info {
                    krate: s.crate_name.clone(),
                    module: s.module.clone(),
                    segments,
                    kind,
                },
                file: fi,
                def,
            });
        };
        let module_name = module_segments.last().cloned().unwrap_or_default();
        push(
            DefKind::Module,
            &module_name,
            module_segments.clone(),
            1,
            None,
        );
        for (di, d) in s.defs.iter().enumerate() {
            let mut segments = module_segments.clone();
            segments.extend(d.scope.iter().cloned());
            segments.push(d.name.clone());
            push(d.kind, &d.name, segments, d.line, Some(di));
        }
    }
    items.sort_by(|a, b| {
        (&a.symbol.file, a.symbol.line, a.symbol.kind, &a.symbol.path).cmp(&(
            &b.symbol.file,
            b.symbol.line,
            b.symbol.kind,
            &b.symbol.path,
        ))
    });
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut slot: BTreeMap<(usize, Option<usize>), usize> = BTreeMap::new();
    for (i, it) in items.iter().enumerate() {
        by_name.entry(it.symbol.name.clone()).or_default().push(i);
        slot.insert((it.file, it.def), i);
    }
    let index = Index { items, by_name };

    let mut edges = BTreeSet::new();
    for (fi, (path, s)) in scans.iter().enumerate() {
        for r in &s.refs {
            let Some(&from) = slot.get(&(fi, r.owner)) else {
                continue;
            };
            for (to, resolution) in index.resolve(r, s) {
                edges.insert(Edge {
                    from: from as u32,
                    to: to as u32,
                    kind: r.kind,
                    resolution,
                    file: path.clone(),
                    line: r.line,
                });
            }
        }
    }
    gaps.sort();
    let mut doc = CodeGraphDoc {
        contract: GRAPH_CONTRACT.into(),
        analyzer: ANALYZER.into(),
        built_at: built_at.into(),
        digest: String::new(),
        repository_id: bundle.repository_id.clone(),
        commit: bundle.commit.clone(),
        files: recs,
        symbols: index.items.into_iter().map(|i| i.symbol).collect(),
        edges: edges.into_iter().collect(),
        gaps,
        provenance: None,
    };
    doc.digest = digest(&doc);
    Ok(doc)
}

impl CodeGraphDoc {
    /// The digest this document should carry: over everything but the build time and itself.
    pub fn compute_digest(&self) -> String {
        digest(self)
    }

    /// Check contract, digest and index bounds. A foreign version, an edited file or a dangling
    /// index is refused, never trusted (D21).
    pub fn verify(&self) -> Result<(), LoadError> {
        if self.contract != GRAPH_CONTRACT {
            return Err(LoadError::Contract(self.contract.clone()));
        }
        if self.digest != digest(self) {
            return Err(LoadError::Digest);
        }
        let n = self.symbols.len() as u32;
        if self.edges.iter().any(|e| e.from >= n || e.to >= n) {
            return Err(LoadError::Corrupt);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    /// Who calls or uses the symbol.
    Callers,
    /// What the symbol calls or uses.
    Callees,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SymbolRef {
    pub path: String,
    pub kind: DefKind,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Related {
    pub path: String,
    pub kind: DefKind,
    pub reference: RefKind,
    pub resolution: Resolution,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Match {
    pub symbol: SymbolRef,
    pub related: Vec<Related>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Answer {
    pub contract: &'static str,
    pub graph_digest: String,
    pub built_at: String,
    pub repository_id: String,
    /// The commit the graph was built from.
    pub commit: String,
    pub freshness: Freshness,
    /// The caller's current commit, present only when it differs from `commit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub matches: Vec<Match>,
    pub gaps: Vec<Gap>,
    /// Set when the edges came from an external index; `unbound` is never fresh or complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    /// True only when the graph is fresh and no gap is known. Edges stay inferred either way.
    pub complete: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub enum QueryError {
    Load(LoadError),
    UnknownSymbol(String),
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(e) => e.fmt(f),
            Self::UnknownSymbol(s) => write!(f, "unknown symbol {s}"),
        }
    }
}
impl std::error::Error for QueryError {}

/// Answer who calls or uses `symbol` (or what it calls or uses). `symbol` is a `::` path matched against
/// the end of each symbol path, so `Graph::build` and `depgraph::Graph::build` both work; every match is
/// answered. An unknown symbol is an error, never an empty answer.
pub fn query(
    doc: &CodeGraphDoc,
    symbol: &str,
    direction: Direction,
    current: Option<&str>,
) -> Result<Answer, QueryError> {
    doc.verify().map_err(QueryError::Load)?;
    let want: Vec<&str> = symbol.split("::").collect();
    let matched: Vec<usize> = (0..doc.symbols.len())
        .filter(|&i| {
            let s = &doc.symbols[i];
            let have: Vec<&str> = s.path.split("::").collect();
            s.kind != DefKind::Impl && have.ends_with(&want)
        })
        .collect();
    if matched.is_empty() {
        return Err(QueryError::UnknownSymbol(symbol.into()));
    }
    let sym_ref = |i: u32| {
        let s = &doc.symbols[i as usize];
        SymbolRef {
            path: s.path.clone(),
            kind: s.kind,
            file: s.file.clone(),
            line: s.line,
        }
    };
    let matches = matched
        .iter()
        .map(|&m| {
            let mut related: Vec<Related> = doc
                .edges
                .iter()
                .filter_map(|e| {
                    let (here, other) = match direction {
                        Direction::Callers => (e.to, e.from),
                        Direction::Callees => (e.from, e.to),
                    };
                    (here as usize == m).then(|| {
                        let o = sym_ref(other);
                        Related {
                            path: o.path,
                            kind: o.kind,
                            reference: e.kind,
                            resolution: e.resolution,
                            file: e.file.clone(),
                            line: e.line,
                        }
                    })
                })
                .collect();
            related.sort();
            Match {
                symbol: sym_ref(m as u32),
                related,
            }
        })
        .collect();
    let unbound = matches!(&doc.provenance, Some(p) if p.state == ProvState::Unbound);
    let freshness = match current {
        None => Freshness::Unchecked,
        Some(_) if unbound => Freshness::Unchecked,
        Some(c) if c == doc.commit => Freshness::Fresh,
        Some(_) => Freshness::Stale,
    };
    Ok(Answer {
        contract: "portfolio-impact-query-v1",
        graph_digest: doc.digest.clone(),
        built_at: doc.built_at.clone(),
        repository_id: doc.repository_id.clone(),
        commit: doc.commit.clone(),
        freshness,
        current: current.filter(|c| *c != doc.commit).map(String::from),
        matches,
        gaps: doc.gaps.clone(),
        provenance: doc.provenance.clone(),
        // A SCIP graph carries provenance and never claims completeness: binding the bytes and the
        // bundle is not evidence of coverage (the export can succeed with warnings the index omits).
        complete: freshness == Freshness::Fresh && doc.gaps.is_empty() && doc.provenance.is_none(),
    })
}
