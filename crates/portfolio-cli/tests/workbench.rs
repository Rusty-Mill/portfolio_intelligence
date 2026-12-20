use portfolio_adapters::registry::RegistrySqliteStore;
use portfolio_app::publication::{map, repository_entity_id, Input};
use portfolio_app::registry::{NoAuthority, RegistryAccess};
use portfolio_app::registry_store::RegistryStore;
use portfolio_app::sync::SyncRecord;
use portfolio_domain::content::{extract, ContentFile};
use portfolio_domain::registry::SourceRef;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

const DOC: &str = "## Capabilities\n- `gw`: Routes HTTP requests\n";
struct Open;
impl RegistryAccess for Open {
    fn can_read(&self, _: &SourceRef) -> bool {
        true
    }
}
fn record(id: u64) -> SyncRecord {
    let raw = format!(
        r#"{{"id":{id},"name":"r{id}","owner":{{"login":"o"}},"private":true,"archived":false,"fork":false}}"#
    );
    SyncRecord {
        id,
        content_sha256: format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&serde_json::from_str::<Value>(&raw).unwrap()).unwrap()
            )
        ),
        raw_json: raw,
        response_sha256: "r".into(),
        response_url: "https://api.github.com/x".into(),
        retrieved_at: "2026-11-10T10:00:00Z".into(),
    }
}

fn publish(dir: &std::path::Path, complete: bool) -> (std::path::PathBuf, Vec<SourceRef>) {
    let records: Vec<_> = [1, 2].map(record).into();
    let candidates: Vec<_> = [1u64, 2]
        .iter()
        .flat_map(|&i| {
            extract(&ContentFile {
                repository_id: repository_entity_id(i),
                path: format!("docs/r{i}.md"),
                commit: "c1".into(),
                blob_id: format!("b{i}"),
                text: DOC.into(),
            })
            .0
        })
        .collect();
    let env = map(
        None,
        &Input {
            registry_id: "reg",
            scope_id: "scope",
            records: &records,
            sync_complete: complete,
            candidates: &candidates,
            gaps: &[],
            retrieved_at: "2026-11-10T10:00:00Z",
            recorded_at: "2026-11-11T10:00:00Z",
        },
    )
    .unwrap()
    .envelope;
    let db = dir.join(format!("r{complete}.sqlite"));
    RegistrySqliteStore::open(&db)
        .unwrap()
        .publish(&serde_json::to_vec(&env).unwrap(), &Open, &NoAuthority)
        .unwrap();
    (db, env.evidence.iter().map(|e| e.source.clone()).collect())
}
fn build(
    dir: &std::path::Path,
    db: &std::path::Path,
    sources: &[SourceRef],
    name: &str,
) -> (std::process::Output, String) {
    build_with(dir, db, sources, name, None)
}
fn build_with(
    dir: &std::path::Path,
    db: &std::path::Path,
    sources: &[SourceRef],
    name: &str,
    manifest: Option<&std::path::Path>,
) -> (std::process::Output, String) {
    build_at(dir, db, sources, name, manifest, "2026-11-12T00:00:00Z")
}
/// Like `build_with` at a chosen knowledge cutoff.
fn build_at(
    dir: &std::path::Path,
    db: &std::path::Path,
    sources: &[SourceRef],
    name: &str,
    manifest: Option<&std::path::Path>,
    cutoff: &str,
) -> (std::process::Output, String) {
    build_policy_at(
        dir,
        db,
        &serde_json::to_string(sources).unwrap(),
        name,
        manifest,
        cutoff,
    )
}
/// Like `build_with` but the POLICY_JSON text is given, so a v2 policy can carry scope lists.
fn build_policy(
    dir: &std::path::Path,
    db: &std::path::Path,
    policy_text: &str,
    name: &str,
    manifest: Option<&std::path::Path>,
) -> (std::process::Output, String) {
    build_policy_at(dir, db, policy_text, name, manifest, "2026-11-12T00:00:00Z")
}
fn build_policy_at(
    dir: &std::path::Path,
    db: &std::path::Path,
    policy_text: &str,
    name: &str,
    manifest: Option<&std::path::Path>,
    cutoff: &str,
) -> (std::process::Output, String) {
    let policy = dir.join(format!("{name}.policy.json"));
    std::fs::write(&policy, policy_text).unwrap();
    let out = dir.join(format!("{name}.html"));
    let mut args: Vec<&std::ffi::OsStr> = vec![
        "workbench".as_ref(),
        db.as_os_str(),
        "reg".as_ref(),
        policy.as_os_str(),
        out.as_os_str(),
        cutoff.as_ref(),
        "2026-11-12T00:00:00Z".as_ref(),
        "2026-11-01T00:00:00Z".as_ref(),
    ];
    args.extend(manifest.map(|m| m.as_os_str()));
    let o = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args(args)
        .output()
        .unwrap();
    let page = std::fs::read_to_string(&out).unwrap_or_default();
    (o, page)
}
fn bundle(page: &str) -> Value {
    let open = "<script id=\"data\" type=\"application/json\">";
    let start = page.find(open).unwrap() + open.len();
    let end = page[start..].find("</script>").unwrap() + start;
    serde_json::from_str(&page[start..end]).unwrap()
}

