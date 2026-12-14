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
    assert_eq!(b.fetch().unwrap(), ANSWER.as_bytes());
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
    let cases = [
        scripted(401, ANSWER),
        scripted(500, "secret body"),
        scripted(200, "not json"),
        scripted(200, r#"{"projects": []}"#),
        scripted(200, &echoed),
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
    for bad in [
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
