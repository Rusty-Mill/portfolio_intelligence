//! #1719 slice 3: the read-only agent tools over both graph layers, with the reader's grant applied.
use portfolio_app::code_graph::{self, ProvState, Provenance, SourceBundle, Tool};
use portfolio_app::impact_graph::{self, Bundle, BundleFile, BundleRepo};
use portfolio_app::impact_tools::*;
use serde_json::{json, Value};

const AT: &str = "2026-12-07T00:00:00Z";
const L1: &str = include_str!("../../../fixtures/impact/bundle.json");
const L2: &str = include_str!("../../../fixtures/code/bundle.json");

fn file(path: &str, text: &str) -> BundleFile {
    BundleFile {
        path: path.into(),
        blob_id: format!("blob:{path}"),
        text: text.into(),
    }
}

/// The Layer 1 fixture plus a `mini` repository whose packages match the Layer 2 fixture's files.
fn loaded() -> Loaded {
    let mut b: Bundle = serde_json::from_str(L1).unwrap();
    b.repositories.push(BundleRepo {
        repository_id: "mini".into(),
        commit: "c1".into(),
        paths: ["crates/mini-core/Cargo.toml", "crates/mini-core/src/util.rs", "crates/mini-cli/Cargo.toml", "crates/mini-cli/src/main.rs"]
            .map(String::from)
            .into(),
        manifests: vec![
            file("crates/mini-core/Cargo.toml", "[package]\nname = \"mini-core\"\n"),
            file(
                "crates/mini-cli/Cargo.toml",
                "[package]\nname = \"mini-cli\"\n[dependencies]\nmini-core = { path = \"../mini-core\" }\n",
            ),
        ],
    });
    let code: SourceBundle = serde_json::from_str(L2).unwrap();
    Loaded {
        graph: Some(impact_graph::build(&b, AT).unwrap()),
        code: vec![code_graph::build(
            &SourceBundle {
                repository_id: "mini".into(),
                ..code
            },
            AT,
        )
        .unwrap()],
    }
}
fn all(_: &str) -> bool {
    true
}
fn ok(name: &str, args: Value, l: &Loaded, allow: &dyn Fn(&str) -> bool) -> Value {
    call(name, &args, l, allow).unwrap_or_else(|e| panic!("{name}: {e}"))
}
fn err(name: &str, args: Value, l: &Loaded, allow: &dyn Fn(&str) -> bool) -> String {
    call(name, &args, l, allow).unwrap_err()
}
fn cur() -> Value {
    json!({"r1": "c1", "r2": "c1", "mini": "c1"})
}
fn strings(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn three_read_only_tools_are_listed_with_closed_schemas() {
    let specs = tool_specs();
    let names: Vec<_> = specs.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["impact", "callers", "change_impact"]);
    assert!(specs
        .iter()
        .all(|t| t["inputSchema"]["additionalProperties"] == false));
}

#[test]
fn impact_answers_like_the_graph_and_reports_freshness() {
    let l = loaded();
    let a = ok(
        "impact",
        json!({"repository_id": "r1", "package": "vn-core", "current": cur()}),
        &l,
        &all,
    );
    let reached: Vec<_> = a["reached"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["package"].as_str().unwrap())
        .collect();
    assert!(reached.contains(&"vn-app") && reached.contains(&"consumer"));
    assert_eq!(a["built_from"][0]["freshness"], "fresh");
    let unchecked = ok(
        "impact",
        json!({"repository_id": "r2", "package": "consumer"}),
        &l,
        &all,
    );
    assert_eq!(
        (
            unchecked["complete"].clone(),
            unchecked["built_from"][0]["freshness"].clone()
        ),
        (false.into(), "unchecked".into())
    );
}

