//! The Mill Board HTTP read (#1718, D168) on scripted transports: recorded answers only, no network.
use portfolio_adapters::board_http::{
    BoardHttp, BoardResponse, BoardToken, BoardTransport, BoardTransportError,
};
use portfolio_app::project_directory::ProjectDirectory;
use std::cell::RefCell;

const TOKEN: &str = "synthetic-board-token";
const BASE: &str = "https://board.example.test:8787";
const ANSWER: &str = r#"{"projects": {"alpha": {"default_repo": "r", "repos": {"r": []}}}}"#;

struct Scripted {
    reply: Result<(u16, Vec<u8>), ()>,
    seen: RefCell<Vec<String>>,
}
fn scripted(status: u16, body: &str) -> Scripted {
    Scripted {
        reply: Ok((status, body.as_bytes().to_vec())),
        seen: RefCell::default(),
    }
}
impl BoardTransport for &Scripted {
    fn post_empty_object(
        &self,
        url: &str,
        _: &BoardToken,
    ) -> Result<BoardResponse, BoardTransportError> {
        self.seen.borrow_mut().push(url.to_string());
        match &self.reply {
            Ok((status, body)) => Ok(BoardResponse {
                status: *status,
                body: body.clone(),
            }),
            Err(()) => Err(BoardTransportError),
        }
    }
}
fn board(t: &Scripted) -> BoardHttp<&Scripted> {
    BoardHttp::new(BASE, BoardToken::new(TOKEN.into()).unwrap(), t).unwrap()
}

#[test]
fn reads_the_project_list_from_the_one_operation_url() {
    let t = scripted(200, ANSWER);
    let b = board(&t);
    // What is saved is rebuilt from the fields PI reads, not the board's bytes.
    let saved = String::from_utf8(b.fetch().unwrap()).unwrap();
    assert_eq!(
        saved,
        r#"{"projects":{"alpha":{"repos":{"r":[]}}},"repo_flags":{}}"#
    );
    assert_eq!(b.entries().unwrap()[0].project, "alpha");
    assert!(t
        .seen
        .borrow()
        .iter()
        .all(|u| u == "https://board.example.test:8787/api/board_projects"));
}

