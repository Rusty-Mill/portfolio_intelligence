//! `board-directory-fetch` through the real binary with a stand-in `curl`: recorded answers only, no
//! network, no token of anyone's (#1718, D168).
#![cfg(unix)]
use std::{os::unix::fs::PermissionsExt, path::Path, process::Command};

const TOKEN: &str = "synthetic-board-token";
const BODY: &str = r#"{"projects":{"alpha":{"default_repo":"r","repos":{"r":[]}}}}"#;
/// What is saved: rebuilt from the fields PI reads, not the board's bytes.
const SAVED: &str = r#"{"projects":{"alpha":{"repos":{"r":[]}}},"repo_flags":{}}"#;

fn fake_curl(dir: &Path, status: u16, body: &str) -> std::path::PathBuf {
    let canned = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\r\n{body}");
    std::fs::write(dir.join("canned"), canned).unwrap();
    let program = dir.join("curl");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\ncat >/dev/null\ncat '{}/canned'\n",
            dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}
fn run(dir: &Path, curl: &Path, env: &[(&str, &str)]) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_portfolio-cli"));
    c.args([
        "board-directory-fetch",
        dir.join("out.json").to_str().unwrap(),
    ])
    .env_remove("MILL_BOARD_URL")
    .env_remove("MILL_BOARD_TOKEN")
    .env("PORTFOLIO_CURL", curl);
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().unwrap()
}
const SET: [(&str, &str); 2] = [
    ("MILL_BOARD_URL", "https://board.example.test"),
    ("MILL_BOARD_TOKEN", TOKEN),
];
fn text(o: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn saves_the_answer_and_a_failed_run_keeps_the_previous_file() {
    let dir = std::env::temp_dir().join(format!("board-fetch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let o = run(&dir, &fake_curl(&dir, 200, BODY), &SET);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        std::fs::read_to_string(dir.join("out.json")).unwrap(),
        SAVED
    );
    assert!(!text(&o).contains(TOKEN));
    for (status, body) in [
        (401, BODY),
        (200, "not a board"),
        (200, r#"{"projects": []}"#),
        (200, &format!(r#"{{"projects":{{}},"t":"{TOKEN}"}}"#)),
        (
            200,
            &format!(r#"{{"projects":{{}},"t":"\u0073{}"}}"#, &TOKEN[1..]),
        ),
    ] {
        let o = run(&dir, &fake_curl(&dir, status, body), &SET);
        assert!(!o.status.success(), "{status} {body}");
        let t = text(&o);
        assert!(
            !t.contains(TOKEN) && !t.contains("board.example.test"),
            "{t}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("out.json")).unwrap(),
            SAVED
        );
    }
}

#[test]
fn refuses_without_both_variables_or_with_a_non_https_url() {
    let dir = std::env::temp_dir().join(format!("board-fetch-env-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let curl = fake_curl(&dir, 200, BODY);
    assert!(!run(&dir, &curl, &SET[..1]).status.success());
    assert!(!run(&dir, &curl, &SET[1..]).status.success());
    for bad in [
        "http://board.example.test",
        "http://localhost:8787",
        "http://127.0.0.1.evil.test",
    ] {
        let http = [("MILL_BOARD_URL", bad), SET[1]];
        assert!(!run(&dir, &curl, &http).status.success(), "{bad}");
    }
    assert!(!dir.join("out.json").exists());
    // Plain http to a literal loopback address is allowed (D170).
    let ok = [("MILL_BOARD_URL", "http://127.0.0.1:8787"), SET[1]];
    let o = run(&dir, &curl, &ok);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        std::fs::read_to_string(dir.join("out.json")).unwrap(),
        SAVED
    );
}

#[test]
fn a_hidden_duplicate_echo_is_not_written_to_disk() {
    let dir = std::env::temp_dir().join(format!("board-fetch-dup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let body = format!(
        r#"{{"projects":{{"alpha":{{"repos":{{"r":[]}}}}}},"x":"\u0073{}","x":"harmless"}}"#,
        &TOKEN[1..]
    );
    let o = run(&dir, &fake_curl(&dir, 200, &body), &SET);
    assert!(o.status.success(), "{}", text(&o));
    let saved = std::fs::read_to_string(dir.join("out.json")).unwrap();
    assert_eq!(saved, SAVED);
    assert!(!saved.contains(TOKEN) && !saved.contains("harmless"));
}
