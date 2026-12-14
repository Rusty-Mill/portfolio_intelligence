//! The board POST on the real curl process boundary with a stand-in `curl` script (#1718, D168): argv,
//! stdin, environment and exit status, with no network or TLS.
#![cfg(unix)]
use portfolio_adapters::github::CurlTransport;
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard,
    },
};

const TOKEN: &str = "synthetic-board-token";
const URL: &str = "https://board.example.test/api/board_projects";
const OK: &str = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"projects\":{}}";

/// Tests share one process: a fork while another test holds the script's write fd makes exec fail
/// with "text file busy", so each `Fake` holds this lock for its whole life.
static SERIAL: Mutex<()> = Mutex::new(());

struct Fake(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);
impl Fake {
    fn new(canned: &str, exit: i32) -> Self {
        let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "board-curl-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("canned"), canned).unwrap();
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{d}/argv'\ncat > '{d}/stdin'\nenv > '{d}/env'\ncat '{d}/canned'\nexit {exit}\n",
            d = dir.display()
        );
        let program = dir.join("curl");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir, guard)
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }
    fn post(&self) -> Result<u16, ()> {
        CurlTransport::with_program(self.0.join("curl"))
            .post_empty_object(URL, TOKEN, 1_048_576)
            .map(|r| r.status)
            .map_err(|_| ())
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn posts_the_empty_object_with_the_token_only_on_stdin() {
    let f = Fake::new(OK, 0);
    assert_eq!(f.post(), Ok(200));
    let (argv, stdin) = (f.read("argv"), f.read("stdin"));
    assert!(!argv.contains(TOKEN) && !argv.contains("board.example.test"));
    for flag in [
        "-q",
        "=https",
        "--max-redirs",
        "0",
        "Content-Type: application/json",
    ] {
        assert!(argv.contains(flag), "{flag}");
    }
    assert!(stdin.contains(&format!("Authorization: Bearer {TOKEN}")));
    assert!(stdin.contains(&format!("url = \"{URL}\"")));
    assert!(stdin.contains("request = \"POST\"") && stdin.contains("data = \"{}\""));
}

#[test]
fn the_child_environment_is_cleared() {
    std::env::set_var("MILL_BOARD_TOKEN", TOKEN);
    let f = Fake::new(OK, 0);
    assert_eq!(f.post(), Ok(200));
    let env = f.read("env");
    assert!(!env.contains("MILL_BOARD") && !env.contains(TOKEN), "{env}");
}

#[test]
fn failures_are_errors_and_unsafe_values_never_reach_curl() {
    assert!(Fake::new(OK, 28).post().is_err(), "timeout");
    assert!(Fake::new(OK, 60).post().is_err(), "tls");
    assert!(Fake::new("garbage", 0).post().is_err(), "no http head");
    let f = Fake::new(OK, 0);
    let t = CurlTransport::with_program(f.0.join("curl"));
    assert!(t.post_empty_object("https://x\"y", TOKEN, 10).is_err());
    assert!(t.post_empty_object(URL, "to\"ken", 10).is_err());
    assert!(
        t.post_empty_object(URL, TOKEN, 3).is_err(),
        "body over the cap"
    );
}

fn proto_of(argv: &str) -> String {
    let lines: Vec<_> = argv.lines().collect();
    let at = lines.iter().position(|l| *l == "--proto").unwrap();
    lines[at + 1].to_string()
}

#[test]
fn plain_http_goes_only_to_a_literal_loopback_address_and_never_through_a_proxy() {
    for url in [
        "http://127.0.0.1:8787/api/board_projects",
        "http://[::1]/api/board_projects",
    ] {
        let f = Fake::new(OK, 0);
        let r = CurlTransport::with_program(f.0.join("curl")).post_empty_object(url, TOKEN, 10_000);
        assert_eq!(r.map(|r| r.status).ok(), Some(200), "{url}");
        let argv = f.read("argv");
        assert_eq!(proto_of(&argv), "=http");
        assert!(argv.lines().any(|l| l == "--noproxy") && argv.lines().any(|l| l == "*"));
        assert!(argv.lines().any(|l| l == "--max-redirs"));
    }
    // https keeps the https-only policy and does not touch proxy settings.
    let f = Fake::new(OK, 0);
    assert_eq!(f.post(), Ok(200));
    let argv = f.read("argv");
    assert_eq!(proto_of(&argv), "=https");
    assert!(!argv.contains("--noproxy"));
    drop(f);
    // Any other plain-http target never reaches curl.
    for url in [
        "http://board.example.test/api/board_projects",
        "http://localhost:8787/api/board_projects",
        "http://127.0.0.1.evil.test/api/board_projects",
        "http://127.0.0.1@evil.test/api/board_projects",
    ] {
        let f = Fake::new(OK, 0);
        let r = CurlTransport::with_program(f.0.join("curl")).post_empty_object(url, TOKEN, 10_000);
        assert!(r.is_err(), "{url}");
        assert!(!f.0.join("argv").exists(), "{url} reached curl");
    }
}
