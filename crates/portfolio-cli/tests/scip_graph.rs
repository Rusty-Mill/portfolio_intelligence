//! #1743: `scip-graph-build` and `scip-bundle-digest` end to end (offline, hand-built index).
use portfolio_domain::scip::wire::{bytes, int, packed};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PKG: &str = "rust-analyzer cargo x 0.1.0 ";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("scip-graph-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args(args)
        .output()
        .unwrap()
}
fn p(path: &Path) -> &str {
    path.to_str().unwrap()
}
fn occ(sym: &str, roles: u64, range: &[u64], enc: Option<&[u64]>) -> Vec<u8> {
    let mut o = [packed(1, range), bytes(2, sym.as_bytes()), int(3, roles)].concat();
    enc.iter().for_each(|e| o.extend(packed(7, e)));
    o
}
fn doc(path: &str, occs: &[Vec<u8>]) -> Vec<u8> {
    let mut d = bytes(1, path.as_bytes());
    occs.iter().for_each(|o| d.extend(bytes(2, o)));
    d
}
fn fixture(d: &Path) -> (PathBuf, PathBuf) {
    let bundle = json!({"contract": "portfolio-source-bundle-v1", "repository_id": "1", "commit": "c1",
        "files": [{"path": "crates/x/src/a.rs", "text": "fn a() { b(); }\n"},
                  {"path": "crates/x/src/b.rs", "text": "fn b() {}\n"}]});
    let a = doc(
        "crates\\x\\src\\a.rs",
        &[
            occ(&format!("{PKG}a/a()."), 1, &[0, 3, 4], Some(&[0, 0, 0, 15])),
            occ(&format!("{PKG}b/b()."), 0, &[0, 9, 10], None),
        ],
    );
    let b = doc(
        "crates/x/src/b.rs",
        &[occ(
            &format!("{PKG}b/b()."),
            1,
            &[0, 3, 4],
            Some(&[0, 0, 0, 10]),
        )],
    );
    let meta = bytes(
        2,
        &[bytes(1, b"rust-analyzer"), bytes(2, b"1.99.1")].concat(),
    );
    let index = [bytes(1, &meta), bytes(2, &a), bytes(2, &b)].concat();
    let (bp, ip) = (d.join("bundle.json"), d.join("index.scip"));
    std::fs::write(&bp, bundle.to_string()).unwrap();
    std::fs::write(&ip, index).unwrap();
    (bp, ip)
}
fn record(d: &Path, bundle: &Path, index: &Path, digest_override: Option<&str>) -> PathBuf {
    let digest: Value =
        serde_json::from_slice(&run(&["scip-bundle-digest", p(bundle)]).stdout).unwrap();
    let rec = json!({"contract": "portfolio-scip-provenance-v1", "repository_id": "1", "commit": "c1",
        "index_sha256": format!("{:x}", Sha256::digest(std::fs::read(index).unwrap())),
        "bundle_digest": digest_override.unwrap_or(digest["bundle_digest"].as_str().unwrap()),
        "tool": {"name": "rust-analyzer", "version": "1.99.1"}, "produced_by": "op", "produced_at": "2026-12-20T00:00:00Z"});
    let path = d.join("record.json");
    std::fs::write(&path, rec.to_string()).unwrap();
    path
}

#[test]
fn an_attested_build_is_exit_2_never_complete_and_callers_answers_fresh() {
    let d = tmp("ok");
    let (bundle, index) = fixture(&d);
    let rec = record(&d, &bundle, &index, None);
    let graph = d.join("graph.json");
    let r = run(&[
        "scip-graph-build",
        p(&bundle),
        p(&index),
        p(&graph),
        "--provenance",
        p(&rec),
        "--now",
        "2026-12-20T00:00:00Z",
    ]);
    assert_eq!(
        r.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let report: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(
        (report["provenance"].as_str(), report["edges"].as_u64()),
        (Some("attested"), Some(1))
    );
    let a = run(&["callers", p(&graph), "b::b", "--current", "c1"]);
    assert_eq!(a.status.code(), Some(2));
    let ans: Value = serde_json::from_slice(&a.stdout).unwrap();
    assert_eq!(
        (ans["freshness"].as_str(), ans["complete"].as_bool()),
        (Some("fresh"), Some(false))
    );
    assert_eq!(ans["provenance"]["state"], "attested");
    assert_eq!(ans["matches"][0]["related"][0]["resolution"], "indexed");
}

#[test]
fn a_mismatch_refuses_with_exit_1_and_writes_nothing_or_keeps_the_old_file() {
    let d = tmp("bad");
    let (bundle, index) = fixture(&d);
    let rec = record(&d, &bundle, &index, Some("UNCOMPUTED"));
    let graph = d.join("graph.json");
    std::fs::write(&graph, "keep").unwrap();
    let r = run(&[
        "scip-graph-build",
        p(&bundle),
        p(&index),
        p(&graph),
        "--provenance",
        p(&rec),
    ]);
    assert_eq!(r.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&r.stderr).contains("bundle_digest"));
    assert_eq!(std::fs::read_to_string(&graph).unwrap(), "keep");
}

#[test]
fn unbound_needs_the_flag_and_is_exit_2_never_complete() {
    let d = tmp("unbound");
    let (bundle, index) = fixture(&d);
    let graph = d.join("graph.json");
    let none = run(&["scip-graph-build", p(&bundle), p(&index), p(&graph)]);
    assert_eq!(none.status.code(), Some(1));
    assert!(!graph.exists());
    let r = run(&[
        "scip-graph-build",
        p(&bundle),
        p(&index),
        p(&graph),
        "--allow-unbound",
    ]);
    assert_eq!(r.status.code(), Some(2));
    let a = run(&["callers", p(&graph), "b::b", "--current", "c1"]);
    assert_eq!(a.status.code(), Some(2));
    let ans: Value = serde_json::from_slice(&a.stdout).unwrap();
    assert_eq!(
        (ans["freshness"].as_str(), ans["complete"].as_bool()),
        (Some("unchecked"), Some(false))
    );
    let both = run(&[
        "scip-graph-build",
        p(&bundle),
        p(&index),
        p(&graph),
        "--allow-unbound",
        "--provenance",
        p(&bundle),
    ]);
    assert_eq!(both.status.code(), Some(1));
}

#[test]
fn the_output_may_not_overwrite_an_input() {
    let d = tmp("alias");
    let (bundle, index) = fixture(&d);
    let rec = record(&d, &bundle, &index, None);
    for victim in [&bundle, &index, &rec] {
        let before = std::fs::read(victim).unwrap();
        let r = run(&[
            "scip-graph-build",
            p(&bundle),
            p(&index),
            p(victim),
            "--provenance",
            p(&rec),
        ]);
        assert_eq!(r.status.code(), Some(1));
        assert_eq!(std::fs::read(victim).unwrap(), before);
    }
}
