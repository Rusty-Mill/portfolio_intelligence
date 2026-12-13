use portfolio_adapters::directory_file::FileDirectory;
use portfolio_app::project_directory::{assign, Assignment, DirectoryEntry, ProjectDirectory};
use std::path::PathBuf;

fn fixture() -> FileDirectory {
    FileDirectory(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project-directory.json"),
    )
}

fn repos(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

#[test]
fn assigns_listed_and_marks_unknown_unassigned() {
    let out = assign(
        &fixture(),
        &repos(&["example/alpha-core", "example/beta", "example/stray"]),
    )
    .unwrap();
    assert_eq!(
        out[0].assignment,
        Assignment::Assigned {
            project: "alpha".into()
        }
    );
    assert_eq!(
        out[1].assignment,
        Assignment::Assigned {
            project: "beta".into()
        }
    );
    assert_eq!(out[2].assignment, Assignment::Unassigned);
}

#[test]
fn match_ignores_case_and_keeps_callers_id() {
    let out = assign(&fixture(), &repos(&["EXAMPLE/Alpha-Core"])).unwrap();
    assert_eq!(out[0].repository, "EXAMPLE/Alpha-Core");
    assert_eq!(
        out[0].assignment,
        Assignment::Assigned {
            project: "alpha".into()
        }
    );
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
fn malformed_and_unknown_fields_are_refused() {
    let dir = std::env::temp_dir().join(format!("pi-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, body) in [
        ("bad.json", "not json"),
        ("extra.json", r#"[{"project":"a","repositories":[],"x":1}]"#),
    ] {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        assert!(FileDirectory(p).entries().is_err(), "{name}");
    }
}

struct Fixed(Vec<DirectoryEntry>);
impl ProjectDirectory for Fixed {
    fn entries(
        &self,
    ) -> Result<Vec<DirectoryEntry>, portfolio_app::project_directory::DirectoryUnavailable> {
        Ok(self.0.clone())
    }
}

#[test]
fn repository_under_two_projects_is_refused() {
    let e = |p: &str| DirectoryEntry {
        project: p.into(),
        repositories: vec!["example/x".into()],
    };
    assert!(assign(&Fixed(vec![e("a"), e("b")]), &repos(&["example/x"])).is_err());
    // the same project listing it twice is not a contradiction
    assert!(assign(&Fixed(vec![e("a"), e("a")]), &repos(&["example/x"])).is_ok());
}