#[test]
fn a_hidden_repository_is_indistinguishable_from_one_that_does_not_exist() {
    let l = loaded();
    let only = |r: &str| r == "r1";
    let hidden = err(
        "impact",
        json!({"repository_id": "r2", "package": "consumer"}),
        &l,
        &only,
    );
    let absent = err(
        "impact",
        json!({"repository_id": "nope", "package": "consumer"}),
        &l,
        &only,
    );
    assert_eq!(hidden.replace("r2", "X"), absent.replace("nope", "X"));
    // the visible part of the graph answers, with no count, name or hint of what is hidden
    let a = ok(
        "impact",
        json!({"repository_id": "r1", "package": "vn-core", "current": cur()}),
        &l,
        &only,
    );
    let text = a.to_string();
    for trace in ["r2", "consumer", "mini"] {
        assert!(!text.contains(trace), "{trace} leaked: {text}");
    }
    assert!(a["built_from"]
        .as_array()
        .unwrap()
        .iter()
        .all(|b| b["repository_id"] == "r1"));
    let none = |_: &str| false;
    assert!(call(
        "impact",
        &json!({"repository_id": "r1", "package": "vn-core"}),
        &l,
        &none
    )
    .is_err());
}

#[test]
fn callers_search_every_readable_repository_and_hide_the_rest() {
    let l = loaded();
    let a = ok(
        "callers",
        json!({"symbol": "Shape::new", "current": cur()}),
        &l,
        &all,
    );
    assert_eq!(
        a["results"][0]["matches"][0]["related"][0]["path"],
        "mini_cli::main"
    );
    assert_eq!(a["results"][0]["freshness"], "fresh");
    let callees = ok(
        "callers",
        json!({"symbol": "describe", "direction": "callees", "repository_id": "mini"}),
        &l,
        &all,
    );
    assert_eq!(
        callees["results"][0]["matches"][0]["related"][0]["path"],
        "mini_core::util::label"
    );
    let hidden = err(
        "callers",
        json!({"symbol": "Shape::new"}),
        &l,
        &|r: &str| r == "r1",
    );
    let absent = err(
        "callers",
        json!({"symbol": "Nothing::here"}),
        &l,
        &|r: &str| r == "r1",
    );
    assert_eq!(
        hidden.replace("Shape::new", "S"),
        absent.replace("Nothing::here", "S")
    );
    assert!(!hidden.contains("mini"));
}

#[test]
fn change_impact_follows_callers_and_dependent_packages() {
    let l = loaded();
    let a = ok(
        "change_impact",
        json!({"repository_id": "mini", "paths": ["crates/mini-core/src/util.rs"], "current": cur()}),
        &l,
        &all,
    );
    let code = &a["code"];
    let changed = strings(code, "changed_symbols");
    assert!(
        changed.contains(&"mini_core::util::label".to_string())
            && changed.contains(&"mini_core::util::inner::round".to_string())
    );
    let hops = |p: &str| {
        code["affected"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["path"] == p)
            .map(|x| x["hops"].clone())
    };
    assert_eq!(hops("mini_core::describe"), Some(1.into()));
    assert_eq!(hops("mini_cli::main"), Some(1.into()));
    assert_eq!(hops("mini_core::shapes::Shape::new"), Some(2.into()));
    let deps = a["packages"]["dependents"].as_array().unwrap();
    assert_eq!(strings(&a["packages"], "changed_packages"), ["mini-core"]);
    assert_eq!(
        (deps[0]["package"].clone(), deps[0]["certain"].clone()),
        ("mini-cli".into(), true.into())
    );
    assert!(!a["packages"]["built_from"].as_array().unwrap().is_empty());
    assert!(a["unmatched_paths"].as_array().unwrap().is_empty());
    // one hop reaches fewer symbols
    let shallow = ok(
        "change_impact",
        json!({"repository_id": "mini", "paths": ["crates/mini-core/src/util.rs"], "depth": 1}),
        &l,
        &all,
    );
    assert!(shallow["code"]["affected"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| x["hops"] == 1));
}

