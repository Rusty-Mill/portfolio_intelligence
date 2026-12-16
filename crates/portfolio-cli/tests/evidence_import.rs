//! `evidence-import` feeds the local evidence store that `evidence-read` lists (U6, D100, D101).
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Output};

const EXPORT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/v1/examples/ledger-evidence-export.json"
);

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args(args)
        .output()
        .unwrap()
}
fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pi-evimp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn out(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn import_then_read_round_trips_and_repeats_add_nothing() {
    let d = dir("ok");
    let (db, policy) = (d.join("e.sqlite"), d.join("p.json"));
    std::fs::write(
        &policy,
        r#"{"contract":"portfolio-read-policy-v2","sources":[],"evidence_scopes":["evidence-1"]}"#,
    )
    .unwrap();
    let (db, policy) = (db.to_str().unwrap(), policy.to_str().unwrap());
    let first = cli(&["evidence-import", db, "bind", "evidence-1", EXPORT]);
    assert!(first.status.success());
    let n = out(&first)["inserted"].as_u64().unwrap();
    assert!(n > 0);
    let again = out(&cli(&["evidence-import", db, "bind", "evidence-1", EXPORT]));
    assert_eq!(again["inserted"], 0);
    assert_eq!(again["unchanged"], n);
    let read = out(&cli(&["evidence-read", db, policy, "bind"]));
    assert_eq!(
        read["scopes"][0]["refs"].as_array().unwrap().len() as u64,
        n
    );
    let other = out(&cli(&["evidence-read", db, policy, "other"]));
    assert_eq!(other["scopes"], json!([]));
}

#[test]
fn refusals_exit_1_and_store_nothing() {
    let d = dir("bad");
    let db = d.join("e.sqlite");
    let db = db.to_str().unwrap();
    let old = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/ledger/export.json"
    );
    let bad = d.join("bad.json");
    std::fs::write(&bad, "{}").unwrap();
    for (scope, file) in [
        ("other-scope", EXPORT),
        ("evidence-1", old),
        ("evidence-1", bad.to_str().unwrap()),
        ("evidence-1", "/nonexistent"),
    ] {
        let o = cli(&["evidence-import", db, "bind", scope, file]);
        assert_eq!(o.status.code(), Some(1), "{scope} {file}");
        assert!(o.stdout.is_empty());
    }
    assert_eq!(
        cli(&["evidence-import", db, "", "evidence-1", EXPORT])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn a_changed_ref_is_refused_whole() {
    let d = dir("chg");
    let db = d.join("e.sqlite");
    let db = db.to_str().unwrap();
    assert!(cli(&["evidence-import", db, "bind", "evidence-1", EXPORT])
        .status
        .success());
    let mut v: Value = serde_json::from_slice(&std::fs::read(EXPORT).unwrap()).unwrap();
    v["evidence"][0]["recorded_at"] = json!("2030-01-01T00:00:00Z");
    v["evidence"].as_array_mut().unwrap().push(json!({"id":"new-ref","occurred_at":null,"recorded_at":null,"sha256":null,"access_scope":null}));
    let f = d.join("changed.json");
    std::fs::write(&f, v.to_string()).unwrap();
    let o = cli(&[
        "evidence-import",
        db,
        "bind",
        "evidence-1",
        f.to_str().unwrap(),
    ]);
    assert_eq!(o.status.code(), Some(1));
    let again = out(&cli(&["evidence-import", db, "bind", "evidence-1", EXPORT]));
    assert_eq!(again["inserted"], 0, "the new ref was rolled back");
}
