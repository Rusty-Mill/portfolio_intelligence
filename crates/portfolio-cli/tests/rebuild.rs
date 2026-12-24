//! #1718 slice 4: derived sets are a pure function of their inputs (DATA-OWNERSHIP §3.3).
//! Each set is built twice from a checked-in fixture with an injected clock; the bytes must match
//! each other and the golden file. Each build is a separate process, so a map-order dependence
//! (Rust's hash seeds differ per process) fails here; no derived path reads the wall clock. Regenerate goldens with `REBUILD_BLESS=1 cargo test --test rebuild`.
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
/// Run the CLI and write its stdout to `out`.
fn run_to(args: &[&str], out: &Path) {
    let o = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    std::fs::write(out, o.stdout).unwrap();
}
fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Blessing rewrites the goldens, so it needs the exact value `1` and is refused under CI.
fn blessing() -> bool {
    let on = std::env::var("REBUILD_BLESS").is_ok_and(|v| v == "1");
    assert!(
        !(on && std::env::var_os("CI").is_some()),
        "REBUILD_BLESS is refused when CI is set"
    );
    on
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
    if blessing() {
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

#[test]
fn continuity_rebuilds_identically() {
    for n in ["dormant", "conflict", "unavailable", "links"] {
        let input = root().join(format!("fixtures/continuity/{n}.input.json"));
        check(&format!("continuity-{n}"), |out| {
            run_to(&["resume", s(&input)], out)
        });
    }
}

#[test]
fn priorities_report_rebuilds_identically() {
    let input = root().join("fixtures/rebuild/priorities.input.json");
    check("priorities", |out| {
        run_to(&["priorities-report", s(&input)], out)
    });
}

/// A registry database from the checked-in example envelope, and the policy that grants all of it.
fn registry(dir: &Path) -> (PathBuf, PathBuf, String) {
    use portfolio_adapters::registry::RegistrySqliteStore;
    use portfolio_app::registry::{NoAuthority, RegistryAccess};
    use portfolio_app::registry_store::RegistryStore;
    use portfolio_domain::registry::{Envelope, SourceRef};
    struct Open;
    impl RegistryAccess for Open {
        fn can_read(&self, _: &SourceRef) -> bool {
            true
        }
    }
    let mut e: Envelope =
        serde_json::from_slice(&std::fs::read(root().join("contracts/v2/example.json")).unwrap())
            .unwrap();
    e.illustrative = false;
    let db = dir.join("registry.sqlite");
    RegistrySqliteStore::open(&db)
        .unwrap()
        .publish(&serde_json::to_vec(&e).unwrap(), &Open, &NoAuthority)
        .unwrap();
    let policy = dir.join("policy.json");
    let sources: Vec<_> = e.evidence.iter().map(|x| &x.source).collect();
    std::fs::write(&policy, serde_json::to_vec(&sources).unwrap()).unwrap();
    (db, policy, e.registry_id)
}

#[test]
fn registry_projections_rebuild_identically() {
    let dir = tmp("registry-src");
    let (db, policy, id) = registry(&dir);
    let requests = [
        ("entities", r#"{"type":"entities","kind":null}"#),
        (
            "relationships",
            r#"{"type":"relationships","subject":null,"predicate":null}"#,
        ),
    ];
    for (name, query) in requests {
        let req = dir.join(format!("{name}.request.json"));
        let body = format!(
            r#"{{"contract":"portfolio-registry-query-v1","knowledge":"2026-11-10T00:00:00Z","effective":"2026-11-10T00:00:00Z","stale_before":null,"limit":100,"cursor":null,"query":{query}}}"#
        );
        std::fs::write(&req, body).unwrap();
        check(&format!("registry-{name}"), |out| {
            run_to(&["registry-query", s(&db), &id, s(&req), s(&policy)], out)
        });
    }
}

#[test]
fn workbench_bundle_rebuilds_identically() {
    let dir = tmp("workbench-src");
    let (db, policy, id) = registry(&dir);
    std::fs::copy(
        root().join("fixtures/rebuild/priorities.input.json"),
        dir.join("pri.json"),
    )
    .unwrap();
    let manifest = dir.join("manifest.json");
    let entries = serde_json::json!([{"id": "pri", "label": "Priorities", "kind": "priorities", "path": "pri.json"}]);
    let body =
        serde_json::json!({"contract": "portfolio-workbench-sources-v1", "sources": entries});
    std::fs::write(&manifest, serde_json::to_vec(&body).unwrap()).unwrap();
    check("workbench-bundle", |out| {
        let page = dir.join("page.html");
        let o = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
            .args([
                "workbench",
                s(&db),
                &id,
                s(&policy),
                s(&page),
                "2026-11-12T00:00:00Z",
                "2026-11-12T00:00:00Z",
                "2026-11-01T00:00:00Z",
                s(&manifest),
            ])
            .output()
            .unwrap();
        // Exit 2 is a partial page (the example registry is incomplete), which is also deterministic.
        assert!(
            matches!(o.status.code(), Some(0 | 2)),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        let html = std::fs::read_to_string(&page).unwrap();
        let open = "<script id=\"data\" type=\"application/json\">";
        let start = html.find(open).unwrap() + open.len();
        let end = html[start..].find("</script>").unwrap() + start;
        std::fs::write(out, &html[start..end]).unwrap();
    });
}
