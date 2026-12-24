//! #1743: the graph from a hand-built SCIP index, and the fail-closed provenance boundary
//! (`docs/SCIP-READER-DESIGN.md` sections 3a, 4 and 5). Every fixture is built in the test, no external tool.
use portfolio_app::code_graph::{
    query, CodeGraphDoc, Direction, ProvState, Resolution, SourceBundle, SourceFile, Tool,
};
use portfolio_app::impact_graph::Freshness;
use portfolio_app::scip_graph::{
    build, bundle_digest, Binding, Record, ScipGraphError, RECORD_CONTRACT,
};
use portfolio_domain::scip::wire::{bytes, int, packed};
use sha2::{Digest, Sha256};

const AT: &str = "2026-12-20T00:00:00Z";
const PKG: &str = "rust-analyzer cargo x 0.1.0 ";
const A: &str = "crates/x/src/a.rs";
const B: &str = "crates/x/src/b.rs";

fn bundle(commit: &str, a: &str, b: &str) -> SourceBundle {
    let file = |path: &str, text: &str| SourceFile {
        path: path.into(),
        text: text.into(),
    };
    SourceBundle {
        contract: "portfolio-source-bundle-v1".into(),
        repository_id: "1".into(),
        commit: commit.into(),
        files: vec![file(A, a), file(B, b)],
        skipped: Vec::new(),
    }
}
/// C1: `a::a` calls `b::b`. C2 moves `b::b` down two lines but leaves `a.rs` identical.
fn b1() -> SourceBundle {
    bundle("c1", "fn a() { b(); }\n", "fn b() {}\n")
}
fn b2() -> SourceBundle {
    bundle("c2", "fn a() { b(); }\n", "\n\nfn b() {}\n")
}

fn occ(sym: &str, roles: u64, range: &[u64], enc: Option<&[u64]>) -> Vec<u8> {
    let mut o = [packed(1, range), bytes(2, sym.as_bytes()), int(3, roles)].concat();
    if let Some(e) = enc {
        o.extend(packed(7, e));
    }
    o
}
fn doc(path: &str, text: Option<&str>, occs: &[Vec<u8>]) -> Vec<u8> {
    let mut d = bytes(1, path.as_bytes());
    occs.iter().for_each(|o| d.extend(bytes(2, o)));
    if let Some(t) = text {
        d.extend(bytes(5, t.as_bytes()));
    }
    d
}
fn index(tool: &str, docs: &[Vec<u8>]) -> Vec<u8> {
    let meta = bytes(
        2,
        &[bytes(1, tool.as_bytes()), bytes(2, b"1.99.1")].concat(),
    );
    let mut i = bytes(1, &meta);
    docs.iter().for_each(|d| i.extend(bytes(2, d)));
    i
}
fn sym(d: &str) -> String {
    format!("{PKG}{d}")
}
/// The index built for C1; `a.rs` text is omitted, as rust-analyzer does.
fn i1() -> Vec<u8> {
    let a = doc(
        "crates\\x\\src\\a.rs",
        None,
        &[
            occ(&sym("a/a()."), 1, &[0, 3, 4], Some(&[0, 0, 0, 15])),
            occ(&sym("b/b()."), 0, &[0, 9, 10], None),
            occ("local 7", 0, &[0, 9, 10], None),
        ],
    );
    let b = doc(
        B,
        None,
        &[occ(&sym("b/b()."), 1, &[0, 3, 4], Some(&[0, 0, 0, 10]))],
    );
    index("rust-analyzer", &[a, b])
}
fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn record(commit: &str, index: &[u8], bundle: &SourceBundle) -> Record {
    Record {
        contract: RECORD_CONTRACT.into(),
        repository_id: bundle.repository_id.clone(),
        commit: commit.into(),
        index_sha256: sha(index),
        bundle_digest: bundle_digest(bundle),
        tool: Tool {
            name: "rust-analyzer".into(),
            version: "1.99.1".into(),
        },
        produced_by: "operator".into(),
        produced_at: AT.into(),
    }
}
fn built(b: &SourceBundle, i: &[u8], r: &Record) -> Result<CodeGraphDoc, ScipGraphError> {
    build(b, i, &Binding::Record(r), AT)
}
fn edges(d: &CodeGraphDoc) -> Vec<(String, String, Resolution, RefKindStr)> {
    d.edges
        .iter()
        .map(|e| {
            let n = |i: u32| d.symbols[i as usize].path.clone();
            (n(e.from), n(e.to), e.resolution, format!("{:?}", e.kind))
        })
        .collect()
}
type RefKindStr = String;

