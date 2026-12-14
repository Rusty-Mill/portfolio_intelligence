//! Trusted live boundary for the GitHub adapter: a `curl` subprocess transport,
//! the system clock and a real pacer. Decision D45: no new crate, no redirects,
//! 1 MiB body cap, and the token never reaches argv, disk or diagnostics.
use super::{
    GitHubClock, GitHubCredential, GitHubPacer, GitHubTransport, MetadataRequest, MetadataResponse,
    RateHeaders, TransportError,
};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Upper bound on the status line and headers read before the body starts.
const MAX_HEAD: usize = 64 * 1024;
const CONNECT_TIMEOUT: &str = "10";
const REQUEST_TIMEOUT: &str = "30";
/// The only variables curl inherits: executable lookup, Windows system
/// location, proxy and CA settings. Everything else, including the token
/// variable, is withheld from the child. `SYSTEMROOT` and `WINDIR` are needed
/// by Windows child processes to initialise networking; elsewhere they are
/// normally unset and so not forwarded.
pub const CURL_ENV: [&str; 12] = [
    "PATH",
    "SYSTEMROOT",
    "WINDIR",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
];
/// curl exits meaning "try again": resolve/connect/timeout/TLS-handshake/network.
const TRANSIENT_EXIT: [i32; 8] = [6, 7, 18, 28, 35, 52, 55, 56];

/// GET-only transport over a `curl` subprocess. The token is written to curl's
/// stdin as a config file, so it never appears in the process list.
pub struct CurlTransport {
    program: PathBuf,
}
impl CurlTransport {
    pub fn new() -> Self {
        Self::with_program("curl".into())
    }
    /// A different executable, for hermetic tests only.
    pub fn with_program(program: PathBuf) -> Self {
        Self { program }
    }
}
impl Default for CurlTransport {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `url` is `http://` to a literal loopback address (`127.0.0.1` or `[::1]`, optional port), the
/// only plain-http target the board read accepts (D170). The name `localhost`, other addresses, userinfo
/// and look-alike hosts do not match, because the check is on the whole authority.
pub fn loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let port_ok = |p: &str| {
        !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok()
    };
    match authority.strip_prefix("[::1]") {
        Some(tail) => tail.strip_prefix(':').map_or(tail.is_empty(), port_ok),
        None => match authority.strip_prefix("127.0.0.1") {
            Some(tail) => tail.strip_prefix(':').map_or(tail.is_empty(), port_ok),
            None => false,
        },
    }
}

/// A value that is safe inside a curl config quoted string.
fn config_safe(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_graphic() || b == b' ') && !s.contains(['"', '\\'])
}

impl GitHubTransport for CurlTransport {
    fn get(
        &self,
        request: &MetadataRequest,
        credential: &GitHubCredential,
    ) -> Result<MetadataResponse, TransportError> {
        let mut headers = vec![
            "Accept: application/vnd.github+json".to_string(),
            format!("X-GitHub-Api-Version: {}", request.api_version()),
        ];
        if let Some(etag) = request.if_none_match() {
            if !etag.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(TransportError::Failed);
            }
            headers.push(format!("If-None-Match: {etag}"));
        }
        self.exec(
            request.url(),
            credential.bearer(),
            &headers,
            "",
            false,
            request.max_body_bytes(),
        )
    }
}

impl CurlTransport {
    /// One `POST` of the fixed body `{}` with a bearer token (the Mill Board read, D168). Same hardening
    /// as `get`: https only (plain http only to a literal loopback address, D170), no redirects, bounded body and time, token only on curl's stdin.
    pub fn post_empty_object(
        &self,
        url: &str,
        token: &str,
        max_body: usize,
    ) -> Result<MetadataResponse, TransportError> {
        let headers =
            ["Accept: application/json", "Content-Type: application/json"].map(String::from);
        self.exec(
            url,
            token,
            &headers,
            "request = \"POST\"\ndata = \"{}\"\n",
            true,
            max_body,
        )
    }

