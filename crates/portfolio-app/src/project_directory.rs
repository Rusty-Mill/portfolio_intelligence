//! Project and repository directory read (#1718, D146): Mill Board owns which projects exist and
//! which repositories each holds. PI reads that list behind this port and keeps no copy as authority.
//! A repository the directory does not list is `Unassigned`, never assigned by PI (D9). The port has
//! no write method, so a write cannot be expressed here.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One board project and the repositories it maps to. Read-only data; the adapter decides transport.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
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

/// Parse an exported directory file: a JSON array, unknown fields refused. A directory that lists one
/// repository under two projects is refused here, so no caller can hold a contradictory one.
pub fn parse(bytes: &[u8]) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable> {
    let entries: Vec<DirectoryEntry> =
        serde_json::from_slice(bytes).map_err(|e| DirectoryUnavailable(format!("parse: {e}")))?;
    assign(&entries, &[])?;
    Ok(entries)
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Assignment {
    Assigned { project: String },
    Unassigned,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RepoAssignment {
    pub repository: String,
    #[serde(flatten)]
    pub assignment: Assignment,
}

/// GitHub names compare case-insensitively; the key is only for matching, output keeps the caller's id.
fn key(repository: &str) -> String {
    repository.to_ascii_lowercase()
}

/// Place each repository, in the order given, against the directory. A repository listed under two
/// projects is a contradiction in the authority and is refused, not resolved by PI.
pub fn assign(
    directory: &dyn ProjectDirectory,
    repositories: &[String],
) -> Result<Vec<RepoAssignment>, DirectoryUnavailable> {
    let mut owner: BTreeMap<String, String> = BTreeMap::new();
    for e in directory.entries()? {
        for r in &e.repositories {
            if let Some(prev) = owner.insert(key(r), e.project.clone()) {
                if prev != e.project {
                    return Err(DirectoryUnavailable(format!(
                        "repository {r} is listed under projects {prev} and {}",
                        e.project
                    )));
                }
            }
        }
    }
    Ok(repositories
        .iter()
        .map(|r| RepoAssignment {
            repository: r.clone(),
            assignment: owner.get(&key(r)).map_or(Assignment::Unassigned, |p| {
                Assignment::Assigned { project: p.clone() }
            }),
        })
        .collect())
}
