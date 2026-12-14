use portfolio_adapters::directory_file::FileDirectory;
use portfolio_app::project_directory::{assign, parse, Assignment, ProjectDirectory};
use std::path::PathBuf;

fn fixture() -> FileDirectory {
    FileDirectory(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project-directory.json"),
    )
}

fn repos(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

fn projects(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn assigned(names: &[&str]) -> Assignment {
    Assignment::Assigned {
        projects: projects(names),
    }
}

fn unverified(names: &[&str]) -> Assignment {
    Assignment::Unverified {
        projects: projects(names),
    }
}

#[test]
fn a_matching_board_slug_assigns_and_an_unknown_repository_is_unassigned() {
    let out = assign(&fixture(), &repos(&["EXAMPLE/Beta", "example/stray"])).unwrap();
    assert_eq!(out[0].assignment, assigned(&["beta"]));
    assert_eq!(out[0].repository, "EXAMPLE/Beta", "the caller's id is kept");
    assert_eq!(out[1].assignment, Assignment::Unassigned);
}

#[test]
fn a_board_slug_naming_another_owner_is_a_different_repository() {
    let out = assign(&fixture(), &repos(&["other/beta"])).unwrap();
    assert_eq!(out[0].assignment, Assignment::Unassigned);
}

#[test]
fn an_ownerless_board_name_is_unverified_never_assigned() {
    let out = assign(
        &fixture(),
        &repos(&["example/alpha-ui", "other/alpha-core", "example/alpha-core"]),
    )
    .unwrap();
    assert_eq!(out[0].assignment, unverified(&["alpha"]));
    // Both owners get the same answer: a lone visible candidate is not claimed either.
    assert_eq!(out[1].assignment, unverified(&["alpha", "alpha-docs"]));
    assert_eq!(out[2].assignment, out[1].assignment);
}

#[test]
fn rebuild_is_byte_identical() {
    let ids = repos(&["example/beta", "example/stray", "example/alpha-ui"]);
    let a = serde_json::to_vec(&assign(&fixture(), &ids).unwrap()).unwrap();
    let b = serde_json::to_vec(&assign(&fixture(), &ids).unwrap()).unwrap();
    assert_eq!(a, b);
}

#[test]
fn missing_file_is_unavailable_not_empty() {
    let d = FileDirectory(PathBuf::from("/nonexistent/directory.json"));
    assert!(d.entries().is_err());
    assert!(assign(&d, &repos(&["example/beta"])).is_err());
}

#[test]
fn malformed_or_shapeless_answers_are_refused() {
    for body in [
        "not json",
        "[]",
        "{}",
        r#"{"projects": []}"#,
        r#"{"projects": {"a": {"default_repo": "x"}}}"#,
        r#"{"projects": {}, "repo_flags": []}"#,
    ] {
        assert!(parse(body.as_bytes()).is_err(), "{body}");
    }
    // An empty but well-formed board is a real, empty list.
    assert!(parse(br#"{"projects": {}}"#).unwrap().is_empty());
}

#[test]
fn contradictory_board_slugs_for_one_name_give_no_definitive_assignment() {
    let board = br#"{"projects": {"a": {"repos": {"x": []}}},
        "repo_flags": {"a": [{"repo": "x", "slug": "one/x"}, {"repo": "X", "slug": "two/x"}]}}"#;
    let entries = parse(board).unwrap();
    for id in ["one/x", "two/x", "three/x"] {
        let out = assign(&entries, &repos(&[id])).unwrap();
        assert_eq!(out[0].assignment, unverified(&["a"]), "{id}");
    }
    // Repeating the same slug is not a contradiction.
    let same = br#"{"projects": {"a": {"repos": {"x": []}}},
        "repo_flags": {"a": [{"repo": "x", "slug": "one/x"}], "b": [{"repo": "x", "slug": "One/X"}]}}"#;
    let out = assign(&parse(same).unwrap(), &repos(&["one/x", "two/x"])).unwrap();
    assert_eq!(out[0].assignment, assigned(&["a"]));
    assert_eq!(out[1].assignment, Assignment::Unassigned);
}