#[test]
fn case1_a_matching_record_attests_and_the_answer_is_fresh_but_never_complete() {
    let (b, i) = (b1(), i1());
    let d = built(&b, &i, &record("c1", &i, &b)).unwrap();
    assert_eq!(d.provenance.as_ref().unwrap().state, ProvState::Attested);
    assert_eq!(d.analyzer, "scip-reader/1");
    assert_eq!(
        edges(&d),
        vec![(
            "x::a::a".into(),
            "x::b::b".into(),
            Resolution::Indexed,
            "Call".into()
        )]
    );
    assert!(d.gaps.is_empty());
    d.verify().unwrap();
    let a = query(&d, "b::b", Direction::Callers, Some("c1")).unwrap();
    // Binding the bytes and the bundle says which index this is, not that it covered everything.
    assert_eq!((a.freshness, a.complete), (Freshness::Fresh, false));
    assert_eq!(a.provenance.unwrap().state, ProvState::Attested);
    assert_eq!(a.matches[0].related[0].path, "x::a::a");
}

#[test]
fn case2_the_old_index_with_the_new_bundle_is_refused_though_every_path_matches() {
    let (old, new, i) = (b1(), b2(), i1());
    let r = record("c1", &i, &old);
    assert_eq!(built(&new, &i, &r), Err(ScipGraphError::Mismatch("commit")));
    // The same commit string on changed files: only the whole-bundle digest catches it.
    let sneaky = bundle("c1", "fn a() { b(); }\n", "\n\nfn b() {}\n");
    assert_eq!(
        built(&sneaky, &i, &r),
        Err(ScipGraphError::Mismatch("bundle_digest"))
    );
}

#[test]
fn case3_a_record_forged_to_match_the_new_bundle_passes_and_says_only_attested() {
    let (b, i) = (b2(), i1());
    let d = built(&b, &i, &record("c2", &i, &b)).unwrap();
    // The residual forgery case of design section 3a: the label is `attested`, never `verified`.
    assert_eq!(d.provenance.as_ref().unwrap().state, ProvState::Attested);
    assert_eq!(d.commit, "c2");
}

#[test]
fn case4_6_any_other_binding_mismatch_refuses() {
    let (b, i) = (b1(), i1());
    let ok = record("c1", &i, &b);
    let with = |f: &dyn Fn(&mut Record)| {
        let mut r = ok.clone();
        f(&mut r);
        built(&b, &i, &r)
    };
    let m = |w| Err(ScipGraphError::Mismatch(w));
    assert_eq!(with(&|r| r.index_sha256 = sha(b"other")), m("index_sha256"));
    assert_eq!(with(&|r| r.commit = "c0".into()), m("commit"));
    assert_eq!(with(&|r| r.repository_id = "2".into()), m("repository_id"));
    assert_eq!(
        with(&|r| r.bundle_digest = "UNCOMPUTED".into()),
        m("bundle_digest")
    );
    assert_eq!(with(&|r| r.contract = "x".into()), m("contract"));
    assert_eq!(with(&|r| r.tool.name = "other".into()), m("tool name"));
    assert_eq!(
        with(&|r| r.tool.version = "1.93.0".into()),
        m("tool version")
    );
    assert_eq!(with(&|r| r.tool.version = String::new()), m("tool version"));
    assert_eq!(with(&|r| r.tool.version = "1.9".into()), m("tool version"));
    // A real index names its version in full; the record may give it in full or as its first word.
    let full = "1.99.1 (58cf8f9c 2026-10-13)";
    let meta = bytes(
        2,
        &[bytes(1, b"rust-analyzer"), bytes(2, full.as_bytes())].concat(),
    );
    let long = bytes(1, &meta);
    let attest = |v: &str| {
        let mut r = record("c1", &long, &b);
        r.tool.version = v.into();
        build(&b, &long, &Binding::Record(&r), AT)
    };
    assert!(attest(full).is_ok(), "exact full version");
    assert!(attest("1.99.1").is_ok(), "leading word");
    assert_eq!(attest("1.99.1 (other)"), m("tool version"));
    // An edited index no longer matches the record that names its bytes.
    let mut edited = i.clone();
    edited.extend(int(99, 1));
    assert_eq!(built(&b, &edited, &ok), m("index_sha256"));
    assert!(serde_json::from_str::<Record>(
        &serde_json::to_string(&ok)
            .unwrap()
            .replace("}", ",\"x\":1}")
    )
    .is_err());
}

#[test]
fn case5_unbound_is_written_but_never_fresh_or_complete() {
    let (b, i) = (b1(), i1());
    let d = build(&b, &i, &Binding::Unbound, AT).unwrap();
    assert_eq!(d.provenance.as_ref().unwrap().state, ProvState::Unbound);
    assert_eq!(d.edges.len(), 1);
    let a = query(&d, "b::b", Direction::Callers, Some("c1")).unwrap();
    assert_eq!((a.freshness, a.complete), (Freshness::Unchecked, false));
    assert_eq!(a.provenance.unwrap().state, ProvState::Unbound);
}