#[test]
fn change_impact_names_what_it_could_not_place_and_never_claims_complete_then() {
    let l = loaded();
    let a = ok(
        "change_impact",
        json!({"repository_id": "mini", "paths": ["crates/mini-core/src/util.rs", "README.md", "scripts/x.sh"], "current": cur()}),
        &l,
        &all,
    );
    assert_eq!(
        strings(&a, "unmatched_paths"),
        ["README.md", "scripts/x.sh"]
    );
    assert_eq!(a["complete"], false);
    let stale = ok(
        "change_impact",
        json!({"repository_id": "mini", "paths": ["crates/mini-core/src/util.rs"], "current": {"mini": "c9"}}),
        &l,
        &all,
    );
    assert_eq!(
        (
            stale["code"]["freshness"].clone(),
            stale["code"]["current"].clone()
        ),
        ("stale".into(), "c9".into())
    );
    assert_eq!(stale["complete"], false);
    assert!(!stale["unknown_repositories"].as_array().unwrap().is_empty());
}

#[test]
fn change_impact_respects_the_grant_and_unknown_repositories() {
    let l = loaded();
    let hidden = err(
        "change_impact",
        json!({"repository_id": "mini", "paths": ["a.rs"]}),
        &l,
        &|r: &str| r == "r1",
    );
    let absent = err(
        "change_impact",
        json!({"repository_id": "zzz", "paths": ["a.rs"]}),
        &l,
        &|r: &str| r == "r1",
    );
    assert_eq!(hidden.replace("mini", "X"), absent.replace("zzz", "X"));
    let only_r1 = ok(
        "change_impact",
        json!({"repository_id": "r1", "paths": ["crates/core/src/lib.rs"], "current": cur()}),
        &l,
        &|r: &str| r == "r1",
    );
    assert!(!only_r1.to_string().contains("consumer"));
}

#[test]
fn bad_arguments_are_refused_not_guessed() {
    let l = loaded();
    let bad = [
        ("impact", json!({"repository_id": "r1"})),
        (
            "impact",
            json!({"repository_id": "r1", "package": "p", "extra": 1}),
        ),
        (
            "impact",
            json!({"repository_id": "r1", "package": "p", "direction": "sideways"}),
        ),
        (
            "impact",
            json!({"repository_id": "r1", "package": "p", "current": {"r1": 1}}),
        ),
        ("impact", json!([])),
        ("callers", json!({})),
        ("callers", json!({"symbol": ""})),
        (
            "change_impact",
            json!({"repository_id": "mini", "paths": []}),
        ),
        (
            "change_impact",
            json!({"repository_id": "mini", "paths": [""]}),
        ),
        (
            "change_impact",
            json!({"repository_id": "mini", "paths": ["a.rs"], "depth": 0}),
        ),
        (
            "change_impact",
            json!({"repository_id": "mini", "paths": ["a.rs"], "depth": 6}),
        ),
        (
            "change_impact",
            json!({"repository_id": "mini", "paths": (0..=MAX_PATHS).map(|i| format!("f{i}.rs")).collect::<Vec<_>>()}),
        ),
        ("nope", json!({})),
    ];
    for (name, args) in bad {
        assert!(call(name, &args, &l, &all).is_err(), "{name} {args}");
    }
}

#[test]
fn an_edited_graph_is_refused() {
    let mut l = loaded();
    l.code[0].edges.pop();
    assert!(call("callers", &json!({"symbol": "label"}), &l, &all).is_err());
    let mut l = loaded();
    l.graph.as_mut().unwrap().edges.pop();
    assert!(call(
        "impact",
        &json!({"repository_id": "r1", "package": "vn-core"}),
        &l,
        &all
    )
    .is_err());
}

