//! Project and repository directory read (#1718, D146): Mill Board owns which projects exist and
//! which repositories each holds. PI reads that list behind this port and keeps no copy as authority.
//! A repository the directory does not list is `Unassigned`, never assigned by PI (D9). The port has
//! no write method, so a write cannot be expressed here.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A repository a board project lists. The board names repositories without an owner; `slug`
/// (`owner/name`) is known only where the board's `repo_flags` carry it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardRepo {
    pub name: String,
    pub slug: Option<String>,
}

/// One board project and the repositories it maps to (paths dropped). Read-only data; the adapter
/// decides transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub project: String,
    pub repositories: Vec<BoardRepo>,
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
struct Flag {
    repo: String,
    slug: Option<String>,
}

#[derive(Deserialize)]
struct BoardProjects {
    projects: BTreeMap<String, BoardProject>,
    #[serde(default)]
    repo_flags: BTreeMap<String, Vec<Flag>>,
}

/// Parse the board's own `board_projects` answer (`{projects: {name: {repos: {repo: [paths]}}},
/// repo_flags}`; other keys are not read). A missing `projects` map or a project without `repos` is
/// refused, never read as an empty board. A repository may belong to many projects (path-scoped
/// ownership), so that is not an error. `repo_flags` supplies the `owner/name` slug where it has one.
pub fn parse(bytes: &[u8]) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable> {
    let all: BoardProjects =
        serde_json::from_slice(bytes).map_err(|e| DirectoryUnavailable(format!("parse: {e}")))?;
    // One slug per lowercase repo name. Two different slugs for one name contradict each other, so the
    // name has no identity (`None`) and is reported `unverified`, never resolved by picking one.
    let mut slugs: BTreeMap<String, Option<String>> = BTreeMap::new();
    for f in all.repo_flags.into_values().flatten() {
        let Some(slug) = f.slug else { continue };
        let slot = slugs
            .entry(f.repo.to_ascii_lowercase())
            .or_insert_with(|| Some(slug.clone()));
        if slot
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(&slug))
        {
            *slot = None;
        }
    }
    Ok(all
        .projects
        .into_iter()
        .map(|(project, p)| DirectoryEntry {
            project,
            repositories: p
                .repos
                .into_keys()
                .map(|name| BoardRepo {
                    slug: slugs.get(&name.to_ascii_lowercase()).cloned().flatten(),
                    name,
                })
                .collect(),
        })
        .collect())
}

/// The minimal board answer for these entries, in the shape `parse` reads: project names, repository
/// names and `owner/name` slugs only, in a fixed order. Saving this instead of the board's raw bytes means
/// nothing the board sent beyond those fields (unknown members, paths, duplicate members) is persisted.
pub fn canonical(entries: &[DirectoryEntry]) -> Vec<u8> {
    let mut projects = BTreeMap::new();
    let mut flags: BTreeMap<&str, Vec<serde_json::Value>> = BTreeMap::new();
    for e in entries {
        let repos: BTreeMap<&str, [(); 0]> = e
            .repositories
            .iter()
            .map(|r| (r.name.as_str(), []))
            .collect();
        projects.insert(e.project.as_str(), serde_json::json!({ "repos": repos }));
        for r in &e.repositories {
            if let Some(slug) = &r.slug {
                flags
                    .entry(e.project.as_str())
                    .or_default()
                    .push(serde_json::json!({"repo": r.name, "slug": slug}));
            }
        }
    }
    serde_json::to_vec(&serde_json::json!({"projects": projects, "repo_flags": flags}))
        .unwrap_or_default()
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Assignment {
    /// The board's `owner/name` slug equals the repository: every board project that lists it, sorted.
    Assigned {
        projects: Vec<String>,
    },
    /// The board lists a repository of this name but gives no owner, so it is not claimed to be this
    /// one: the candidate projects, sorted. Never shown as assigned.
    Unverified {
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

fn name(repository: &str) -> String {
    repository
        .rsplit('/')
        .next()
        .unwrap_or(repository)
        .to_ascii_lowercase()
}

/// Place each repository, in the order given, against the directory. GitHub names compare
/// case-insensitively. A board entry is the same repository only when its slug equals the id; one whose
/// slug names another owner is a different repository; one with no slug is `Unverified`, never
/// `Assigned`, because a name alone cannot establish ownership. PI never assigns (D9).
pub fn assign(
    directory: &dyn ProjectDirectory,
    repositories: &[String],
) -> Result<Vec<RepoAssignment>, DirectoryUnavailable> {
    let entries = directory.entries()?;
    Ok(repositories
        .iter()
        .map(|r| {
            let (full, short) = (r.to_ascii_lowercase(), name(r));
            let (mut verified, mut unverified) = (BTreeSet::new(), BTreeSet::new());
            for e in &entries {
                for b in e.repositories.iter().filter(|b| name(&b.name) == short) {
                    match &b.slug {
                        Some(s) if s.to_ascii_lowercase() == full => verified.insert(&e.project),
                        Some(_) => false,
                        None => unverified.insert(&e.project),
                    };
                }
            }
            let list = |set: BTreeSet<&String>| set.into_iter().cloned().collect::<Vec<_>>();
            let assignment = match (verified.is_empty(), unverified.is_empty()) {
                (false, _) => Assignment::Assigned {
                    projects: list(verified),
                },
                (true, false) => Assignment::Unverified {
                    projects: list(unverified),
                },
                (true, true) => Assignment::Unassigned,
            };
            RepoAssignment {
                repository: r.clone(),
                assignment,
            }
        })
        .collect())
}
