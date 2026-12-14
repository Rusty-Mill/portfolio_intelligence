//! Mill Board project directory over HTTP (#1718, D168): one `POST <base>/api/board_projects` with
//! the body `{}` and a bearer token, on the hardened `curl` transport (D45: https only, no redirects,
//! bounded body and time, token only on curl's stdin). Plain http is accepted only for a literal
//! loopback address (`127.0.0.1`, `[::1]`; never the name `localhost`), where nothing leaves the host (D170). Read-only by construction: the only call is
//! that one operation. Any failure is an unavailable directory, never an empty one, and no diagnostic
//! carries the token, the URL or a response body.
use crate::github::{loopback_http, CurlTransport};
use portfolio_app::project_directory::{
    canonical, parse, DirectoryEntry, DirectoryUnavailable, ProjectDirectory,
};
use std::fmt;

/// The answer is a few KiB; one MiB matches the GitHub adapter's bound.
pub const MAX_BODY: usize = 1_048_576;

/// What the board answered, already decoded. The transport owns the wire.
pub struct BoardResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Why no response came back. No variant carries data.
#[derive(Debug, PartialEq, Eq)]
pub struct BoardTransportError;

/// One `POST <url>` with the body `{}` and `Authorization: Bearer <token>`.
pub trait BoardTransport {
    fn post_empty_object(
        &self,
        url: &str,
        token: &BoardToken,
    ) -> Result<BoardResponse, BoardTransportError>;
}

/// A bearer token. Deliberately no Display, Serialize or raw Debug.
pub struct BoardToken(String);
impl BoardToken {
    pub fn new(value: String) -> Result<Self, DirectoryUnavailable> {
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(DirectoryUnavailable("invalid board token".into()));
        }
        Ok(Self(value))
    }
    fn bearer(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for BoardToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BoardToken([REDACTED])")
    }
}

impl BoardTransport for CurlTransport {
    fn post_empty_object(
        &self,
        url: &str,
        token: &BoardToken,
    ) -> Result<BoardResponse, BoardTransportError> {
        let r = CurlTransport::post_empty_object(self, url, token.bearer(), MAX_BODY)
            .map_err(|_| BoardTransportError)?;
        Ok(BoardResponse {
            status: r.status,
            body: r.body,
        })
    }
}

/// One host and an optional port: a hostname of letters, digits, dots and hyphens, or a bracketed IPv6
/// literal. Nothing else, so no glob range (`[1-2]`, `{a,b}`), userinfo, path, query or fragment.
fn valid_authority(authority: &str) -> bool {
    let name = |h: &str| {
        !h.is_empty()
            && !h.starts_with(['.', '-'])
            && !h.ends_with(['.', '-'])
            && h.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    };
    let port = if let Some(rest) = authority.strip_prefix('[') {
        let Some((v6, tail)) = rest.split_once(']') else {
            return false;
        };
        if v6.is_empty() || !v6.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return false;
        }
        match tail {
            "" => None,
            t => match t.strip_prefix(':') {
                Some(p) => Some(p),
                None => return false,
            },
        }
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)));
        if !name(host) {
            return false;
        }
        port
    };
    port.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok())
}

/// Whether `value` holds `needle` in any decoded string or object key, so a JSON-escaped echo of the
/// token (`\u0073...`) is caught as well as a raw one.
fn echoes(value: &serde_json::Value, needle: &str) -> bool {
    use serde_json::Value::{Array, Object, String};
    match value {
        String(s) => s.contains(needle),
        Array(items) => items.iter().any(|v| echoes(v, needle)),
        Object(map) => map
            .iter()
            .any(|(k, v)| k.contains(needle) || echoes(v, needle)),
        _ => false,
    }
}

/// The board's project list read live. `base` is the board's `https://host[:port]` root.
pub struct BoardHttp<T> {
    url: String,
    token: BoardToken,
    transport: T,
}

impl<T: BoardTransport> BoardHttp<T> {
    /// # Errors
    /// If `base` is not `https://host[:port]` or `http://127.0.0.1[:port]` / `http://[::1][:port]`, with
    /// no userinfo, path, query or fragment.
    pub fn new(base: &str, token: BoardToken, transport: T) -> Result<Self, DirectoryUnavailable> {
        let https = base.strip_prefix("https://").is_some_and(valid_authority);
        let loopback = loopback_http(base) && !base["http://".len()..].contains(['/', '?', '#']);
        if !https && !loopback {
            return Err(DirectoryUnavailable(
                "the board URL must be https://host[:port], or http:// to 127.0.0.1 or [::1] only, with no path or credentials".into(),
            ));
        }
        Ok(Self {
            url: format!("{base}/api/board_projects"),
            token,
            transport,
        })
    }

    /// The board answer rebuilt from the fields PI reads, for saving as the `directory` source file.
    ///
    /// # Errors
    /// On a transport failure, a non-200 status, a body that echoes the token, or one that is not a
    /// board project answer. No error text includes the token, the URL or any body.
    pub fn fetch(&self) -> Result<Vec<u8>, DirectoryUnavailable> {
        let unavailable = |why: &str| DirectoryUnavailable(why.to_string());
        let r = self
            .transport
            .post_empty_object(&self.url, &self.token)
            .map_err(|_| unavailable("the board could not be reached"))?;
        if r.status != 200 {
            return Err(DirectoryUnavailable(format!(
                "the board answered HTTP {}",
                r.status
            )));
        }
        let token = self.token.bearer().as_bytes();
        // Fail closed: a body that cannot be decoded is refused, never waved through unchecked.
        let decoded: serde_json::Value = serde_json::from_slice(&r.body)
            .map_err(|_| unavailable("the board answer is not a project list"))?;
        if r.body.windows(token.len()).any(|w| w == token) || echoes(&decoded, self.token.bearer())
        {
            return Err(unavailable(
                "the board answer echoed the token and was refused",
            ));
        }
        let entries =
            parse(&r.body).map_err(|_| unavailable("the board answer is not a project list"))?;
        // What is saved is rebuilt from the fields PI reads, not the board's bytes: a duplicate or
        // unknown member the scan above cannot see is never written to disk.
        Ok(canonical(&entries))
    }
}

impl<T: BoardTransport> ProjectDirectory for BoardHttp<T> {
    fn entries(&self) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable> {
        parse(&self.fetch()?)
    }
}