#[test]
fn a_foreign_indexer_is_refused_even_unbound() {
    let (b, i) = (b1(), index("other-tool", &[]));
    assert_eq!(
        build(&b, &i, &Binding::Unbound, AT),
        Err(ScipGraphError::Tool("other-tool".into()))
    );
}

#[test]
fn bad_indexes_are_refused() {
    let b = b1();
    let r = |i: &[u8]| build(&b, i, &Binding::Unbound, AT);
    assert!(matches!(r(&i1()[..20]), Err(ScipGraphError::Scip(_))));
    assert!(matches!(
        r(&index("rust-analyzer", &[doc("../a.rs", None, &[])])),
        Err(ScipGraphError::Scip(_))
    ));
    assert!(matches!(
        r(&index(
            "rust-analyzer",
            &[doc(A, None, &[occ("s", 0, &[3, 5, 4], None)])]
        )),
        Err(ScipGraphError::Scip(_))
    ));
    let mut dup = b1();
    dup.files.push(dup.files[0].clone());
    assert!(matches!(
        build(&dup, &i1(), &Binding::Unbound, AT),
        Err(ScipGraphError::Bundle(_))
    ));
}

#[test]
fn gaps_mark_a_partial_or_disagreeing_index_and_make_it_not_complete() {
    let (b, i0) = (b1(), i1());
    // A bundle file with no document, and a document that is not in the bundle.
    let only_a = index(
        "rust-analyzer",
        &[doc(A, None, &[]), doc("crates/x/src/z.rs", None, &[])],
    );
    let d = built(&b, &only_a, &record("c1", &only_a, &b)).unwrap();
    let what: Vec<_> = d
        .gaps
        .iter()
        .map(|g| (g.path.as_str(), g.what.as_str()))
        .collect();
    assert!(what
        .iter()
        .any(|(p, w)| *p == B && w.contains("no document")));
    assert!(what
        .iter()
        .any(|(p, w)| *p == "crates/x/src/z.rs" && w.contains("not a file of the bundle")));
    assert!(
        !query(&d, "x::a", Direction::Callers, Some("c1"))
            .unwrap()
            .complete
    );
    // Text present and different: a gap, never proof of binding.
    let diff = index(
        "rust-analyzer",
        &[doc(A, Some("fn other() {}\n"), &[]), doc(B, None, &[])],
    );
    let d = built(&b, &diff, &record("c1", &diff, &b)).unwrap();
    assert!(d.gaps.iter().any(|g| g.what.contains("text differs")));
    // Equal text adds nothing.
    let same = index(
        "rust-analyzer",
        &[doc(A, Some("fn a() { b(); }\n"), &[]), doc(B, None, &[])],
    );
    assert!(built(&b, &same, &record("c1", &same, &b))
        .unwrap()
        .gaps
        .is_empty());
    // A definition whose symbol cannot be mapped is a gap, not a guess.
    let odd = index(
        "rust-analyzer",
        &[
            doc(A, None, &[occ(&sym("a/f"), 1, &[0, 3, 4], None)]),
            doc(B, None, &[]),
        ],
    );
    let d = built(&b, &odd, &record("c1", &odd, &b)).unwrap();
    assert!(d
        .gaps
        .iter()
        .any(|g| g.what.contains("could not be mapped") && g.line == 1));
    drop(i0);
}

#[test]
fn without_an_enclosing_range_the_caller_is_the_file_module_and_is_marked() {
    let b = b1();
    let a = doc(
        A,
        None,
        &[
            occ(&sym("a/a()."), 1, &[0, 3, 4], None),
            occ(&sym("b/b()."), 0, &[0, 9, 10], None),
        ],
    );
    let bb = doc(B, None, &[occ(&sym("b/b()."), 1, &[0, 3, 4], None)]);
    let i = index("rust-analyzer", &[a, bb]);
    let d = built(&b, &i, &record("c1", &i, &b)).unwrap();
    assert_eq!(
        edges(&d),
        vec![(
            "x::a".into(),
            "x::b::b".into(),
            Resolution::IndexedModule,
            "Call".into()
        )]
    );
}

