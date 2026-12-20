//! #1718 slice 4: derived sets are a pure function of their inputs (DATA-OWNERSHIP §3.3).
//! Each set is built twice from a checked-in fixture with an injected clock; the bytes must match
//! each other and the golden file. Regenerate goldens with `REBUILD_BLESS=1 cargo test --test rebuild`.
use std::path::{Path, PathBuf};
use std::process::Command;

const NOW: &str = "2026-12-07T00:00:00Z";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rebuild-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn run(args: &[&str]) {
    let o = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Build twice into separate files and compare with the golden.
fn check(name: &str, build: impl Fn(&Path)) {
    let d = tmp(name);
    let (a, b) = (d.join("a.json"), d.join("b.json"));
    build(&a);
    build(&b);
    let (first, second) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    assert_eq!(first, second, "{name}: two builds from one input differ");
    let golden = root().join(format!("fixtures/rebuild/{name}.golden.json"));
    if std::env::var_os("REBUILD_BLESS").is_some() {
        std::fs::write(&golden, &first).unwrap();
    }
    let want = std::fs::read(&golden).expect("golden missing: run with REBUILD_BLESS=1");
    assert_eq!(first, want, "{name}: output drifted from the golden file");
}

#[test]
fn impact_graph_rebuilds_identically() {
    let bundle = root().join("fixtures/impact/bundle.json");
    check("impact-graph", |out| {
        run(&["impact-build", s(&bundle), s(out), "--now", NOW]);
    });
}

#[test]
fn code_graph_rebuilds_identically() {
    let bundle = root().join("fixtures/code/bundle.json");
    check("code-graph", |out| {
        run(&["code-graph-build", s(&bundle), s(out), "--now", NOW]);
    });
}

#[test]
fn code_bundle_rebuilds_identically() {
    let src = root().join("fixtures/code/mini");
    check("code-bundle", |out| {
        run(&["code-bundle", s(&src), "mini", "c1", s(out)]);
    });
}
