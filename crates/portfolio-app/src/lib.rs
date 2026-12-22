//! Deterministic read-only queries and the local snapshot persistence port.
pub mod activity;
pub mod activity_derive;
pub mod agent_query;
pub mod capability_evidence;
pub mod capability_query;
pub mod capability_view;
pub mod cargo;
pub mod city_view;
pub mod code_graph;
pub mod content;
pub mod continuity;
pub mod depgraph;
pub mod dossier;
pub mod evidence_read;
pub mod github;
pub mod handoff;
pub mod impact_graph;
pub mod impact_tools;
pub mod knowledge_candidates;
pub mod knowledge_import;
pub mod knowledge_read;
pub mod ledger;
pub mod memory_retrieval;
pub mod overlap;
pub mod planning_preview;
pub mod priorities_report;
pub mod priority_report;
pub mod project_directory;
pub mod publication;
pub mod publish_coordinator;
pub mod recommendation;
pub mod registry;
pub mod registry_query;
pub mod registry_store;
pub mod registry_transition;
pub mod scip_provenance;
pub mod scoring;
pub mod source_producer;
pub mod sync;
pub mod sync_view;
pub mod whatif;
pub mod workbench;
use portfolio_domain::source::{
    SourceCapabilities, SourcePage, SourceReadError, SourceReadRequest, SourceScope,
};
use portfolio_domain::*;
use std::collections::BTreeMap;
pub trait PortfolioStore {
    fn ingest(&mut self, portfolio: &Portfolio) -> Result<bool>;
    fn load(&self) -> Result<Portfolio>;
}
/// Reads references through an authorized source adapter.
pub trait SourceReadPort {
    /// Report capabilities available to the caller in this configured scope.
    fn capabilities(
        &self,
        scope: &SourceScope,
    ) -> std::result::Result<SourceCapabilities, SourceReadError>;

    /// Recheck the scope, selected contract, and cursor before reading a page.
    fn read_page(
        &self,
        request: &SourceReadRequest,
    ) -> std::result::Result<SourcePage, SourceReadError>;
}

pub fn identify_overlaps(p: &Portfolio) -> Vec<Recommendation> {
    let mut groups: BTreeMap<&str, Vec<&Observation>> = BTreeMap::new();
    for o in &p.observations {
        groups.entry(&o.capability).or_default().push(o);
    }
    groups.into_iter().filter_map(|(cap, obs)| {
  let mut projects:Vec<_>=obs.iter().map(|o|o.project_id.clone()).collect(); projects.sort();projects.dedup();
  if projects.len()<2 {return None;}
  let planned=obs.iter().any(|o|o.status==Status::Planned);
  Some(Recommendation {capability:cap.into(),projects,evidence_ids:obs.iter().map(|o|o.evidence_id.clone()).collect(),confidence:"moderate".into(),confidence_reason:if planned {"At least one capability is only a documented plan; shared curated labels do not establish equivalent implementations."} else {"Curated evidence shares a capability label; behavior has not been compared."}.into(),rationale:"Compare existing interfaces and reuse revision-bound observations before implementing an overlapping capability. This is a candidate, not a canonical decision.".into(),tradeoffs:"Sharing extraction can reduce drift but introduces adapter/version coordination; retain domain-specific interpretation.".into(),possible_loss:"Consolidation could lose feature/target handling, conservative validation fallback, or change-specific impact semantics; none has been verified equivalent.".into(),verified_duplicate:false})
 }).collect()
}
pub fn project_context(p: &Portfolio, id: &str) -> Result<Context> {
    let project = p
        .projects
        .iter()
        .find(|x| x.id == id)
        .ok_or("unknown project")?
        .clone();
    let ids: Vec<_> = p
        .project_repositories
        .iter()
        .filter(|l| l.project_id == id)
        .map(|l| &l.repository_id)
        .collect();
    Ok(Context {project,repositories:p.repositories.iter().filter(|r|ids.contains(&&r.id)).cloned().collect(),capabilities:p.observations.iter().filter(|o|o.project_id==id).cloned().collect(),relationships:p.relationships.iter().filter(|r|r.from==id || r.to==id).cloned().collect(),missing:vec!["Last meaningful development activity has not been established; pushed_at is metadata only.".into(),"Completed work, blockers, unfinished work and owner decisions require additional authoritative evidence.".into()]})
}