#[test]
fn every_failure_is_unavailable_and_leaks_nothing() {
    let echoed = format!(r#"{{"projects": {{}}, "x": "{TOKEN}"}}"#);
    // The same token with JSON escapes: no raw match, but it decodes to the token.
    let escaped = format!(r#"{{"projects": {{}}, "x": "\u0073{}"}}"#, &TOKEN[1..]);
    let in_key = format!(r#"{{"projects": {{}}, "{TOKEN}": 1}}"#);
    // Not representable as a JSON value: the scan cannot run, so the answer is refused, not trusted.
    let unscannable = r#"{"projects": {}, "n": 1e999}"#.to_string();
    let nested = format!(r#"{{"projects": {{}}, "a": [{{"b": "pre-{TOKEN}-post"}}]}}"#);
    let cases = [
        scripted(401, ANSWER),
        scripted(500, "secret body"),
        scripted(200, "not json"),
        scripted(200, r#"{"projects": []}"#),
        scripted(200, &echoed),
        scripted(200, &escaped),
        scripted(200, &in_key),
        scripted(200, &nested),
        scripted(200, &unscannable),
        Scripted {
            reply: Err(()),
            seen: RefCell::default(),
        },
    ];
    for t in &cases {
        let e = board(t).fetch().unwrap_err().0;
        for secret in [TOKEN, "board.example.test", "secret body"] {
            assert!(!e.contains(secret), "{e}");
        }
        assert!(board(t).entries().is_err());
    }
}

#[test]
fn the_url_must_be_a_plain_https_root_and_the_token_plain_text() {
    for ok in [
        "https://board.example.test",
        "http://127.0.0.1",
        "http://127.0.0.1:8787",
        "http://[::1]",
        "http://[::1]:8787",
    ] {
        let t = scripted(200, ANSWER);
        let r = BoardHttp::new(ok, BoardToken::new(TOKEN.into()).unwrap(), &t);
        assert!(r.is_ok(), "{ok}");
    }
    for ok in [
        "https://board.example.test:443",
        "https://[2001:db8::1]",
        "https://[2001:db8::1]:8787",
        "https://a-b.c1.example",
    ] {
        let t = scripted(200, ANSWER);
        assert!(
            BoardHttp::new(ok, BoardToken::new(TOKEN.into()).unwrap(), &t).is_ok(),
            "{ok}"
        );
    }
    for bad in [
        // curl globbing must never fan one request out to several hosts
        "https://board[1-2].example.test",
        "https://board{a,b}.example.test",
        "https://[::1",
        "https://[::1]x",
        "https://[1-2]",
        "https://board.example.test:",
        "https://board.example.test:99999",
        "https://board.example.test:8787:1",
        "https://-board.example.test",
        "https://board.example.test.",
        "https://board.example.test*",
        "http://board.example.test",
        "http://localhost",
        "http://localhost:8787",
        "http://127.0.0.2:8787",
        "http://127.0.0.1.evil.test",
        "http://127.0.0.1@evil.test",
        "http://user@127.0.0.1",
        "http://127.0.0.1:",
        "http://127.0.0.1:99999999",
        "http://127.0.0.1/",
        "http://127.0.0.1:8787/api",
        "http://127.0.0.1?x=1",
        "http://[::2]",
        "http://[::1]x",
        "http://0.0.0.0",
        "HTTP://127.0.0.1",
        "https://",
        "https://user:pw@board.example.test",
        "https://board.example.test/api",
        "https://board.example.test?x=1",
        "https://board.example.test#f",
        "https://board.example.test/",
        "board.example.test",
    ] {
        let t = scripted(200, ANSWER);
        let r = BoardHttp::new(bad, BoardToken::new(TOKEN.into()).unwrap(), &t);
        assert!(r.is_err(), "{bad}");
    }
    assert!(BoardToken::new("".into()).is_err());
    for bad in ["has space", "tab\t", "new\nline"] {
        assert!(BoardToken::new(bad.into()).is_err(), "{bad:?}");
    }
    assert_eq!(
        format!("{:?}", BoardToken::new(TOKEN.into()).unwrap()),
        "BoardToken([REDACTED])"
    );
}

#[test]
fn a_hidden_duplicate_member_is_never_saved() {
    // The earlier member echoes the token with JSON escapes; the later one replaces it in any decoded
    // map, so a scan of the decoded value sees only the harmless one. Only rebuilt fields are saved.
    let body = format!(
        r#"{{"projects": {{"alpha": {{"repos": {{"r": []}}}}}}, "x": "\u0073{}", "x": "harmless"}}"#,
        &TOKEN[1..]
    );
    let t = scripted(200, &body);
    let saved = String::from_utf8(board(&t).fetch().unwrap()).unwrap();
    assert!(!saved.contains(TOKEN) && !saved.contains("harmless") && !saved.contains("\\u0073"));
    assert!(saved.contains("alpha"));
}

#[test]
fn slugs_survive_the_rebuild_and_unknown_members_do_not() {
    let body = r#"{"projects": {"a": {"default_repo": "x", "repos": {"x": ["docs"]}, "extra": 1}},
        "repo_flags": {"a": [{"repo": "x", "slug": "o/x", "state": "archived", "more": true}]}, "status": {"a": "paused"}}"#;
    let t = scripted(200, body);
    let saved = String::from_utf8(board(&t).fetch().unwrap()).unwrap();
    assert_eq!(
        saved,
        r#"{"projects":{"a":{"repos":{"x":[]}}},"repo_flags":{"a":[{"repo":"x","slug":"o/x"}]}}"#
    );
}
