//! Versioned observations. No source mutation or canonical decision commands.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub mod cargo;
pub mod code;
pub mod content;
pub mod continuity;
pub mod dossier;
pub mod evaluation;
pub mod evidence;
pub mod handoff;
pub mod initiative;
pub mod knowledge;
pub mod ledger;
pub mod memory;
pub mod overlap;
pub mod prioritization;
pub mod recommendation;
pub mod registry;
pub mod scip;
pub mod source;
pub mod taxonomy;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Inferred,
    Observed,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Unknown,
    Active,
    Dormant,
    Blocked,
    Completed,
    Superseded,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Observed,
    Planned,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub lifecycle: Lifecycle,
    pub classification: Classification,
    pub evidence_ids: Vec<String>,
    pub next_action: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    pub id: String,
    pub full_name: String,
    pub revision: String,
    pub private: bool,
    pub pushed_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRepository {
    pub project_id: String,
    pub repository_id: String,
    pub classification: Classification,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub id: String,
    pub repository_id: String,
    pub revision: String,
    pub path: String,
    pub url: String,
    pub retrieved_at: String,
    pub sha256: String,
    pub artifact: String,
    pub content: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub id: String,
    pub project_id: String,
    pub capability: String,
    pub status: Status,
    pub evidence_id: String,
    pub excerpt: String,
    pub classification: Classification,
    pub analyzer: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relationship {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub evidence_ids: Vec<String>,
    pub classification: Classification,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portfolio {
    pub schema_version: u32,
    pub captured_at: String,
    pub projects: Vec<Project>,
    pub repositories: Vec<Repository>,
    pub project_repositories: Vec<ProjectRepository>,
    pub evidence: Vec<Evidence>,
    pub observations: Vec<Observation>,
    pub relationships: Vec<Relationship>,
}
fn unique<'a>(ids: impl Iterator<Item = &'a str>) -> Result<HashSet<&'a str>> {
    let mut found = HashSet::new();
    for id in ids {
        if id.is_empty() || !found.insert(id) {
            return Err("empty or duplicate ID".into());
        }
    }
    Ok(found)
}
fn revision(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
impl Portfolio {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            return Err("unsupported schema_version".into());
        }
        let projects = unique(self.projects.iter().map(|p| p.id.as_str()))?;
        let repos = unique(self.repositories.iter().map(|p| p.id.as_str()))?;
        let evidence = unique(self.evidence.iter().map(|p| p.id.as_str()))?;
        unique(self.observations.iter().map(|p| p.id.as_str()))?;
        for r in &self.repositories {
            if !revision(&r.revision) {
                return Err("invalid repository revision".into());
            }
        }
        for p in &self.projects {
            if p.evidence_ids.is_empty()
                || p.evidence_ids
                    .iter()
                    .any(|e| !evidence.contains(e.as_str()))
            {
                return Err("project needs valid evidence".into());
            }
        }
        let mut links = HashSet::new();
        for l in &self.project_repositories {
            if !projects.contains(l.project_id.as_str())
                || !repos.contains(l.repository_id.as_str())
                || !links.insert((&l.project_id, &l.repository_id))
            {
                return Err("invalid project/repository link".into());
            }
        }
        for e in &self.evidence {
            let r = self
                .repositories
                .iter()
                .find(|r| r.id == e.repository_id)
                .ok_or("unknown evidence repository")?;
            let expected = format!(
                "https://github.com/{}/blob/{}/{}",
                r.full_name, e.revision, e.path
            );
            if !revision(&e.revision)
                || e.revision != r.revision
                || e.url != expected
                || e.sha256.len() != 64
                || !e.sha256.bytes().all(|c| c.is_ascii_hexdigit())
                || e.retrieved_at.is_empty()
            {
                return Err("invalid evidence provenance".into());
            }
        }
        for o in &self.observations {
            let e = self
                .evidence
                .iter()
                .find(|e| e.id == o.evidence_id)
                .ok_or("unknown observation evidence")?;
            if !projects.contains(o.project_id.as_str())
                || o.excerpt.is_empty()
                || !e.content.contains(&o.excerpt)
                || o.analyzer.is_empty()
                || o.capability.is_empty()
                || !links.contains(&(&o.project_id, &e.repository_id))
            {
                return Err("unsupported observation".into());
            }
        }
        for r in &self.relationships {
            if !projects.contains(r.from.as_str())
                || !projects.contains(r.to.as_str())
                || r.evidence_ids.is_empty()
                || r.evidence_ids
                    .iter()
                    .any(|e| !evidence.contains(e.as_str()))
            {
                return Err("unsupported relationship".into());
            }
        }
        Ok(())
    }
}
#[derive(Debug, Serialize)]
pub struct Recommendation {
    pub capability: String,
    pub projects: Vec<String>,
    pub evidence_ids: Vec<String>,
    pub confidence: String,
    pub confidence_reason: String,
    pub rationale: String,
    pub tradeoffs: String,
    pub possible_loss: String,
    pub verified_duplicate: bool,
}
#[derive(Debug, Serialize)]
pub struct Context {
    pub project: Project,
    pub repositories: Vec<Repository>,
    pub capabilities: Vec<Observation>,
    pub relationships: Vec<Relationship>,
    pub missing: Vec<String>,
}
