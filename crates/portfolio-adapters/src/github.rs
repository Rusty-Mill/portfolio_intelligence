//! Scoped REST metadata policy over an injected, trusted, single-request transport.
//! No socket implementation, credential loading, persistence or source writes.
use portfolio_app::{
    github::*,
    sync::{FetchError, Interruption},
    SourceReadPort,
};
use portfolio_domain::source::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    num::NonZeroU16,
    time::Duration,
};

mod activity;
mod budget;
mod content;
mod development;
mod gitobject;
mod incremental;
mod live;
mod retry;
pub use budget::Budgeted;
pub use content::safe_branch;
pub use incremental::sync_binding;
pub use live::{
    loopback_http, parse_response, rfc3339, CurlTransport, SystemClock, SystemPacer, CURL_ENV,
};
pub use retry::{GitHubPacer, InvalidRetryPolicy, RateHeaders, RetryPolicy};

const ORIGIN: &str = "https://api.github.com";
const MAX_BODY: usize = 1_048_576;
const MAX_PAGES: u32 = 100;

/// Trusted operator configuration. Owner enumeration and repository IDs are both
/// allowlisted: response content can never add an owner or an identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitHubPolicy {
    pub scope: SourceScope,
    /// Organization metadata enumeration (including accessible private repos).
    pub organizations: BTreeSet<String>,
    /// Public user metadata enumeration; never substitutes /user/repos.
    pub public_users: BTreeSet<String>,
    pub allowed_owners: BTreeSet<String>,
    pub repository_ids: BTreeSet<u64>,
    /// Explicit owner/name routes, including private user repositories. Each
    /// route is bound to its expected ID, preventing name reuse from granting access.
    pub repositories: BTreeMap<String, u64>,
}

/// Current external grant revision, supplied by a trusted composition root.
/// It must change on *every* authorization change, even revoke then restore.
pub trait GitHubAccess {
    fn revision(&self, scope: &SourceScope) -> Option<String>;
}

/// Deliberately has no Serialize, Display or raw Debug implementation.
pub struct GitHubCredential(String);
impl GitHubCredential {
    pub fn new(value: String) -> Result<Self, SourceReadError> {
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(SourceReadError::Unauthorized);
        }
        Ok(Self(value))
    }
    /// Only trusted transport code should use this for the Authorization header.
    pub fn bearer(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for GitHubCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GitHubCredential([REDACTED])")
    }
}

#[derive(Debug)]
pub struct MetadataRequest {
    url: String,
    if_none_match: Option<String>,
}
impl MetadataRequest {
    pub fn if_none_match(&self) -> Option<&str> {
        self.if_none_match.as_deref()
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn max_body_bytes(&self) -> usize {
        MAX_BODY
    }
    pub fn follow_redirects(&self) -> bool {
        false
    }
    pub fn api_version(&self) -> &str {
        "2026-03-10"
    }
}

/// Already-decoded HTTP response. The trusted transport enforces the body bound
/// before allocating, uses GET + TLS to the exact URL, disables all redirects,
/// bounds each request's time, and never logs credentials, headers or
/// response/error bodies. No transport is supplied.
pub struct MetadataResponse {
    pub etag: Option<String>,
    pub status: u16,
    pub body: Vec<u8>,
    /// Combined Link header value; multiple next links are rejected.
    pub link: Option<String>,
    pub rate: RateHeaders,
}
/// A request that produced no HTTP response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportError {
    /// Timeout or dropped connection; the idempotent GET may be retried.
    Transient,
    /// Not worth retrying (TLS, oversized body, local failure).
    Failed,
    /// The caller's cancellation interrupted the request.
    Cancelled,
}
pub trait GitHubTransport {
    fn get(
        &self,
        request: &MetadataRequest,
        credential: &GitHubCredential,
    ) -> Result<MetadataResponse, TransportError>;
}

/// Trusted clock returning a credential-free RFC 3339 retrieval timestamp.
pub trait GitHubClock {
    fn now(&self) -> String;
}

pub struct GitHubAdapter<T, A, C, P> {
    policy: GitHubPolicy,
    credential: GitHubCredential,
    transport: T,
    access: A,
    clock: C,
    retry: RetryPolicy,
    pacer: P,
}

fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl<T: GitHubTransport, A: GitHubAccess, C: GitHubClock, P: GitHubPacer>
    GitHubAdapter<T, A, C, P>
{
    /// `retry` and `pacer` are not part of the sync binding: changing them
    /// never invalidates cached evidence or checkpoints.
    pub fn new(
        policy: GitHubPolicy,
        credential: GitHubCredential,
        transport: T,
        access: A,
        clock: C,
        retry: RetryPolicy,
        pacer: P,
    ) -> Result<Self, SourceReadError> {
        if policy.scope.source != SourceKind::GitHub
            || policy.scope.id.is_empty()
            || policy.allowed_owners.is_empty()
            || policy.repository_ids.is_empty()
            || policy.repository_ids.contains(&0)
            || policy
                .allowed_owners
                .iter()
                .any(|o| !plain(o) || o != &o.to_ascii_lowercase())
            || policy
                .organizations
                .iter()
                .chain(&policy.public_users)
                .any(|o| !policy.allowed_owners.contains(o))
            || policy
                .repositories
                .iter()
                .any(|(route, id)| match route.split_once('/') {
                    Some((o, n)) => {
                        !policy.allowed_owners.contains(o)
                            || !plain(n)
                            || !policy.repository_ids.contains(id)
                    }
                    None => true,
                })
            || (policy.organizations.is_empty()
                && policy.public_users.is_empty()
                && policy.repositories.is_empty())
        {
            return Err(SourceReadError::Unauthorized);
        }
        // A misconfigured scope must not reflect its credential into diagnostics.
        if format!("{policy:?}").contains(credential.bearer()) {
            return Err(SourceReadError::Unauthorized);
        }
        Ok(Self {
            policy,
            credential,
            transport,
            access,
            clock,
            retry,
            pacer,
        })
    }
    fn revision(&self) -> Result<String, SourceReadError> {
        self.access
            .revision(&self.policy.scope)
            .filter(|s| !s.is_empty())
            .ok_or(SourceReadError::Unauthorized)
    }
    fn check_revision(&self, revision: &str) -> Result<(), SourceReadError> {
        if self.revision()? != revision {
            return Err(SourceReadError::Unauthorized);
        }
        Ok(())
    }
    /// One logical GET with bounded retries. Access and cancellation are
    /// rechecked before every attempt; the grant again after each response.
    /// Final statuses (including 401, 403 without rate-limit evidence, 404)
    /// are returned for the caller to classify.
    fn send(
        &self,
        request: &MetadataRequest,
        revision: &str,
    ) -> Result<MetadataResponse, FetchError> {
        let interrupted = FetchError::Interrupted;
        let mut waited = Duration::ZERO;
        for attempt in 1..=self.retry.max_attempts() {
            if self.pacer.cancelled() {
                return Err(interrupted(Interruption::Cancelled));
            }
            self.check_revision(revision)?;
            let outcome = self.transport.get(request, &self.credential);
            self.check_revision(revision)?;
            let (delay, reason) = match outcome {
                Err(TransportError::Cancelled) => return Err(interrupted(Interruption::Cancelled)),
                Err(TransportError::Failed) => return Err(interrupted(Interruption::Unavailable)),
                Err(TransportError::Transient) => {
                    (self.retry.backoff(attempt), Interruption::Unavailable)
                }
                Ok(response) => {
                    let now = self.pacer.epoch_seconds();
                    match retry::classify(
                        response.status,
                        &response.rate,
                        now,
                        &self.retry,
                        attempt,
                    )
                    .map_err(interrupted)?
                    {
                        retry::Next::Done => return Ok(response),
                        retry::Next::Retry { delay, reason } => (delay, reason),
                    }
                }
            };
            if !retry::may_wait(&self.retry, attempt, waited, delay) {
                return Err(interrupted(reason));
            }
            if !self.pacer.wait(delay) {
                return Err(interrupted(Interruption::Cancelled));
            }
            waited += delay;
        }
        Err(interrupted(Interruption::Unavailable))
    }
    fn get(&self, path: &str, revision: &str) -> Result<MetadataResponse, SourceReadError> {
        let request = MetadataRequest {
            url: format!("{ORIGIN}{path}"),
            if_none_match: None,
        };
        // Discovery has no partial result: any interruption is unavailability.
        let response = self.send(&request, revision).map_err(|e| match e {
            FetchError::Fatal(error) => error,
            FetchError::Interrupted(_) => SourceReadError::Unavailable,
        })?;
        if response.body.len() > MAX_BODY || self.echoes_credential(&response) {
            return Err(SourceReadError::Unavailable);
        }
        Ok(response)
    }
    /// The body or `Link` header carries the credential: refuse it and stop.
    fn echoes_credential(&self, response: &MetadataResponse) -> bool {
        response
            .body
            .windows(self.credential.0.len())
            .any(|b| b == self.credential.0.as_bytes())
            || response
                .link
                .as_ref()
                .is_some_and(|s| s.contains(self.credential.bearer()))
    }
    fn row(
        &self,
        value: &Value,
        digest: &str,
        retrieved: &str,
        path: &str,
    ) -> Result<Option<GitHubRepository>, SourceReadError> {
        let id = value["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or(SourceReadError::Unavailable)?;
        let owner = value["owner"]["login"]
            .as_str()
            .ok_or(SourceReadError::Unavailable)?;
        // Exclude unauthorized rows before retaining any mutable source strings.
        if !self.policy.repository_ids.contains(&id)
            || !self
                .policy
                .allowed_owners
                .contains(&owner.to_ascii_lowercase())
        {
            return Ok(None);
        }
        let name = value["name"].as_str().ok_or(SourceReadError::Unavailable)?;
        if !plain(owner)
            || !plain(name)
            || name.contains(self.credential.bearer())
            || owner.contains(self.credential.bearer())
        {
            return Err(SourceReadError::Unavailable);
        }
        Ok(Some(GitHubRepository {
            id,
            owner: owner.into(),
            name: name.into(),
            private: value["private"]
                .as_bool()
                .ok_or(SourceReadError::Unavailable)?,
            archived: value["archived"]
                .as_bool()
                .ok_or(SourceReadError::Unavailable)?,
            fork: value["fork"]
                .as_bool()
                .ok_or(SourceReadError::Unavailable)?,
            scope: self.policy.scope.clone(),
            response_sha256: digest.into(),
            response_url: format!("{ORIGIN}{path}"),
            retrieved_at: retrieved.into(),
        }))
    }
    fn collect(&self, revision: &str) -> Result<GitHubDiscovery, SourceReadError> {
        let mut rows = BTreeMap::new();
        let mut outside_owner = BTreeSet::new();
        for (kind, owners) in [
            ("orgs", &self.policy.organizations),
            ("users", &self.policy.public_users),
        ] {
            for owner in owners {
                let base = format!("/{kind}/{owner}/repos");
                let mut owner_rows = BTreeMap::new();
                for page in 1..=MAX_PAGES {
                    let response = self.get(&page_path(&base, page), revision)?;
                    match response.status {
                        401 => return Err(SourceReadError::Unauthorized),
                        403 | 404 => {
                            owner_rows.clear();
                            break;
                        } // discard this interrupted collection
                        200 => {}
                        _ => return Err(SourceReadError::Unavailable), // includes redirects/rate limits
                    }
                    let digest = sha(&response.body);
                    let retrieved = self.clock.now();
                    let values: Vec<Value> = serde_json::from_slice(&response.body)
                        .map_err(|_| SourceReadError::Unavailable)?;
                    if values.len() > 100 {
                        return Err(SourceReadError::Unavailable);
                    }
                    for value in &values {
                        if let (Some(id), Some(owner)) =
                            (value["id"].as_u64(), value["owner"]["login"].as_str())
                        {
                            if self.policy.repository_ids.contains(&id)
                                && !self
                                    .policy
                                    .allowed_owners
                                    .contains(&owner.to_ascii_lowercase())
                            {
                                outside_owner.insert(id);
                            }
                        }
                        if let Some(row) =
                            self.row(value, &digest, &retrieved, &page_path(&base, page))?
                        {
                            owner_rows.insert(row.id, row);
                        }
                    }
                    if !has_next(response.link.as_deref(), &base, page)? {
                        break;
                    }
                    if page == MAX_PAGES {
                        return Err(SourceReadError::Unavailable);
                    }
                }
                rows.extend(owner_rows);
            }
        }
        // Explicit routes include private user metadata and do not enumerate
        // unrelated token-visible repositories. Redirects are never followed.
        for (route, expected_id) in &self.policy.repositories {
            let response = self.get(&format!("/repos/{route}"), revision)?;
            rows.remove(expected_id);
            match response.status {
                401 => return Err(SourceReadError::Unauthorized),
                403 | 404 | 301 | 302 | 307 | 308 => {
                    continue;
                }
                200 => {}
                _ => return Err(SourceReadError::Unavailable),
            }
            if response.link.is_some() {
                return Err(SourceReadError::Unavailable);
            }
            let value: Value =
                serde_json::from_slice(&response.body).map_err(|_| SourceReadError::Unavailable)?;
            if let Some(row) = self.row(
                &value,
                &sha(&response.body),
                &self.clock.now(),
                &format!("/repos/{route}"),
            )? {
                if row.id != *expected_id {
                    return Err(SourceReadError::Unavailable);
                }
                rows.insert(row.id, row);
            }
        }
        // A conflicting observation outside the owner grant is not authority to
        // keep exposing the earlier alias. Retain only an unavailable marker.
        rows.retain(|id, _| !outside_owner.contains(id));
        self.check_revision(revision)?;
        Ok(GitHubDiscovery {
            scope: self.policy.scope.clone(),
            missing: self
                .policy
                .repository_ids
                .iter()
                .filter(|id| !rows.contains_key(id))
                .map(|id| (*id, SourceMissingness::Unavailable))
                .collect(),
            repositories: rows.into_values().collect(),
        })
    }
}
fn page_path(base: &str, page: u32) -> String {
    format!("{base}?per_page=100&page={page}")
}
/// Accept only the next sequential page on the same configured endpoint. This
/// intentionally accepts a strict subset of GitHub's Link syntax; never a URL parser.
fn has_next(link: Option<&str>, base: &str, page: u32) -> Result<bool, SourceReadError> {
    let Some(link) = link else { return Ok(false) };
    if link.len() > 8192 {
        return Err(SourceReadError::Unavailable);
    }
    let mut next = false;
    for entry in link.split(',') {
        let (url, rel) = entry
            .trim()
            .split_once("; rel=\"")
            .ok_or(SourceReadError::Unavailable)?;
        let rel = rel.strip_suffix('"').ok_or(SourceReadError::Unavailable)?;
        if !matches!(rel, "next" | "prev" | "first" | "last") {
            return Err(SourceReadError::Unavailable);
        }
        if rel == "next" {
            if next || url != format!("<{ORIGIN}{}>", page_path(base, page + 1)) {
                return Err(SourceReadError::Unavailable);
            }
            next = true;
        }
    }
    Ok(next)
}
impl<T: GitHubTransport, A: GitHubAccess, C: GitHubClock, P: GitHubPacer> GitHubMetadataPort
    for GitHubAdapter<T, A, C, P>
{
    fn discover(&self) -> Result<GitHubDiscovery, SourceReadError> {
        self.collect(&self.revision()?)
    }
}
impl<T: GitHubTransport, A: GitHubAccess, C: GitHubClock, P: GitHubPacer> SourceReadPort
    for GitHubAdapter<T, A, C, P>
{
    fn capabilities(&self, scope: &SourceScope) -> Result<SourceCapabilities, SourceReadError> {
        if scope != &self.policy.scope {
            return Err(SourceReadError::Unauthorized);
        }
        self.revision()?;
        Ok(SourceCapabilities {
            scope: scope.clone(),
            versions: vec![SourceVersion {
                major: NonZeroU16::new(1).unwrap(),
                capabilities: vec![
                    SourceCapability::ListReferences,
                    SourceCapability::CursorPagination,
                ],
            }],
        })
    }
    fn read_page(&self, request: &SourceReadRequest) -> Result<SourcePage, SourceReadError> {
        self.capabilities(&request.contract.scope)?;
        if request.contract.major.get() != 1 {
            return Err(SourceReadError::UnsupportedVersion);
        }
        let revision = self.revision()?;
        // A bounded fresh enumeration on every call; no cached access or persistent checkpoint.
        let discovery = self.collect(&revision)?;
        let records: Vec<_> = discovery
            .repositories
            .iter()
            .map(|r| SourceRecordRef {
                id: r.id.to_string(),
                revision: None,
                locator: Some(format!("https://github.com/{}/{}", r.owner, r.name)),
            })
            .collect();
        let digest = sha(format!(
            "{:?}{revision:?}{:?}{records:?}{:?}",
            self.policy, request.contract, discovery.missing
        )
        .as_bytes());
        let offset = match &request.cursor {
            None => 0,
            Some(cursor) => {
                let (binding, index) = cursor
                    .split_once(':')
                    .ok_or(SourceReadError::InvalidCursor)?;
                let index: usize = index.parse().map_err(|_| SourceReadError::InvalidCursor)?;
                if binding != digest || index == 0 || index >= records.len() {
                    return Err(SourceReadError::InvalidCursor);
                }
                index
            }
        };
        let end = (offset + request.limit.get().min(100) as usize).min(records.len());
        self.check_revision(&revision)?;
        Ok(SourcePage {
            contract: request.contract.clone(),
            retrieved_at: self.clock.now(),
            freshness: SourceFreshness::Unknown,
            records: records[offset..end].to_vec(),
            missing: if discovery.missing.is_empty() {
                vec![]
            } else {
                vec![SourceMissingness::Unavailable]
            },
            next_cursor: (end < records.len()).then(|| format!("{digest}:{end}")),
        })
    }
}
