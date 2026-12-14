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

fn projects(names: &[&str]) -> Assignment {
    Assignment::Assigned {
        projects: names.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn assigns_listed_and_marks_unknown_unassigned() {
    let out = assign(
        &fixture(),
        &repos(&["example/alpha-ui", "example/beta", "example/stray"]),
    )
    .unwrap();
    assert_eq!(out[0].assignment, projects(&["alpha"]));
    assert_eq!(out[1].assignment, projects(&["beta"]));
    assert_eq!(out[2].assignment, Assignment::Unassigned);
}

#[test]
fn a_repository_held_by_several_projects_lists_all_of_them() {
    let out = assign(&fixture(), &repos(&["example/alpha-core"])).unwrap();
    assert_eq!(out[0].assignment, projects(&["alpha", "alpha-docs"]));
}

#[test]
fn match_ignores_owner_and_case_and_keeps_callers_id() {
    let out = assign(&fixture(), &repos(&["Other/Alpha-Core"])).unwrap();
    assert_eq!(out[0].repository, "Other/Alpha-Core");
    assert_eq!(out[0].assignment, projects(&["alpha", "alpha-docs"]));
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
    ] {
        assert!(parse(body.as_bytes()).is_err(), "{body}");
    }
    // An empty but well-formed board is a real, empty list.
    assert!(parse(br#"{"projects": {}}"#).unwrap().is_empty());
}
