//! Project and repository directory read (#1718, D146): Mill Board owns which projects exist and
//! which repositories each holds. PI reads that list behind this port and keeps no copy as authority.
//! A repository the directory does not list is `Unassigned`, never assigned by PI (D9). The port has
//! no write method, so a write cannot be expressed here.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One board project and the repositories it maps to (by the board's own repo names, paths dropped).
/// Read-only data; the adapter decides transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub project: String,
    pub repositories: Vec<String>,
}

/// The directory is unreachable, unreadable or inconsistent. Carries a reason, never entry data.
/// An unavailable directory is never an empty one: callers must not turn it into "all unassigned".
#[derive(Debug, PartialEq, Eq)]
pub struct DirectoryUnavailable(pub String);

/// Read-only view of Mill Board's project and repository list.
pub trait ProjectDirectory {
    fn entries(&self) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable>;
}

/// An exported list held in memory, such as the bytes of a directory file already read.
impl ProjectDirectory for Vec<DirectoryEntry> {
    fn entries(&self) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable> {
        Ok(self.clone())
    }
}

#[derive(Deserialize)]
struct BoardProject {
    repos: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct BoardProjects {
    projects: BTreeMap<String, BoardProject>,
}

/// Parse the board's own `board_projects` answer (`{projects: {name: {repos: {repo: [paths]}}}}`; other
/// keys such as `repos`, `status` and `repo_flags` are not read). A missing `projects` map or a project
/// without `repos` is refused, never read as an empty board. A repository may belong to many projects
/// (path-scoped ownership), so that is not an error.
pub fn parse(bytes: &[u8]) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable> {
    let all: BoardProjects =
        serde_json::from_slice(bytes).map_err(|e| DirectoryUnavailable(format!("parse: {e}")))?;
    Ok(all
        .projects
        .into_iter()
        .map(|(project, p)| DirectoryEntry {
            project,
            repositories: p.repos.into_keys().collect(),
        })
        .collect())
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Assignment {
    /// Every board project that lists the repository, sorted.
    Assigned {
        projects: Vec<String>,
    },
    Unassigned,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RepoAssignment {
    pub repository: String,
    #[serde(flatten)]
    pub assignment: Assignment,
}

/// The board names repositories without an owner and GitHub names compare case-insensitively, so the
/// match key is the lowercase name after the last `/`. It is only for matching; output keeps the
/// caller's id. Two owners with the same repository name would match the same board entry.
fn key(repository: &str) -> String {
    repository
        .rsplit('/')
        .next()
        .unwrap_or(repository)
        .to_ascii_lowercase()
}

/// Place each repository, in the order given, against the directory. A repository no project lists is
/// `Unassigned`; PI never assigns one (D9).
pub fn assign(
    directory: &dyn ProjectDirectory,
    repositories: &[String],
) -> Result<Vec<RepoAssignment>, DirectoryUnavailable> {
    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in directory.entries()? {
        for r in &e.repositories {
            owners.entry(key(r)).or_default().insert(e.project.clone());
        }
    }
    Ok(repositories
        .iter()
        .map(|r| RepoAssignment {
            repository: r.clone(),
            assignment: owners.get(&key(r)).map_or(Assignment::Unassigned, |p| {
                Assignment::Assigned {
                    projects: p.iter().cloned().collect(),
                }
            }),
        })
        .collect())
}