#[test]
fn the_innermost_enclosing_definition_is_the_caller_and_imports_are_uses() {
    let text = "mod m { fn outer() { fn inner() { b(); } } }\n";
    let b = bundle("c1", text, "fn b() {}\n");
    let a = doc(
        A,
        None,
        &[
            occ(&sym("a/outer()."), 1, &[0, 11, 16], Some(&[0, 8, 0, 42])),
            occ(&sym("a/inner()."), 1, &[0, 24, 29], Some(&[0, 21, 0, 40])),
            occ(&sym("b/b()."), 0, &[0, 33, 34], None),
            occ(&sym("b/b()."), 2, &[0, 1, 2], None),
        ],
    );
    let bb = doc(
        B,
        None,
        &[occ(&sym("b/b()."), 1, &[0, 3, 4], Some(&[0, 0, 0, 10]))],
    );
    let i = index("rust-analyzer", &[a, bb]);
    let d = built(&b, &i, &record("c1", &i, &b)).unwrap();
    let e = edges(&d);
    assert!(e.contains(&(
        "x::a::inner".into(),
        "x::b::b".into(),
        Resolution::Indexed,
        "Call".into()
    )));
    assert!(e.contains(&(
        "x::a".into(),
        "x::b::b".into(),
        Resolution::IndexedModule,
        "Use".into()
    )));
    assert_eq!(e.len(), 2);
}

#[test]
fn symbols_defined_in_several_documents_get_an_edge_to_each() {
    let b = b1();
    let shared = sym("crate/");
    let a = doc(
        A,
        None,
        &[
            occ(&shared, 1, &[0, 0, 1], None),
            occ(&shared, 0, &[0, 5, 6], None),
        ],
    );
    let bb = doc(B, None, &[occ(&shared, 1, &[0, 0, 1], None)]);
    let i = index("rust-analyzer", &[a, bb]);
    let d = build(&b, &i, &Binding::Unbound, AT).unwrap();
    assert_eq!(
        d.edges
            .iter()
            .filter(|e| d.symbols[e.to as usize].path == "x")
            .count(),
        2
    );
}

#[test]
fn a_rebuild_is_identical_and_the_digest_covers_the_provenance() {
    let (b, i) = (b1(), i1());
    let r = record("c1", &i, &b);
    let (x, y) = (built(&b, &i, &r).unwrap(), built(&b, &i, &r).unwrap());
    assert_eq!(x, y);
    let mut other = r.clone();
    other.produced_by = "someone else".into();
    assert_ne!(x.digest, built(&b, &i, &other).unwrap().digest);
    let mut edited = x.clone();
    edited.provenance.as_mut().unwrap().state = ProvState::Unbound;
    assert!(edited.verify().is_err());
    let scanner = portfolio_app::code_graph::build(&b, AT).unwrap();
    assert!(scanner.provenance.is_none());
    assert!(!serde_json::to_string(&scanner)
        .unwrap()
        .contains("provenance"));
}

#[test]
fn duplicate_symbol_expansion_is_bounded_by_an_edge_budget() {
    // N definitions of one symbol (a test file may repeat a symbol) times M references, all on distinct lines.
    const N: u64 = 1_001;
    let defs: String = (0..N).map(|_| "fn b() {}\n").collect();
    let calls: String = (0..N).map(|_| "fn a() { b(); }\n").collect();
    let b = bundle("c1", &calls, &defs);
    let target = sym("b/b().");
    let b_defs: Vec<_> = (0..N)
        .map(|l| occ(&target, 1, &[l, 3, 4], Some(&[l, 0, l, 10])))
        .collect();
    let a_refs: Vec<_> = (0..N)
        .flat_map(|l| {
            [
                occ(&sym("a/a()."), 1, &[l, 3, 4], Some(&[l, 0, l, 15])),
                occ(&target, 0, &[l, 9, 10], None),
            ]
        })
        .collect();
    let i = index(
        "rust-analyzer",
        &[doc(A, None, &a_refs), doc(B, None, &b_defs)],
    );
    assert_eq!(
        build(&b, &i, &Binding::Unbound, AT),
        Err(ScipGraphError::TooManyEdges)
    );
}

#[test]
fn repeated_identical_references_are_charged_to_the_same_budget() {
    // Identical references add no edges after the first, yet each still expands every target.
    const N: u64 = 1_001;
    let defs: String = (0..N).map(|_| "fn b() {}\n").collect();
    let b = bundle("c1", "fn a() { b(); }\n", &defs);
    let target = sym("b/b().");
    let b_defs: Vec<_> = (0..N)
        .map(|l| occ(&target, 1, &[l, 3, 4], Some(&[l, 0, l, 10])))
        .collect();
    let mut a_refs = vec![occ(&sym("a/a()."), 1, &[0, 3, 4], Some(&[0, 0, 0, 15]))];
    a_refs.extend((0..N).map(|_| occ(&target, 0, &[0, 9, 10], None)));
    let i = index(
        "rust-analyzer",
        &[doc(A, None, &a_refs), doc(B, None, &b_defs)],
    );
    assert_eq!(
        build(&b, &i, &Binding::Unbound, AT),
        Err(ScipGraphError::TooManyEdges)
    );
}