    /// Run curl once. `extra_config` is fixed text appended to the config file curl reads from stdin.
    /// `allow_loopback_http` lets a literal loopback `http://` URL through; otherwise only https is.
    fn exec(
        &self,
        url: &str,
        token: &str,
        headers: &[String],
        extra_config: &str,
        allow_loopback_http: bool,
        max_body: usize,
    ) -> Result<MetadataResponse, TransportError> {
        if !config_safe(url) || !config_safe(token) {
            return Err(TransportError::Failed);
        }
        let plain_loopback = loopback_http(url);
        // Refuse before spawning: curl's own `--proto` is a second line of defence, not the first.
        if (plain_loopback && !allow_loopback_http)
            || (!plain_loopback && !url.starts_with("https://"))
        {
            return Err(TransportError::Failed);
        }
        let mut command = Command::new(&self.program);
        command.env_clear();
        command.envs(
            CURL_ENV
                .iter()
                .filter_map(|k| Some((k, std::env::var_os(k)?))),
        );
        // `-q` must come first: never read a user .curlrc.
        command.args(["-q", "--silent", "--show-error", "--include"]);
        command.args(["--suppress-connect-headers", "--http1.1"]);
        command.args(["--proto", if plain_loopback { "=http" } else { "=https" }]);
        command.args(["--proto-redir", "=https", "--max-redirs", "0"]);
        // No URL globbing: `[1-2]` or `{a,b}` in a URL must never fan one request out to several hosts.
        command.arg("--globoff");
        if plain_loopback {
            // Plain http must never go through a proxy: the token would leave the host.
            command.args(["--noproxy", "*"]);
        }
        command.args(["--connect-timeout", CONNECT_TIMEOUT]);
        command.args(["--max-time", REQUEST_TIMEOUT]);
        for header in headers {
            command.args(["-H", header]);
        }
        command.args(["-H", "User-Agent: portfolio-intelligence"]);
        command.args(["--config", "-"]);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| TransportError::Failed)?;
        let config =
            format!("header = \"Authorization: Bearer {token}\"\nurl = \"{url}\"\n{extra_config}");
        if let Some(mut stdin) = child.stdin.take() {
            // A write error means curl already exited; its status is read below.
            let _ = stdin.write_all(config.as_bytes());
        }
        let limit = (MAX_HEAD + max_body + 1) as u64;
        let mut output = Vec::new();
        let read = child
            .stdout
            .take()
            .ok_or(TransportError::Failed)?
            .take(limit)
            .read_to_end(&mut output);
        let oversized = output.len() as u64 >= limit;
        if oversized {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|_| TransportError::Failed)?;
        if oversized || read.is_err() {
            return Err(TransportError::Failed);
        }
        match status.code() {
            Some(0) => parse_response(&output, max_body),
            Some(code) if TRANSIENT_EXIT.contains(&code) => Err(TransportError::Transient),
            _ => Err(TransportError::Failed),
        }
    }
}

/// Parse `curl --include` output: head, blank line, body. Ambiguous or
/// oversized responses fail closed; header values are kept only if recognised.
pub fn parse_response(raw: &[u8], max_body: usize) -> Result<MetadataResponse, TransportError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .filter(|at| *at <= MAX_HEAD)
        .ok_or(TransportError::Failed)?;
    let body = &raw[split + 4..];
    if body.len() > max_body {
        return Err(TransportError::Failed);
    }
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| TransportError::Failed)?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.strip_prefix("HTTP/1."))
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|s| (100..600).contains(s))
        .ok_or(TransportError::Failed)?;
    let mut response = MetadataResponse {
        etag: None,
        status,
        body: body.to_vec(),
        link: None,
        rate: RateHeaders::default(),
    };
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(TransportError::Failed)?;
        let value = value.trim().to_owned();
        match name.to_ascii_lowercase().as_str() {
            "link" => {
                response.link = Some(match response.link.take() {
                    Some(prior) => format!("{prior}, {value}"),
                    None => value,
                })
            }
            "etag" => single(&mut response.etag, value)?,
            "retry-after" => single(&mut response.rate.retry_after, value)?,
            "x-ratelimit-remaining" => single(&mut response.rate.remaining, value)?,
            "x-ratelimit-reset" => single(&mut response.rate.reset, value)?,
            _ => {}
        }
    }
    Ok(response)
}
fn single(slot: &mut Option<String>, value: String) -> Result<(), TransportError> {
    match slot {
        Some(_) => Err(TransportError::Failed),
        None => {
            *slot = Some(value);
            Ok(())
        }
    }
}

fn epoch_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// UTC wall clock as RFC 3339, second precision.
pub struct SystemClock;
impl GitHubClock for SystemClock {
    fn now(&self) -> String {
        rfc3339(epoch_seconds())
    }
}

/// Real waiting. The process is one-shot, so cancellation is process exit.
pub struct SystemPacer;
impl GitHubPacer for SystemPacer {
    fn epoch_seconds(&self) -> u64 {
        epoch_seconds()
    }
    fn cancelled(&self) -> bool {
        false
    }
    fn wait(&self, delay: Duration) -> bool {
        std::thread::sleep(delay);
        true
    }
}

/// Civil-from-days (proleptic Gregorian), so no date crate is needed.
pub fn rfc3339(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}