#[test]
fn one_layer_alone_is_never_complete_and_the_missing_one_is_named() {
    let mut full = loaded();
    // Only `mini`, so nothing unrelated in the fixture graph can keep the answer incomplete.
    full.graph = full
        .graph
        .as_ref()
        .map(|g| impact_graph::restrict(g, &|r| r == "mini"));
    let args = json!({"repository_id": "mini", "paths": ["crates/mini-core/src/util.rs"], "current": {"mini": "c1"}});
    let both = ok("change_impact", args.clone(), &full, &all);
    assert_eq!(both["complete"], true, "{both:#}");
    assert!(both["missing_layers"].as_array().unwrap().is_empty());

    let code_only = Loaded {
        graph: None,
        code: full.code.clone(),
    };
    let a = ok("change_impact", args.clone(), &code_only, &all);
    assert_eq!(a["complete"], false);
    assert_eq!(a["missing_layers"], json!(["packages"]));

    let graph_only = Loaded {
        graph: full.graph.clone(),
        code: vec![],
    };
    let a = ok("change_impact", args, &graph_only, &all);
    assert_eq!(a["complete"], false);
    assert_eq!(a["missing_layers"], json!(["code"]));
}

fn repo(id: &str, name: &str, dep: Option<&str>) -> BundleRepo {
    let deps = dep.map_or(String::new(), |d| format!("[dependencies]\n{d} = \"1\"\n"));
    BundleRepo {
        repository_id: id.into(),
        commit: "c1".into(),
        paths: vec!["Cargo.toml".into()],
        manifests: vec![file(
            "Cargo.toml",
            &format!("[package]\nname = \"{name}\"\n{deps}"),
        )],
    }
}

#[test]
fn a_hidden_package_name_does_not_change_what_a_reader_sees_or_its_digest() {
    let bundle = |repos: Vec<BundleRepo>| Bundle {
        repositories: repos,
        ..serde_json::from_str(L1).unwrap()
    };
    let only_a = impact_graph::build(&bundle(vec![repo("a", "app", Some("foo"))]), AT).unwrap();
    // A hidden repository publishes `foo`: the full graph links a -> foo by name.
    let full = impact_graph::build(
        &bundle(vec![repo("a", "app", Some("foo")), repo("b", "foo", None)]),
        AT,
    )
    .unwrap();
    assert_ne!(full.digest, only_a.digest);
    let seen = impact_graph::restrict(&full, &|r| r == "a");
    assert_eq!(seen.digest, only_a.digest);
    assert_eq!(seen.edges, only_a.edges);
}

#[test]
fn schemas_advertise_what_the_parser_enforces() {
    let l = loaded();
    for spec in tool_specs() {
        let current = &spec["inputSchema"]["properties"]["current"];
        assert_eq!(
            current["type"], "object",
            "{}: current is a repository-to-commit map",
            spec["name"]
        );
    }
    let change = tool_specs()
        .into_iter()
        .find(|t| t["name"] == "change_impact")
        .unwrap();
    assert_eq!(change["inputSchema"]["properties"]["paths"]["minItems"], 1);
    // A bare commit string is refused, as advertised.
    let e = err(
        "impact",
        json!({"repository_id": "r1", "package": "x", "current": "c1"}),
        &l,
        &all,
    );
    assert!(e.contains("current"), "{e}");
    // So is an empty path list.
    err(
        "change_impact",
        json!({"repository_id": "mini", "paths": []}),
        &l,
        &all,
    );
}

#[test]
fn change_impact_never_calls_a_scip_graph_complete_and_an_unbound_one_is_never_fresh() {
    let with = |state| {
        let mut l = loaded();
        l.code[0].provenance = Some(Provenance {
            state,
            tool: Tool {
                name: "rust-analyzer".into(),
                version: "1.99.1".into(),
            },
            index_sha256: "x".into(),
            produced_by: None,
            produced_at: None,
        });
        l.code[0].digest = l.code[0].compute_digest();
        ok(
            "change_impact",
            json!({"repository_id": "mini", "paths": ["crates/mini-core/src/util.rs"], "current": cur()}),
            &l,
            &all,
        )
    };
    let unbound = with(ProvState::Unbound);
    assert_eq!(unbound["code"]["freshness"], "unchecked");
    assert_eq!(unbound["code"]["provenance"]["state"], "unbound");
    assert_eq!(unbound["complete"], false);
    let attested = with(ProvState::Attested);
    assert_eq!(attested["code"]["freshness"], "fresh");
    assert_eq!(attested["code"]["provenance"]["state"], "attested");
    assert_eq!(attested["complete"], false);
}