#[test]
fn page_is_self_contained_and_holds_the_query_answers() {
    let dir = std::env::temp_dir().join(format!("wb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let (o, page) = build(&dir, &db, &sources, "all");
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!page.contains("src=") && !page.contains("http://") && !page.contains("https://"));
    assert!(page.contains("default-src 'none'") && !page.contains("/*BUNDLE*/"));
    // Lets scripts/test_workbench.js drive the real page: WORKBENCH_OUT=/tmp/wb.html cargo test.
    if let Ok(path) = std::env::var("WORKBENCH_OUT") {
        std::fs::write(path, &page).unwrap();
    }
    let b = bundle(&page);
    assert_eq!(b["schema"], "portfolio-workbench-v2");
    // Without a manifest the freshness table holds the registry alone, observed at the knowledge time.
    let src = b["sources"].as_array().unwrap();
    assert_eq!(src.len(), 1);
    assert_eq!(src[0]["id"], "registry");
    assert_eq!(src[0]["state"], "complete");
    assert!(
        src[0]["observed_at"].is_null(),
        "the registry has no reliable observation time"
    );
    assert_eq!(
        src[0]["cutoff"], "2026-11-12T00:00:00Z",
        "the query cutoff is labelled as such"
    );
    assert_eq!(b["projects"].as_array().unwrap().len(), 2);
    assert_eq!(b["details"].as_array().unwrap().len(), 2);
    assert!(!b["duplicates"].as_array().unwrap().is_empty());
    assert_eq!(b["partial"], false);
    // A revoked repository leaves no trace in the page, in any view.
    let kept: Vec<_> = sources
        .iter()
        .filter(|s| s.record_id != "2" && !s.record_id.starts_with("docs/r2.md"))
        .cloned()
        .collect();
    let (_, hidden) = build(&dir, &db, &kept, "kept");
    assert!(!hidden.contains("repo-gh-2") && !hidden.contains("r2.md"));
    assert_eq!(bundle(&hidden)["projects"].as_array().unwrap().len(), 1);
    // Incomplete sync: valid, labelled partial, exit 2.
    let (pdb, psrc) = publish(&dir, false);
    let (o, page) = build(&dir, &pdb, &psrc, "partial");
    assert_eq!(o.status.code(), Some(2));
    let partial = bundle(&page);
    assert_eq!(partial["partial"], true);
    assert_eq!(partial["sources"][0]["state"], "partial");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The binding `portfolio-cli` computes for `config()` (D93): same formula, no token needed.
fn binding(revision: &str) -> String {
    use portfolio_adapters::github::{sync_binding, GitHubPolicy};
    use portfolio_domain::source::{SourceKind, SourceScope};
    sync_binding(
        &GitHubPolicy {
            scope: SourceScope {
                source: SourceKind::GitHub,
                id: "scope".into(),
            },
            organizations: ["acme".to_string()].into(),
            public_users: Default::default(),
            allowed_owners: ["acme".to_string()].into(),
            repository_ids: [1u64].into(),
            repositories: Default::default(),
        },
        revision,
    )
}
/// Like `config` but for another source scope id: still a well-formed config, never authorized.
fn config_for_scope(dir: &std::path::Path, scope: &str) -> String {
    let name = format!("cfg-{scope}.json");
    let body = format!(
        r#"{{"scope_id":"{scope}","grant_revision":"1","token_env":"X","organizations":["acme"],"allowed_owners":["acme"],"repository_ids":[1]}}"#
    );
    std::fs::write(dir.join(&name), body).unwrap();
    name
}
fn config(dir: &std::path::Path, revision: &str) -> String {
    let name = format!("cfg{revision}.json");
    let body = format!(
        r#"{{"scope_id":"scope","grant_revision":"{revision}","token_env":"X","organizations":["acme"],"allowed_owners":["acme"],"repository_ids":[1]}}"#
    );
    std::fs::write(dir.join(&name), body).unwrap();
    name
}
/// A derived document for repositories 1 (dormant, with a link candidate) and 2 (active).
fn derived(complete: bool, unavailable: &[u64], bound_to: &str) -> Value {
    let obs = |repo: u64| {
        json!({"repo_id": repo, "kind": "meaningful_work", "occurred_at": "2026-06-02T00:00:00Z",
        "description": "last merged pull request", "complete": true, "flags": []})
    };
    json!({
        "schema_version": 1, "contract": "portfolio-development-derived-v1", "analyzer": "test",
        "advisory": true, "now": "2026-12-05T00:00:00Z", "window_days": 180,
        "snapshot_generated_at": "2026-12-04T09:30:00Z", "source_binding": bound_to,
        "snapshot_sha256": "0".repeat(64), "complete": complete, "unavailable": unavailable,
        "observations": [obs(1), obs(2)], "links": [],
        "dormancy": [{"repo_id": 1, "last_work_at": "2026-06-02T00:00:00Z", "idle_days": 187, "window_days": 180, "flags": []}]
    })
}
fn manifest(dir: &std::path::Path, name: &str, entries: Value) -> std::path::PathBuf {
    let path = dir.join(format!("{name}.sources.json"));
    let body = json!({"contract": "portfolio-workbench-sources-v1", "sources": entries});
    std::fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    path
}

#[test]
fn a_verified_derived_source_feeds_the_activity_section_and_the_freshness_table() {
    let dir = std::env::temp_dir().join(format!("wb-m-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let cfg = config(&dir, "1");
    let put = |name: &str, v: &Value| {
        std::fs::write(dir.join(name), serde_json::to_vec(v).unwrap()).unwrap()
    };
    put("whole.json", &derived(true, &[], &binding("1")));
    // A label with markup must neither close the script nor be read as HTML.
    let m = manifest(
        &dir,
        "ok",
        json!([{"id": "activity", "label": "Activity </script><b>", "kind": "derived", "path": "whole.json", "config": cfg}]),
    );
    let (o, page) = build_with(&dir, &db, &sources, "m", Some(&m));
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!page.contains("</script><b>"));
    let b = bundle(&page);
    let s = b["sources"].as_array().unwrap();
    assert_eq!(s.len(), 2, "registry first, then manifest order");
    assert_eq!(s[1]["label"], "Activity </script><b>");
    assert_eq!(
        s[1]["observed_at"], "2026-12-04T09:30:00Z",
        "the source's own time, not the snapshot's"
    );
    assert_eq!(s[1]["state"], "complete");
    // The Activity section is the get_activity_candidates answer: advisory, decision required.
    assert_eq!(b["activity"]["source"], "activity");
    let items = b["activity"]["items"].as_array().unwrap();
    let kinds: Vec<_> = items.iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == "activity_observation")
            .count(),
        2
    );
    assert_eq!(
        kinds.iter().filter(|k| **k == "dormancy_candidate").count(),
        1
    );
    assert!(items
        .iter()
        .all(|i| i["advisory"] == true && i["decision_required"] == true));
    // A hidden repository leaves no trace in the activity items either (D43).
    let kept: Vec<_> = sources
        .iter()
        .filter(|s| s.record_id != "2" && !s.record_id.starts_with("docs/r2.md"))
        .cloned()
        .collect();
    let (_, hidden) = build_with(&dir, &db, &kept, "m2", Some(&m));
    assert!(!hidden.contains("repo-gh-2"));
    let h = bundle(&hidden);
    assert_eq!(
        h["activity"]["items"].as_array().unwrap().len(),
        2,
        "one observation and the dormancy row remain"
    );
    // A derived file that is partial says so in the freshness row.
    put("cut.json", &derived(false, &[7, 9], &binding("1")));
    let cut = manifest(
        &dir,
        "cut",
        json!([{"id": "a", "label": "A", "kind": "derived", "path": "cut.json", "config": config(&dir, "1")}]),
    );
    let (_, page) = build_with(&dir, &db, &sources, "cut", Some(&cut));
    let b = bundle(&page);
    // The run stopped early and listed repositories 7 and 9 as unread, but neither is in this registry's
    // view, so nothing visible is missing: whole-source figures are not shown (D43).
    assert_eq!(b["sources"][1]["state"], "complete");
    assert!(b["sources"][1]["gaps"].as_array().unwrap().is_empty());
    // No manifest: the section exists and says there is no source.
    let (_, plain) = build(&dir, &db, &sources, "plain");
    assert_eq!(
        bundle(&plain)["activity"],
        json!({"source": null, "items": [], "truncated": false})
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_derived_file_for_a_scope_the_registry_does_not_authorize_is_refused() {
    use portfolio_adapters::github::{sync_binding, GitHubPolicy};
    use portfolio_domain::source::{SourceKind, SourceScope};
    let dir = std::env::temp_dir().join(format!("wb-scope-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    // A foreign scope's config with a document honestly bound to it: binding matches, scope does not.
    let foreign = config_for_scope(&dir, "elsewhere");
    let bound = sync_binding(
        &GitHubPolicy {
            scope: SourceScope {
                source: SourceKind::GitHub,
                id: "elsewhere".into(),
            },
            organizations: ["acme".to_string()].into(),
            public_users: Default::default(),
            allowed_owners: ["acme".to_string()].into(),
            repository_ids: [1u64].into(),
            repositories: Default::default(),
        },
        "1",
    );
    std::fs::write(
        dir.join("foreign.json"),
        serde_json::to_vec(&derived(true, &[], &bound)).unwrap(),
    )
    .unwrap();
    let m = manifest(
        &dir,
        "foreign",
        json!([{"id": "a", "label": "A", "kind": "derived", "path": "foreign.json", "config": foreign}]),
    );
    let (o, page) = build_with(&dir, &db, &sources, "foreign", Some(&m));
    assert_eq!(o.status.code(), Some(1), "an unauthorized scope is refused");
    assert!(page.is_empty());
    assert!(String::from_utf8_lossy(&o.stderr).contains("does not authorize"));
    // Nothing readable in the registry grant: no scope can be established, so it fails closed too.
    let cfg = config(&dir, "1");
    std::fs::write(
        dir.join("ok.json"),
        serde_json::to_vec(&derived(true, &[], &binding("1"))).unwrap(),
    )
    .unwrap();
    let ok = manifest(
        &dir,
        "ok",
        json!([{"id": "a", "label": "A", "kind": "derived", "path": "ok.json", "config": cfg}]),
    );
    let (o, page) = build_with(&dir, &db, &sources, "ok", Some(&ok));
    assert_eq!(o.status.code(), Some(0), "the authorized scope is accepted");
    assert!(!page.is_empty());
    let (o, page) = build_with(&dir, &db, &[], "none", Some(&ok));
    assert_eq!(o.status.code(), Some(1), "no readable scope fails closed");
    assert!(page.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_manifest_is_refused_and_writes_no_page() {
    let dir = std::env::temp_dir().join(format!("wb-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let cfg = config(&dir, "1");
    let other_cfg = config(&dir, "2");
    let put = |name: &str, v: &Value| {
        std::fs::write(dir.join(name), serde_json::to_vec(v).unwrap()).unwrap()
    };
    put("whole.json", &derived(true, &[], &binding("1")));
    let mut foreign = derived(true, &[], &binding("1"));
    foreign["contract"] = json!("portfolio-development-derived-v9");
    put("foreign.json", &foreign);
    let mut v2 = derived(true, &[], &binding("1"));
    v2["schema_version"] = json!(2);
    put("v2.json", &v2);
    let mut unadvised = derived(true, &[], &binding("1"));
    unadvised["advisory"] = json!(false);
    put("unadvised.json", &unadvised);
    let entry = |id: &str, path: &str, config: Option<&str>| {
        let mut e = json!({"id": id, "label": "A", "kind": "derived", "path": path});
        if let Some(c) = config {
            e["config"] = json!(c);
        }
        e
    };
    let cases = [
        (
            "unknown kind",
            json!([{"id": "a", "label": "A", "kind": "knowledge", "path": "whole.json"}]),
        ),
        ("missing file", json!([entry("a", "nope.json", Some(&cfg))])),
        (
            "foreign contract",
            json!([entry("a", "foreign.json", Some(&cfg))]),
        ),
        (
            "schema version 2",
            json!([entry("a", "v2.json", Some(&cfg))]),
        ),
        (
            "not advisory",
            json!([entry("a", "unadvised.json", Some(&cfg))]),
        ),
        (
            "no config to check the binding",
            json!([entry("a", "whole.json", None)]),
        ),
        (
            "another grant revision",
            json!([entry("a", "whole.json", Some(&other_cfg))]),
        ),
        (
            "missing config file",
            json!([entry("a", "whole.json", Some("nope.cfg.json"))]),
        ),
        (
            "repeated id",
            json!([
                entry("a", "whole.json", Some(&cfg)),
                entry("a", "whole.json", Some(&cfg))
            ]),
        ),
        (
            "two derived sources",
            json!([
                entry("a", "whole.json", Some(&cfg)),
                entry("b", "whole.json", Some(&cfg))
            ]),
        ),
        (
            "reserved id",
            json!([entry("registry", "whole.json", Some(&cfg))]),
        ),
        (
            "extra field",
            json!([{"id": "a", "label": "A", "kind": "derived", "path": "whole.json", "config": cfg, "x": 1}]),
        ),
    ];
    for (name, entries) in cases {
        let m = manifest(&dir, "bad", entries);
        let (o, page) = build_with(&dir, &db, &sources, "bad", Some(&m));
        assert_eq!(o.status.code(), Some(1), "{name} must be refused");
        assert!(page.is_empty(), "{name} must write no page");
    }
    // A manifest that declares another contract is refused too.
    let wrong = dir.join("wrong.sources.json");
    std::fs::write(
        &wrong,
        br#"{"contract":"portfolio-workbench-sources-v2","sources":[]}"#,
    )
    .unwrap();
    let (o, page) = build_with(&dir, &db, &sources, "wrong", Some(&wrong));
    assert_eq!(o.status.code(), Some(1));
    assert!(page.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_template_check_refuses_a_missing_or_repeated_marker() {
    use portfolio_app::workbench::render;
    assert!(render("<html></html>", &json!({})).is_err());
    assert!(render("null /*BUNDLE*/ null /*BUNDLE*/", &json!({})).is_err());
    let hostile = render("[null /*BUNDLE*/]", &json!({"x":"</script><b>"})).unwrap();
    assert!(!hostile.contains("</script"));
    // An HTML comment opener followed by a script opener would otherwise put the tokenizer in its
    // double-escaped script state, so the data element never closes.
    let tricky = render("[null /*BUNDLE*/]", &json!({"x":"<!--<script>"})).unwrap();
    assert!(!tricky.contains('<') && !tricky.contains("<!--"));
    let body: serde_json::Value = serde_json::from_str(&tricky).unwrap();
    assert_eq!(
        body[0]["x"], "<!--<script>",
        "escaping round-trips through JSON"
    );
}

#[test]
fn the_page_shows_applicability_and_selection_qualifiers() {
    let page = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/workbench/index.html"
    ))
    .unwrap();
    for needle in [
        "c.applicability",
        "c.selection",
        "qualifiers(r, p)",
        "qualifiers(r, e); if (e.stale) r.append(badge(\"stale\")); return r; }), \"Nothing claims to pursue this.\"",
        "read(\"sources\")",
        "Copies of this file cannot be recalled",
    ] {
        assert!(page.contains(needle), "template renders {needle}");
    }
}

const EXPORT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/knowledge/conversations.json"
);
const SEARCH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/remind_me/search-page-1.json"
);

fn cli(args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn knowledge_and_memories_reach_the_page_only_for_scopes_the_policy_lists_now() {
    let dir = std::env::temp_dir().join(format!("wb-k-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, _) = publish(&dir, true);
    let kdb = dir.join("k.db");
    for scope in ["open", "zz-secret-scope"] {
        let o = cli(&[
            "knowledge-import".as_ref(),
            kdb.as_os_str(),
            scope.as_ref(),
            "chatgpt".as_ref(),
            EXPORT.as_ref(),
        ]);
        assert!(o.status.success());
    }
    // Save both listings while everything is granted, as an operator might.
    let wide = dir.join("wide.policy.json");
    std::fs::write(&wide, r#"{"contract":"portfolio-read-policy-v2","sources":[],"knowledge_scopes":["open","zz-secret-scope"],"memory_scopes":["notes"]}"#).unwrap();
    let kl = cli(&["knowledge-read".as_ref(), kdb.as_os_str(), wide.as_os_str()]);
    assert!(kl.status.success());
    std::fs::write(dir.join("k.json"), &kl.stdout).unwrap();
    let ml = cli(&[
        "memory-read".as_ref(),
        wide.as_os_str(),
        SEARCH.as_ref(),
        "notes".as_ref(),
    ]);
    assert!(ml.status.success());
    std::fs::write(dir.join("m.json"), &ml.stdout).unwrap();
    let m = manifest(
        &dir,
        "k",
        json!([
            {"id": "docs", "label": "Imported chats </script><b>", "kind": "knowledge", "path": "k.json"},
            {"id": "mem", "label": "Memories", "kind": "memory", "path": "m.json"}
        ]),
    );
    // Narrower policy now: only "open" and no memory scope. "zz-secret-scope" and the memories must vanish.
    let narrow =
        r#"{"contract":"portfolio-read-policy-v2","sources":[],"knowledge_scopes":["open"]}"#;
    let (o, page) = build_policy(&dir, &db, narrow, "narrow", Some(&m));
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        !page.contains("zz-secret-scope"),
        "an ungranted scope leaves no trace"
    );
    assert!(!page.contains("</script><b>"));
    let b = bundle(&page);
    let scopes = b["knowledge"]["documents"]["scopes"].as_array().unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0]["scope"], "open");
    assert!(
        b["knowledge"]["memories"].is_null(),
        "no memory scope is granted"
    );
    assert!(b["knowledge"]["candidates"].is_null());
    assert_eq!(
        b["sources"].as_array().unwrap().len(),
        2,
        "registry and the one granted source"
    );
    assert!(b["sources"][1]["observed_at"]
        .as_str()
        .unwrap()
        .ends_with('Z'));
    // The page carries no document text, only metadata.
    assert!(!page.contains("\"chunks\":[") && !page.contains("\"text\""));
    // Granting memories brings them in with writer and state.
    let wide_ok = r#"{"contract":"portfolio-read-policy-v2","sources":[],"knowledge_scopes":["open"],"memory_scopes":["notes"]}"#;
    let (_, page) = build_policy(&dir, &db, wide_ok, "wide", Some(&m));
    let b = bundle(&page);
    assert!(!b["knowledge"]["memories"]["listing"]["memories"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(b["sources"].as_array().unwrap().len(), 3);
    // A v1 policy grants nothing: neither source appears, and the build still succeeds.
    let (o, page) = build_policy(&dir, &db, "[]", "v1", Some(&m));
    assert_eq!(o.status.code(), Some(0));
    let b = bundle(&page);
    assert!(b["knowledge"]["documents"].is_null() && b["knowledge"]["memories"].is_null());
    assert_eq!(b["sources"].as_array().unwrap().len(), 1);
    // A wrong contract, an extra field, or a second knowledge source is refused with no page.
    for (name, body) in [
        (
            "foreign",
            r#"{"contract":"portfolio-knowledge-read-v9","observed_at":"t","scopes":[]}"#
                .to_string(),
        ),
        (
            "extra",
            r#"{"contract":"portfolio-knowledge-read-v1","observed_at":"t","scopes":[],"x":1}"#
                .to_string(),
        ),
    ] {
        std::fs::write(dir.join(format!("{name}.json")), body).unwrap();
        let bad = manifest(
            &dir,
            name,
            json!([{"id": "d", "label": "D", "kind": "knowledge", "path": format!("{name}.json")}]),
        );
        let (o, page) = build_policy(&dir, &db, wide_ok, name, Some(&bad));
        assert_eq!(o.status.code(), Some(1), "{name}");
        assert!(page.is_empty(), "{name}");
    }
    let two = manifest(
        &dir,
        "two",
        json!([
        {"id": "a", "label": "A", "kind": "knowledge", "path": "k.json"},
        {"id": "b", "label": "B", "kind": "knowledge", "path": "k.json"}]),
    );
    let (o, page) = build_policy(&dir, &db, wide_ok, "two", Some(&two));
    assert_eq!(o.status.code(), Some(1));
    assert!(page.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn handoff_history_reaches_the_page_only_for_repositories_the_policy_lists_now() {
    use portfolio_domain::content::{extract, ContentFile};
    let dir = std::env::temp_dir().join(format!("wb-h-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, _) = publish(&dir, true);
    let caps = |repo: &str, id: &str| {
        extract(&ContentFile {
            repository_id: repo.into(),
            path: "README.md".into(),
            commit: "c1".into(),
            blob_id: "b".into(),
            text: format!("## Capabilities\n- `{id}`: Routes incoming HTTP requests to services\n"),
        })
        .0
    };
    let mut all = caps("repo-a", "gw");
    all.extend(caps("repo-b", "rt"));
    let w = |name: &str, v: Value| {
        let p = dir.join(name);
        std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
        p
    };
    let (c, f, d) = (
        w("c.json", serde_json::to_value(all).unwrap()),
        w("f.json", json!([])),
        w("d.json", json!([])),
    );
    let hp = w("hp.json", json!({"repositories": ["repo-a", "repo-b"]}));
    let hdb = dir.join("handoff.sqlite");
    let o = cli(&[
        "propose".as_ref(),
        c.as_os_str(),
        f.as_os_str(),
        d.as_os_str(),
        hp.as_os_str(),
        "docs-capabilities/1/repo-a/gw".as_ref(),
        "docs-capabilities/1/repo-b/rt".as_ref(),
        "mill-board".as_ref(),
        hdb.as_os_str(),
    ]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let m = manifest(
        &dir,
        "h",
        json!([{"id": "hand", "label": "Handoff </script><b>", "kind": "handoff", "path": "handoff.sqlite"}]),
    );
    let both = r#"{"contract":"portfolio-read-policy-v2","sources":[],"handoff_repositories":["repo-a","repo-b"]}"#;
    let (o, page) = build_policy(&dir, &db, both, "both", Some(&m));
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!page.contains("</script><b>"));
    let b = bundle(&page);
    let recs = b["proposals"]["history"]["records"].as_array().unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["kind"], "proposal");
    assert!(recs[0]["record"]["authorization"]
        .as_str()
        .unwrap()
        .starts_with("Not authorized"));
    assert!(
        b["proposals"]["recommendations"].is_null() && b["proposals"]["owner_decisions"].is_null()
    );
    assert_eq!(b["sources"][1]["kind"], "handoff");
    // Narrowed to one repository, the record rests on two, so it is skipped and leaves no trace.
    let one =
        r#"{"contract":"portfolio-read-policy-v2","sources":[],"handoff_repositories":["repo-a"]}"#;
    let (_, page) = build_policy(&dir, &db, one, "one", Some(&m));
    assert!(bundle(&page)["proposals"]["history"]["records"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!page.contains("repo-b"));
    // No list, or a v1 policy: the database is not opened and there is no row.
    for (name, policy) in [
        (
            "nolist",
            r#"{"contract":"portfolio-read-policy-v2","sources":[]}"#,
        ),
        ("v1", "[]"),
    ] {
        let (o, page) = build_policy(&dir, &db, policy, name, Some(&m));
        assert_eq!(o.status.code(), Some(0), "{name}");
        let b = bundle(&page);
        assert!(b["proposals"]["history"].is_null(), "{name}");
        assert_eq!(b["sources"].as_array().unwrap().len(), 1, "{name}");
    }
    // The handoff database must never be the output, even where the grant would not read it: the page
    // would overwrite the history. Refused before anything is written, database bytes unchanged.
    let before = std::fs::read(&hdb).unwrap();
    let policy_files: Vec<(&str, &str)> = vec![
        ("granted", both),
        (
            "nolist",
            r#"{"contract":"portfolio-read-policy-v2","sources":[]}"#,
        ),
        ("v1", "[]"),
    ];
    for (name, text) in policy_files {
        let pol = dir.join(format!("alias-{name}.policy.json"));
        std::fs::write(&pol, text).unwrap();
        let o = cli(&[
            "workbench".as_ref(),
            db.as_os_str(),
            "reg".as_ref(),
            pol.as_os_str(),
            hdb.as_os_str(),
            "2026-11-12T00:00:00Z".as_ref(),
            "2026-11-12T00:00:00Z".as_ref(),
            "2026-11-01T00:00:00Z".as_ref(),
            m.as_os_str(),
        ]);
        assert_eq!(
            o.status.code(),
            Some(1),
            "{name}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(
            std::fs::read(&hdb).unwrap(),
            before,
            "{name}: the handoff database was overwritten"
        );
    }
    // A second name for the same file (a hard link) is no way around that: the history is preserved
    // under every policy. Where the platform can see file identity the command refuses outright.
    for (name, text) in [
        ("granted", both),
        (
            "nolist",
            r#"{"contract":"portfolio-read-policy-v2","sources":[]}"#,
        ),
        ("v1", "[]"),
    ] {
        let link = dir.join(format!("hardlink-{name}.html"));
        std::fs::hard_link(&hdb, &link).unwrap();
        let pol = dir.join(format!("hl-{name}.policy.json"));
        std::fs::write(&pol, text).unwrap();
        let o = cli(&[
            "workbench".as_ref(),
            db.as_os_str(),
            "reg".as_ref(),
            pol.as_os_str(),
            link.as_os_str(),
            "2026-11-12T00:00:00Z".as_ref(),
            "2026-11-12T00:00:00Z".as_ref(),
            "2026-11-01T00:00:00Z".as_ref(),
            m.as_os_str(),
        ]);
        assert_eq!(
            std::fs::read(&hdb).unwrap(),
            before,
            "{name}: a hard-linked output overwrote the handoff database"
        );
        if cfg!(unix) {
            assert_eq!(o.status.code(), Some(1), "{name}");
        }
        std::fs::remove_file(&link).unwrap();
    }
    // An empty or uninitialized file is not a handoff history: refused, and left exactly as it was.
    let empty = dir.join("empty.sqlite");
    std::fs::write(&empty, b"").unwrap();
    let me = manifest(
        &dir,
        "empty",
        json!([{"id": "hand", "label": "Handoff", "kind": "handoff", "path": "empty.sqlite"}]),
    );
    let (o, _) = build_policy(&dir, &db, both, "emptyhist", Some(&me));
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        std::fs::metadata(&empty).unwrap().len(),
        0,
        "the workbench initialized an empty file"
    );
    let o = cli(&["proposals".as_ref(), empty.as_os_str(), hp.as_os_str()]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        std::fs::metadata(&empty).unwrap().len(),
        0,
        "proposals initialized an empty file"
    );
    // Uniqueness is checked over the whole manifest, so it cannot depend on what this grant can see.
    for (name, entries) in [
        (
            "twohandoff",
            json!([
                {"id": "a", "label": "A", "kind": "handoff", "path": "none-a.sqlite"},
                {"id": "b", "label": "B", "kind": "handoff", "path": "none-b.sqlite"}
            ]),
        ),
        (
            "sameid",
            json!([
                {"id": "x", "label": "A", "kind": "handoff", "path": "none-a.sqlite"},
                {"id": "x", "label": "B", "kind": "knowledge", "path": "none-b.json"}
            ]),
        ),
        (
            "twoknowledge",
            json!([
                {"id": "k1", "label": "A", "kind": "knowledge", "path": "none-a.json"},
                {"id": "k2", "label": "B", "kind": "knowledge", "path": "none-b.json"}
            ]),
        ),
    ] {
        let bad = manifest(&dir, name, entries);
        // Nothing granted at all: every entry would be dropped, yet the manifest is still refused.
        let (o, page) = build_policy(&dir, &db, "[]", name, Some(&bad));
        assert_eq!(
            o.status.code(),
            Some(1),
            "{name}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(page.is_empty(), "{name}");
    }
    // A missing or foreign database, or a second handoff source, is refused with no page.
    std::fs::write(dir.join("junk.sqlite"), b"not a handoff history").unwrap();
    for (name, entries) in [
        (
            "missing",
            json!([{"id": "h", "label": "H", "kind": "handoff", "path": "nope.sqlite"}]),
        ),
        (
            "junk",
            json!([{"id": "h", "label": "H", "kind": "handoff", "path": "junk.sqlite"}]),
        ),
        (
            "two",
            json!([{"id": "a", "label": "A", "kind": "handoff", "path": "handoff.sqlite"}, {"id": "b", "label": "B", "kind": "handoff", "path": "handoff.sqlite"}]),
        ),
    ] {
        let bad = manifest(&dir, name, entries);
        let (o, page) = build_policy(&dir, &db, both, name, Some(&bad));
        assert_eq!(o.status.code(), Some(1), "{name}");
        assert!(page.is_empty(), "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A derived document over repositories 1 and 2. `partial_repo` is observed only in part.
fn derived_p(
    complete: bool,
    unavailable: &[u64],
    partial_repo: Option<u64>,
    bound_to: &str,
) -> Value {
    let obs = |repo: u64| {
        json!({"repo_id": repo, "kind": "meaningful_work", "occurred_at": "2026-06-02T00:00:00Z",
        "description": "last merged pull request", "complete": partial_repo != Some(repo), "flags": []})
    };
    json!({
        "schema_version": 1, "contract": "portfolio-development-derived-v1", "analyzer": "test",
        "advisory": true, "now": "2026-12-05T00:00:00Z", "window_days": 180,
        "snapshot_generated_at": "2026-12-04T09:30:00Z", "source_binding": bound_to,
        "snapshot_sha256": "0".repeat(64), "complete": complete, "unavailable": unavailable,
        "observations": [obs(1), obs(2)], "links": [], "dormancy": []
    })
}
fn put(dir: &std::path::Path, name: &str, v: &Value) {
    std::fs::write(dir.join(name), serde_json::to_vec(v).unwrap()).unwrap();
}
fn entry(id: &str, path: &str, config: &str) -> Value {
    json!({"id": id, "label": "Activity </script><b>", "kind": "derived", "path": path, "config": config})
}
/// The sources without repository 2 (its registry evidence), as a narrower grant.
fn without_repo_two(sources: &[SourceRef]) -> Vec<SourceRef> {
    sources
        .iter()
        .filter(|s| s.record_id != "2" && !s.record_id.starts_with("docs/r2.md"))
        .cloned()
        .collect()
}

#[test]
fn the_registry_row_does_not_pass_a_query_cutoff_off_as_an_observation() {
    let dir = std::env::temp_dir().join(format!("wb-c-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let (_, one) = build_at(&dir, &db, &sources, "c1", None, "2026-11-12T00:00:00Z");
    let (_, two) = build_at(&dir, &db, &sources, "c2", None, "2026-11-20T00:00:00Z");
    let (a, b) = (bundle(&one), bundle(&two));
    assert!(a["sources"][0]["observed_at"].is_null() && b["sources"][0]["observed_at"].is_null());
    assert_eq!(a["sources"][0]["cutoff"], "2026-11-12T00:00:00Z");
    assert_eq!(b["sources"][0]["cutoff"], "2026-11-20T00:00:00Z");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_output_path_that_is_also_an_input_is_refused_and_the_input_is_untouched() {
    let dir = std::env::temp_dir().join(format!("wb-alias-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let cfg = config(&dir, "1");
    put(
        &dir,
        "whole.json",
        &derived_p(true, &[], None, &binding("1")),
    );
    let m = manifest(&dir, "al", json!([entry("a", "whole.json", &cfg)]));
    let policy = dir.join("al.policy.json");
    std::fs::write(&policy, serde_json::to_vec(&sources).unwrap()).unwrap();
    let run = |output: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
            .args([
                "workbench".as_ref(),
                db.as_os_str(),
                "reg".as_ref(),
                policy.as_os_str(),
                output.as_os_str(),
                "2026-11-12T00:00:00Z".as_ref(),
                "2026-11-12T00:00:00Z".as_ref(),
                "2026-11-01T00:00:00Z".as_ref(),
                m.as_os_str(),
            ])
            .output()
            .unwrap()
    };
    for target in [
        m.clone(),
        dir.join("whole.json"),
        dir.join(&cfg),
        policy.clone(),
        db.clone(),
        dir.join(".").join("whole.json"),
    ] {
        let before = std::fs::read(&target).unwrap();
        let o = run(&target);
        assert_eq!(o.status.code(), Some(1), "{}", target.display());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            before,
            "{} must be untouched",
            target.display()
        );
    }
    // A fresh output path still works.
    assert_eq!(run(&dir.join("fresh.html")).status.code(), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn derived_freshness_counts_only_what_the_grant_can_see() {
    let dir = std::env::temp_dir().join(format!("wb-fresh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let cfg = config(&dir, "1");
    put(
        &dir,
        "whole.json",
        &derived_p(true, &[], None, &binding("1")),
    );
    // Hidden-looking ids (7, 9) are not in the registry at all; repository 2 is.
    put(
        &dir,
        "cut.json",
        &derived_p(false, &[7, 9], None, &binding("1")),
    );
    put(
        &dir,
        "partial.json",
        &derived_p(true, &[], Some(1), &binding("1")),
    );
    put(
        &dir,
        "two-unread.json",
        &derived_p(true, &[2], None, &binding("1")),
    );
    let run = |file: &str, grant: &[SourceRef], tag: &str| {
        let m = manifest(&dir, tag, json!([entry("activity", file, &cfg)]));
        let (o, page) = build_with(&dir, &db, grant, tag, Some(&m));
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            !page.contains("</script><b>"),
            "markup in a label stays inert"
        );
        bundle(&page)
    };
    let b = run("whole.json", &sources, "w");
    let s = &b["sources"][1];
    assert_eq!(
        s["observed_at"], "2026-12-04T09:30:00Z",
        "the source's own time, not the snapshot's"
    );
    assert_eq!(s["state"], "complete");
    // Unobserved repositories the caller cannot see are not counted, so the row is still complete.
    assert_eq!(
        run("cut.json", &sources, "c")["sources"][1]["state"],
        "complete"
    );
    // A visible repository read only in part is a gap even when the run listed everything.
    let p = &run("partial.json", &sources, "p")["sources"][1];
    assert_eq!(p["state"], "partial");
    assert_eq!(p["gaps"][0], "1 repositories were observed only in part");
    // A visible repository that was not observed is a gap ...
    let u = &run("two-unread.json", &sources, "u")["sources"][1];
    assert_eq!(u["state"], "partial");
    // ... and the same file under a grant that hides it shows nothing about it.
    let narrow = without_repo_two(&sources);
    let h = run("two-unread.json", &narrow, "h");
    assert_eq!(h["sources"][1]["state"], "complete");
    assert!(h["sources"][1]["gaps"].as_array().unwrap().is_empty());
    // Whole bundle: two derived files that differ only in the hidden repository give identical bundles.
    put(
        &dir,
        "hidden-a.json",
        &derived_p(true, &[], None, &binding("1")),
    );
    put(
        &dir,
        "hidden-b.json",
        &derived_p(false, &[2, 7], Some(2), &binding("1")),
    );
    assert_eq!(
        run("hidden-a.json", &narrow, "ha")["sources"],
        run("hidden-b.json", &narrow, "hb")["sources"],
        "a hidden-only change must not change the visible freshness"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hidden_only_change_to_the_derived_file_leaves_the_whole_bundle_unchanged() {
    let dir = std::env::temp_dir().join(format!("wb-hid-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let cfg = config(&dir, "1");
    let narrow = without_repo_two(&sources);
    let page_for = |file: &str, tag: &str| {
        let m = manifest(&dir, tag, json!([entry("activity", file, &cfg)]));
        let (o, page) = build_with(&dir, &db, &narrow, tag, Some(&m));
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        bundle(&page)
    };
    // Same visible repository 1; repository 2 (hidden) read fully vs unread, run complete vs stopped.
    put(&dir, "a.json", &derived_p(true, &[], None, &binding("1")));
    put(
        &dir,
        "b.json",
        &derived_p(false, &[2, 7, 9], Some(2), &binding("1")),
    );
    let (a, b) = (page_for("a.json", "a"), page_for("b.json", "b"));
    assert_eq!(
        a, b,
        "Activity items, Sources and every other section must not depend on hidden repositories"
    );
    assert!(!a.to_string().contains("repo-gh-2"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resume_rows_come_from_visible_links_and_name_what_was_not_gathered() {
    let dir = std::env::temp_dir().join(format!("wb-res-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let cfg = config(&dir, "1");
    // Repository 1 is name-matched to the entity repo-gh-2 (a project is a Project or Repository entity).
    let mut doc = derived_p(true, &[], None, &binding("1"));
    doc["links"] = json!([{"id": "l1", "repo_id": 1, "project_id": "repo-gh-2",
        "label": "unverified_name_match", "flags": [], "evidence": ["repo-gh-1", "repo-gh-2"]}]);
    put(&dir, "res.json", &doc);
    let m = manifest(&dir, "res", json!([entry("activity", "res.json", &cfg)]));
    let (o, page) = build_with(&dir, &db, &sources, "res", Some(&m));
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let b = bundle(&page);
    let r = &b["resume"];
    assert_eq!(r["source"], "activity");
    let rows = r["projects"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let p = &rows[0];
    assert_eq!(p["project_id"], "repo-gh-2");
    assert_eq!(p["fields"]["last_meaningful_activity"]["state"], "known");
    assert_eq!(
        p["fields"]["last_meaningful_activity"]["items"][0]["basis"],
        "inferred"
    );
    assert_eq!(p["fields"]["dependencies"]["state"], "known");
    // What this view does not gather is said, not left empty.
    assert_eq!(p["sources"]["board"], "unavailable");
    assert_eq!(p["sources"]["knowledge"], "unavailable");
    assert_eq!(p["fields"]["blockers"]["state"], "source_unavailable");
    // A grant that hides the linked project gives no row and no mention of it.
    let narrow = without_repo_two(&sources);
    let (_, page) = build_with(&dir, &db, &narrow, "resn", Some(&m));
    let b = bundle(&page);
    assert!(b["resume"]["projects"].as_array().unwrap().is_empty());
    assert!(!b.to_string().contains("repo-gh-2"));
    // No derived source: the section says so and holds nothing.
    let (_, plain) = build(&dir, &db, &sources, "resp");
    assert_eq!(
        bundle(&plain)["resume"],
        json!({"source": null, "projects": [], "without_links": 0})
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn evidence_reaches_the_page_only_for_scopes_the_policy_lists_now() {
    use portfolio_adapters::{evidence_store::EvidenceSqliteStore, ledger_export::parse_export};
    use portfolio_domain::source::{SourceKind, SourceScope};
    let dir = std::env::temp_dir().join(format!("wb-ev-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, _) = publish(&dir, true);
    let edb = dir.join("e.sqlite");
    let bytes = include_bytes!("../../../fixtures/ledger/export.json");
    {
        let mut store = EvidenceSqliteStore::open(&edb).unwrap();
        for scope in ["open", "zz-secret-scope"] {
            let set = parse_export(
                bytes,
                &SourceScope {
                    source: SourceKind::Ledger,
                    id: "evidence-1".into(),
                },
            )
            .unwrap();
            let mut set = set;
            set.scope.id = scope.into();
            store.append(&set, "bind").unwrap();
        }
    }
    let wide = dir.join("wide.policy.json");
    std::fs::write(&wide, r#"{"contract":"portfolio-read-policy-v2","sources":[],"evidence_scopes":["open","zz-secret-scope"]}"#).unwrap();
    let read = |binding: &str| {
        cli(&[
            "evidence-read".as_ref(),
            edb.as_os_str(),
            wide.as_os_str(),
            binding.as_ref(),
        ])
    };
    let ok = read("bind");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    std::fs::write(dir.join("e.json"), &ok.stdout).unwrap();
    // Another binding sees none of it, and answers in the same shape.
    let other: Value = serde_json::from_slice(&read("other").stdout).unwrap();
    assert_eq!(other["scopes"], json!([]));
    // A missing store is refused and nothing is created.
    let missing = dir.join("nope.sqlite");
    let o = cli(&[
        "evidence-read".as_ref(),
        missing.as_os_str(),
        wide.as_os_str(),
        "bind".as_ref(),
    ]);
    assert_eq!(o.status.code(), Some(1));
    assert!(!missing.exists());
    let m = manifest(
        &dir,
        "ev",
        json!([{"id": "ev", "label": "Evidence </script><b>", "kind": "evidence", "path": "e.json"}]),
    );
    let narrow =
        r#"{"contract":"portfolio-read-policy-v2","sources":[],"evidence_scopes":["open"]}"#;
    let (o, page) = build_policy(&dir, &db, narrow, "narrow", Some(&m));
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        !page.contains("zz-secret-scope"),
        "an ungranted scope leaves no trace"
    );
    assert!(!page.contains("</script><b>"));
    let b = bundle(&page);
    let scopes = b["evidence"]["scopes"].as_array().unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0]["scope"], "open");
    // Both times stay apart and an unknown time stays null.
    assert_eq!(scopes[0]["refs"][1]["occurred_at"], Value::Null);
    assert_eq!(scopes[0]["refs"][1]["recorded_at"], "2026-11-02T00:00:00Z");
    assert_eq!(b["sources"].as_array().unwrap().len(), 2);
    // A v1 policy, or none listed, grants nothing: no section, no row, no error.
    for p in [
        "[]",
        r#"{"contract":"portfolio-read-policy-v2","sources":[]}"#,
    ] {
        let (o, page) = build_policy(&dir, &db, p, "none", Some(&m));
        assert_eq!(o.status.code(), Some(0));
        let b = bundle(&page);
        assert!(b["evidence"].is_null());
        assert_eq!(b["sources"].as_array().unwrap().len(), 1);
        assert!(!page.contains("ev-0001"));
    }
    // A wrong contract is refused with no page.
    put(
        &dir,
        "bad.json",
        &json!({"contract": "portfolio-evidence-read-v9", "observed_at": "t", "scopes": []}),
    );
    let bad = manifest(
        &dir,
        "bad",
        json!([{"id": "ev", "label": "E", "kind": "evidence", "path": "bad.json"}]),
    );
    let (o, page) = build_policy(&dir, &db, narrow, "bad", Some(&bad));
    assert_eq!(o.status.code(), Some(1));
    assert!(page.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

fn assessment(subject: &str) -> Value {
    let mut a: Value = serde_json::from_str(include_str!(
        "../../../contracts/v1/examples/prioritization-assessment.json"
    ))
    .unwrap();
    a["subject"] = json!(subject);
    a
}
fn priorities_input(subjects: &[&str], scenarios: Value) -> Value {
    let config: Value = serde_json::from_str(include_str!(
        "../../../contracts/v1/examples/prioritization-config.json"
    ))
    .unwrap();
    json!({
        "contract": "portfolio-priorities-input-v1",
        "assessments": subjects.iter().map(|s| assessment(s)).collect::<Vec<_>>(),
        "config": config,
        "graph": {"prerequisites": {"repo-gh-1": ["zz-hidden"]}, "resolved": []},
        "scenarios": scenarios,
        "stale_subjects": ["zz-hidden"],
    })
}

#[test]
fn the_priority_report_ranks_only_subjects_the_registry_grant_can_see() {
    let dir = std::env::temp_dir().join(format!("wb-pri-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let scenarios = json!([
        {"id": "s1", "subject": "repo-gh-1", "action": {"kind": "archive"}, "overrides": []},
        {"id": "s-hidden", "subject": "zz-hidden", "action": {"kind": "archive"}, "overrides": []},
        {"id": "s-into", "subject": "repo-gh-1", "action": {"kind": "consolidate", "into": "zz-hidden"}, "overrides": []}
    ]);
    let page_for = |name: &str, input: Value, grant: &[SourceRef]| {
        put(&dir, &format!("{name}.json"), &input);
        let m = manifest(
            &dir,
            name,
            json!([{"id": "pri", "label": "Priorities </script><b>", "kind": "priorities", "path": format!("{name}.json")}]),
        );
        let (o, page) = build_with(&dir, &db, grant, name, Some(&m));
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        page
    };
    let page = page_for(
        "a",
        priorities_input(&["repo-gh-1", "repo-gh-2", "zz-hidden"], scenarios.clone()),
        &sources,
    );
    let b = bundle(&page);
    let w = &b["whatif"];
    assert_eq!(w["source"], "pri");
    let ranked: Vec<_> = w["report"]["ranking"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["score"]["subject"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ranked.len(), 2, "{ranked:?}");
    assert!(
        !page.contains("zz-hidden"),
        "a subject outside the grant leaves no trace"
    );
    assert!(!page.contains("</script><b>"));
    let c = w["comparisons"].as_array().unwrap();
    assert_eq!(
        c.len(),
        1,
        "scenarios touching a hidden subject are dropped"
    );
    assert_eq!(c[0]["scenario"], "s1");
    // A hidden-only change cannot move anything the page shows.
    let page2 = page_for(
        "b",
        priorities_input(&["repo-gh-1", "repo-gh-2"], scenarios),
        &sources,
    );
    assert_eq!(bundle(&page2)["whatif"], *w);
    // A hidden prerequisite cannot change a visible recommendation. Here repo-gh-1 is a scenario subject:
    // with only a hidden prerequisite declared, it must read exactly as if nothing was declared for it.
    let resume1 = json!([{"id": "r1", "subject": "repo-gh-1", "action": {"kind": "resume"}, "overrides": []}]);
    let with_edge = |name: &str, graph: Value| {
        let mut i = priorities_input(&["repo-gh-1", "repo-gh-2"], resume1.clone());
        i["graph"] = graph;
        bundle(&page_for(name, i, &sources))["whatif"].clone()
    };
    let hidden_edge = with_edge(
        "g1",
        json!({"prerequisites": {"repo-gh-1": ["zz-hidden"]}, "resolved": []}),
    );
    let hidden_chain = with_edge(
        "g2",
        json!({"prerequisites": {"repo-gh-1": ["zz-hidden"], "zz-hidden": ["repo-gh-2"]}, "resolved": ["zz-hidden"]}),
    );
    let nothing = with_edge("g3", json!({"prerequisites": {}, "resolved": []}));
    assert_eq!(
        hidden_edge, nothing,
        "a hidden-only prerequisite changed what is shown"
    );
    assert_eq!(
        hidden_chain, nothing,
        "a hidden chain changed what is shown"
    );
    // The operator's own empty entry for a visible subject is still honoured.
    let declared = with_edge(
        "g4",
        json!({"prerequisites": {"repo-gh-1": []}, "resolved": []}),
    );
    assert_ne!(
        declared, nothing,
        "an explicit empty entry is the operator's own statement"
    );
    // A narrower registry grant narrows the ranking too.
    let narrow = without_repo_two(&sources);
    let page3 = page_for(
        "c",
        priorities_input(&["repo-gh-1", "repo-gh-2", "zz-hidden"], json!([])),
        &narrow,
    );
    let b3 = bundle(&page3);
    assert_eq!(
        b3["whatif"]["report"]["ranking"].as_array().unwrap().len(),
        1
    );
    assert!(!page3.contains("repo-gh-2"));
    // No priorities source: unavailable, never an empty ranking.
    let (_, plain) = build(&dir, &db, &sources, "none");
    assert!(bundle(&plain)["whatif"].is_null());
    // A foreign contract or unknown field is refused with no page.
    let mut bad = priorities_input(&["repo-gh-1"], json!([]));
    bad["contract"] = json!("portfolio-priorities-input-v9");
    put(&dir, "bad.json", &bad);
    let m = manifest(
        &dir,
        "bad",
        json!([{"id": "pri", "label": "P", "kind": "priorities", "path": "bad.json"}]),
    );
    let (o, page) = build_with(&dir, &db, &sources, "bad", Some(&m));
    assert_eq!(o.status.code(), Some(1));
    assert!(page.is_empty());
    // The standalone command prints the whole report, with nothing hidden because nothing is granted.
    put(
        &dir,
        "cli.json",
        &priorities_input(&["repo-gh-1", "zz-hidden"], json!([])),
    );
    let p = dir.join("cli.json");
    let o = cli(&["priorities-report".as_ref(), p.as_os_str()]);
    assert!(o.status.success());
    let out: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(out["contract"], "portfolio-priorities-report-v1");
    assert_eq!(out["report"]["ranking"].as_array().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One raw HTTP request to the loopback server; returns the whole response.
fn http(port: u16, request: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// Start `workbench-serve` on a free port with the synthetic fixture. Returns the child, the port, the
/// token it showed on stderr, and the stdout line.
fn launch(db: &Path, policy: &Path) -> (std::process::Child, u16, String, String) {
    use std::io::BufRead;
    let mut child = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
        .args([
            "workbench-serve".as_ref(),
            db.as_os_str(),
            "reg".as_ref(),
            policy.as_os_str(),
            "0".as_ref(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let hello: Value = serde_json::from_str(&line).unwrap();
    let url = hello["listening"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let port: u16 = url
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches('/')
        .parse()
        .unwrap();
    let mut shown = String::new();
    std::io::BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut shown)
        .unwrap();
    let token = shown
        .split(": ")
        .nth(1)
        .unwrap_or_else(|| panic!("no token line: {shown}"))
        .trim()
        .to_string();
    (child, port, token, line)
}

fn basic(user: &str, password: &str) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    format!("{user}:{password}")
        .as_bytes()
        .chunks(3)
        .flat_map(|c| {
            let n = c.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - c.len()));
            (0..4).map(move |i| {
                if i <= c.len() {
                    char::from(A[(n >> (18 - 6 * i) & 63) as usize])
                } else {
                    '='
                }
            })
        })
        .collect()
}

#[test]
fn the_loopback_server_is_read_only_checks_host_and_origin_and_rereads_the_policy_each_request() {
    let dir = std::env::temp_dir().join(format!("wb-srv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let policy = dir.join("srv.policy.json");
    std::fs::write(&policy, serde_json::to_string(&sources).unwrap()).unwrap();
    // Not a number, or a host:port that would bind elsewhere, is refused before anything listens.
    for bad in ["0.0.0.0:80", "http", "70000"] {
        let o = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"))
            .args([
                "workbench-serve".as_ref(),
                db.as_os_str(),
                "reg".as_ref(),
                policy.as_os_str(),
                bad.as_ref(),
            ])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{bad}");
    }
    let (mut child, port, token, hello_line) = launch(&db, &policy);
    assert!(hello_line.contains("\"read_only\":true"), "{hello_line}");
    // The token is shown once on stderr only: the machine-readable stdout line never carries it.
    assert!(!hello_line.contains(&token), "{hello_line}");
    assert_eq!(token.len(), 64);
    // Every request below carries the right credential unless a case says otherwise.
    let auth = format!("Authorization: Basic {}", basic("operator", &token));
    let anon = http;
    let http = |port: u16, req: &str| {
        anon(
            port,
            &req.replacen("\r\n\r\n", &format!("\r\n{auth}\r\n\r\n"), 1),
        )
    };
    let get = |extra: &str| {
        http(
            port,
            &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}\r\n"),
        )
    };
    let ok = get("");
    assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok:.200}");
    assert!(
        ok.contains("Cache-Control: no-store") && ok.contains("X-Content-Type-Options: nosniff")
    );
    assert!(
        !ok.to_lowercase().contains("access-control-"),
        "no CORS headers"
    );
    assert!(ok.contains("default-src 'none'") && !ok.contains("/*BUNDLE*/"));
    let wide = bundle(&ok);
    assert_eq!(wide["projects"].as_array().unwrap().len(), 2);
    // The local names a browser may use are accepted; a foreign Host or Origin, or none, is refused.
    let named = http(
        port,
        &format!("GET /index.html HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"),
    );
    assert!(named.starts_with("HTTP/1.1 200"));
    for (what, req) in [
        (
            "foreign host",
            "GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_string(),
        ),
        ("no host", "GET / HTTP/1.1\r\n\r\n".to_string()),
        (
            "rebound name with the right port",
            format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n"),
        ),
        (
            "two hosts",
            format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: evil.example\r\n\r\n"),
        ),
        (
            "foreign origin",
            format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\n\r\n"
            ),
        ),
    ] {
        let r = http(port, &req);
        assert!(r.starts_with("HTTP/1.1 403"), "{what}: {r:.80}");
        assert!(!r.contains("Portfolio workbench"), "{what} got the page");
    }
    // Read only: any method but GET is refused, and only the page path exists.
    for method in ["POST", "PUT", "DELETE", "PATCH"] {
        let r = http(
            port,
            &format!("{method} / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"),
        );
        assert!(
            r.starts_with("HTTP/1.1 405") && r.contains("Allow: GET"),
            "{method}"
        );
    }
    let r = http(
        port,
        &format!("GET /../etc/passwd HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert!(r.starts_with("HTTP/1.1 404"));
    let r = http(
        port,
        &format!("GET /?x=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert!(r.starts_with("HTTP/1.1 404"));
    assert!(http(port, "garbage\r\n\r\n").starts_with("HTTP/1.1 400"));
    // The policy is read again on every request: narrow it and the very next answer shrinks, with
    // no trace of what was removed.
    let narrow = without_repo_two(&sources);
    std::fs::write(&policy, serde_json::to_string(&narrow).unwrap()).unwrap();
    let after = get("");
    assert!(after.starts_with("HTTP/1.1 200"));
    assert_eq!(bundle(&after)["projects"].as_array().unwrap().len(), 1);
    assert!(!after.contains("repo-gh-2"));
    // A policy that no longer parses is an error response that leaks nothing, not a stale page.
    std::fs::write(&policy, "not json").unwrap();
    let broken = get("");
    assert!(broken.starts_with("HTTP/1.1 500"), "{broken:.80}");
    assert!(
        !broken.contains("repo-gh-1") && !broken.contains(&policy.to_string_lossy().to_string())
    );
    // The token: without a correct, single credential nothing is served and no page is built. The policy
    // is still broken here, so a 500 instead of a 401 would show that a build was attempted.
    let host = format!("Host: 127.0.0.1:{port}");
    let wrong = format!(
        "Authorization: Basic {}",
        basic("operator", "not-the-token")
    );
    for (what, extra) in [
        ("missing", String::new()),
        ("wrong", format!("{wrong}\r\n")),
        ("duplicate", format!("{auth}\r\n{auth}\r\n")),
        ("right then wrong", format!("{auth}\r\n{wrong}\r\n")),
    ] {
        let r = anon(port, &format!("GET / HTTP/1.1\r\n{host}\r\n{extra}\r\n"));
        assert!(r.starts_with("HTTP/1.1 401"), "{what}: {r:.80}");
        assert!(r.contains("WWW-Authenticate: Basic"), "{what}");
        assert!(!r.contains("Portfolio workbench"), "{what} got the page");
    }
    // Not in the URL either.
    let r = anon(
        port,
        &format!("GET /?token={token} HTTP/1.1\r\n{host}\r\n\r\n"),
    );
    assert!(r.starts_with("HTTP/1.1 401"), "{r:.80}");
    std::fs::write(&policy, serde_json::to_string(&sources).unwrap()).unwrap();
    // A restart makes a new token, and the previous launch's token is refused by the new server.
    child.kill().unwrap();
    let _ = child.wait();
    let (mut second, port2, token2, _) = launch(&db, &policy);
    assert_ne!(token, token2);
    let request = |tok: &str| {
        format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nAuthorization: Basic {}\r\n\r\n",
            basic("operator", tok)
        )
    };
    assert!(anon(port2, &request(&token)).starts_with("HTTP/1.1 401"));
    assert!(anon(port2, &request(&token2)).starts_with("HTTP/1.1 200"));
    second.kill().unwrap();
    let _ = second.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_board_directory_marks_visible_repositories_it_does_not_list_unassigned() {
    let dir = std::env::temp_dir().join(format!("wb-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (db, sources) = publish(&dir, true);
    let page_for = |name: &str, body: Value, grant: &[SourceRef]| {
        put(&dir, &format!("{name}.json"), &body);
        let m = manifest(
            &dir,
            name,
            json!([{"id": "board", "label": "Board </script><b>", "kind": "directory", "path": format!("{name}.json")}]),
        );
        build_with(&dir, &db, grant, name, Some(&m))
    };
    // The board's own `board_projects` shape: repos by short name, several projects per repository.
    let board = |projects: Value| json!({"count": 0, "projects": projects, "status": {}});
    let slugs = |v: Value| json!({"repo_flags": v});
    let mut listed = board(json!({
        "alpha": {"default_repo": "r1", "repos": {"R1": [], "board-only": []}},
        "alpha-docs": {"default_repo": "r1", "repos": {"r1": ["docs"]}},
        "only-for-hidden": {"default_repo": "r2", "repos": {"r2": []}}
    }));
    // Only r1 carries an owner on the board (`repo_flags`); r2 is an ownerless name.
    listed["repo_flags"] =
        slugs(json!({"alpha": [{"repo": "R1", "slug": "O/r1", "state": "archived"}]}))
            ["repo_flags"]
            .clone();
    let (o, page) = page_for("a", listed.clone(), &sources);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let u = &bundle(&page)["unassigned"];
    assert_eq!(u["source"], "board");
    assert_eq!(
        u["repositories"],
        json!([
            {"repository": "o/r1", "state": "assigned", "projects": ["alpha", "alpha-docs"]},
            {"repository": "o/r2", "state": "unverified", "projects": ["only-for-hidden"]}
        ])
    );
    assert!(
        !page.contains("board-only"),
        "the board's own list is not copied"
    );
    assert!(!page.contains("</script><b>"));
    // A repository the board does not list is unassigned, never assigned by PI.
    let (_, page) = page_for(
        "b",
        board(json!({"alpha": {"repos": {"r1": []}}})),
        &sources,
    );
    assert_eq!(
        bundle(&page)["unassigned"]["repositories"][1],
        json!({"repository": "o/r2", "state": "unassigned"})
    );
    // The same name under another owner is not the board's repository (the board's slug says so).
    let mut other = listed.clone();
    other["repo_flags"] =
        slugs(json!({"alpha": [{"repo": "R1", "slug": "elsewhere/r1", "state": "archived"}]}))
            ["repo_flags"]
            .clone();
    let (_, page) = page_for("d", other, &sources);
    assert_eq!(
        bundle(&page)["unassigned"]["repositories"][0],
        json!({"repository": "o/r1", "state": "unassigned"})
    );
    // A repository outside the registry grant leaves no trace (D43), nor does its project.
    let (_, page) = page_for("c", listed, &without_repo_two(&sources));
    assert!(!page.contains("o/r2") && !page.contains("only-for-hidden"));
    // No directory source: null, never "everything unassigned". Default behaviour is unchanged.
    let (_, plain) = build(&dir, &db, &sources, "none");
    assert!(bundle(&plain)["unassigned"].is_null());
    // A malformed or shapeless directory is refused with no page, never read as an empty board.
    for (n, body) in [
        ("x1", json!({"not": "a board"})),
        ("x2", json!([])),
        ("x3", json!({"projects": {"a": {"default_repo": "x"}}})),
    ] {
        let (o, page) = page_for(n, body, &sources);
        assert_ne!(o.status.code(), Some(0), "{n}");
        assert!(page.is_empty(), "{n}");
    }
}

#[cfg(unix)] // runs scripts/knowledge_feed.sh
#[test]
fn feed_script_turns_saved_exports_into_a_knowledge_view() {
    let dir = std::env::temp_dir().join(format!("wb-feed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let k = dir.join("exports/knowledge/open");
    std::fs::create_dir_all(&k).unwrap();
    std::fs::create_dir_all(dir.join("exports/memory")).unwrap();
    std::fs::copy(EXPORT, k.join("conversations.json")).unwrap();
    std::fs::write(k.join("note.md"), "# Note\n\nA saved note.\n").unwrap();
    std::fs::copy(SEARCH, dir.join("exports/memory/notes.json")).unwrap();
    let (db, _) = publish(&dir, true);
    let policy = r#"{"contract":"portfolio-read-policy-v2","sources":[],"knowledge_scopes":["open"],"memory_scopes":["notes"]}"#;
    let pp = dir.join("feed.policy.json");
    std::fs::write(&pp, policy).unwrap();
    let run = |ex: &str| {
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/knowledge_feed.sh"
        ))
        .args([
            env!("CARGO_BIN_EXE_portfolio-cli"),
            pp.to_str().unwrap(),
            dir.join(ex).to_str().unwrap(),
            dir.join("out").to_str().unwrap(),
        ])
        .output()
        .unwrap()
    };
    let o = run("exports");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let (_, page) = build_policy(
        &dir,
        &db,
        policy,
        "feed",
        Some(&dir.join("out/knowledge.sources.json")),
    );
    let b = bundle(&page);
    assert_eq!(b["knowledge"]["documents"]["scopes"][0]["scope"], "open");
    assert!(!b["knowledge"]["memories"]["listing"]["memories"]
        .as_array()
        .unwrap()
        .is_empty());
    // Two memory files cannot both be the one memory source: refused, not guessed.
    std::fs::copy(SEARCH, dir.join("exports/memory/other.json")).unwrap();
    assert!(!run("exports").status.success());
    // Missing export directory: an empty manifest, so the view stays honestly empty.
    std::fs::create_dir_all(dir.join("none")).unwrap();
    assert!(run("none").status.success());
    let m = std::fs::read_to_string(dir.join("out/knowledge.sources.json")).unwrap();
    assert!(m.contains(r#""sources":[]"#));
}

#[cfg(unix)] // runs scripts/knowledge_feed.sh
#[test]
fn feed_script_keeps_last_good_output_on_failure_and_never_writes_through_links() {
    let dir = std::env::temp_dir().join(format!("wb-feed2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ex = dir.join("exports");
    let out = dir.join("out");
    std::fs::create_dir_all(ex.join("knowledge/open")).unwrap();
    std::fs::create_dir_all(ex.join("memory")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::copy(EXPORT, ex.join("knowledge/open/conversations.json")).unwrap();
    std::fs::copy(SEARCH, ex.join("memory/notes.json")).unwrap();
    let pp = dir.join("p.json");
    std::fs::write(&pp, r#"{"contract":"portfolio-read-policy-v2","sources":[],"knowledge_scopes":["open"],"memory_scopes":["notes"]}"#).unwrap();
    // An output name that links to an input must be replaced, not written through.
    let input = ex.join("memory/notes.json");
    let before = std::fs::read(&input).unwrap();
    std::os::unix::fs::symlink(&input, out.join("memory.json")).unwrap();
    let run = || {
        Command::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/knowledge_feed.sh"
        ))
        .args([
            env!("CARGO_BIN_EXE_portfolio-cli"),
            pp.to_str().unwrap(),
            ex.to_str().unwrap(),
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap()
    };
    assert!(run().status.success());
    assert_eq!(std::fs::read(&input).unwrap(), before, "input untouched");
    assert!(!out.join("memory.json").is_symlink());
    assert!(
        !out.join("knowledge.db").exists(),
        "all-scope database is not published"
    );
    let good = std::fs::read(out.join("memory.json")).unwrap();
    // A malformed memory export fails the run and leaves the previous generation intact.
    std::fs::write(&input, "not json").unwrap();
    assert!(!run().status.success());
    assert_eq!(std::fs::read(out.join("memory.json")).unwrap(), good);
    assert!(std::fs::read_dir(&out).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".stage")));
}
