//! Data for the local workbench (#1048): the agent queries run once under one grant and gathered
//! into a static bundle. The page ranks and decides nothing; every row is an `agent_query` or
//! `registry_query` answer, so the workbench is a view over the query layer, not a second registry.
use crate::activity_derive::DerivedDocument;
use crate::agent_query::{self as aq, Defaults, Query, WireRequest};
use crate::continuity::from_links;
use crate::evidence_read::{EvidenceListing, ScopeRefs};
use crate::knowledge_candidates::KnownEntity;
use crate::knowledge_read::{KnowledgeListing, MemoryListing, ScopeListing};
use crate::project_directory::{self, DirectoryEntry};
use crate::publication::repository_entity_id;
use crate::registry::{DecisionAuthority, RegistryAccess, RegistryModel};
use crate::registry_query as rq;
use portfolio_domain::continuity::{
    self as cont, Basis, Cite, Family, Field, Observation, ResumeInput, Standing,
};
use portfolio_domain::registry::ActivityKind;
use portfolio_domain::registry::EntityKind;
use portfolio_domain::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use std::collections::BTreeSet;

/// How complete a source was when the snapshot was made.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Complete,
    Partial,
}

/// One row of the freshness table: where data came from, when it was observed and what is missing.
/// A source the operator did not provide has no row; the page says "not provided" itself.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SourceStatus {
    pub id: String,
    pub label: String,
    pub kind: String,
    /// The source's own observation time, never the time the snapshot was made. `None` is unknown.
    pub observed_at: Option<String>,
    /// For the registry only: the knowledge cutoff the queries ran at. It defaults to the clock, so it
    /// says what the page asked for, never when the registry was observed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff: Option<String>,
    pub state: SourceState,
    pub gaps: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    contract: String,
    sources: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    label: String,
    kind: String,
    path: String,
    /// The configuration the derived file must have been derived under (D93). Required for `derived`.
    config: Option<String>,
}

/// A manifest source after its checks: the freshness row and, for a derived file, the document the
/// Activity view reads. Only `sources_from_manifest` builds one, and only after the binding matched.
#[derive(Clone, Debug)]
pub struct LoadedSource {
    pub status: SourceStatus,
    derived: Option<DerivedDocument>,
    knowledge: Option<Vec<ScopeListing>>,
    memories: Option<MemoryListing>,
    handoff: Option<Vec<Json>>,
    evidence: Option<Vec<ScopeRefs>>,
    priorities: Option<crate::priorities_report::Input>,
    directory: Option<Vec<DirectoryEntry>>,
}

/// The reviewed scope lists of the read policy (D113). Knowledge and memory sources are cut to
/// them when the page is built, so a scope that was granted when its file was saved but is not
/// granted now leaves no trace (D43).
pub struct ScopeGrants<'a> {
    pub knowledge: &'a [String],
    pub memory: &'a [String],
    /// Repositories whose handoff records may be read (D43, U4).
    pub handoff: &'a [String],
    /// Evidence scopes the policy lists (U6, D43).
    pub evidence: &'a [String],
    /// Source scopes the registry grant can read now. A derived file must be bound to one of them, so
    /// an empty list refuses every derived source (fail closed).
    pub registry: &'a [String],
}

/// What a configuration file says about its source: the scope id and the token-free sync binding (D93).
pub struct ConfigBinding {
    pub scope_id: String,
    pub binding: String,
}

/// Read the operator manifest. `read` loads a source file by its manifest path and `binding` gives the
/// token-free source binding of a configuration file (D93); the caller owns all I/O. Unknown contracts,
/// kinds, fields, repeated ids, a second derived source, or a derived file whose binding is not the
/// configuration's are refused, never skipped or shown (D21, D93).
pub fn sources_from_manifest(
    manifest: &[u8],
    read: &dyn Fn(&str) -> Result<Vec<u8>>,
    binding: &dyn Fn(&str) -> Result<ConfigBinding>,
    grants: &ScopeGrants,
    handoff: &dyn Fn(&str) -> Result<Vec<Json>>,
) -> Result<Vec<LoadedSource>> {
    let m: Manifest = serde_json::from_slice(manifest)?;
    if m.contract != SOURCES_CONTRACT {
        return Err(format!("sources manifest must declare contract {SOURCES_CONTRACT}").into());
    }
    if m.sources.len() > MAX_SOURCES {
        return Err(format!("sources manifest holds more than {MAX_SOURCES} sources").into());
    }
    // Uniqueness is a property of the whole manifest, checked before any entry is loaded or filtered by
    // the grant: a source dropped because nothing in it is granted must still count, or the manifest's
    // validity would depend on who is looking.
    let (mut ids, mut kinds) = (BTreeSet::new(), BTreeSet::new());
    for e in &m.sources {
        if e.id == "registry" || !ids.insert(e.id.as_str()) {
            return Err(format!("sources manifest repeats the id {:?}", e.id).into());
        }
        if !kinds.insert(e.kind.as_str()) {
            return Err(format!("sources manifest names more than one {} source", e.kind).into());
        }
    }
    let mut out: Vec<LoadedSource> = Vec::new();
    for e in m.sources {
        if e.id == "registry" || out.iter().any(|s| s.status.id == e.id) {
            return Err(format!("sources manifest repeats the id {:?}", e.id).into());
        }
        let loaded = match e.kind.as_str() {
            "handoff" => {
                if out.iter().any(|s| s.handoff.is_some()) {
                    return Err("sources manifest names more than one handoff source".into());
                }
                // Nothing granted: the database is not even opened and no row is shown (D43).
                if grants.handoff.is_empty() {
                    continue;
                }
                handoff_source(&e, handoff(&e.path)?)
            }
            "directory" => {
                if out.iter().any(|s| s.directory.is_some()) {
                    return Err("sources manifest names more than one directory source".into());
                }
                directory_source(&e, &read(&e.path)?)?
            }
            "priorities" => {
                if out.iter().any(|s| s.priorities.is_some()) {
                    return Err("sources manifest names more than one priorities source".into());
                }
                priorities_source(&e, &read(&e.path)?)?
            }
            "evidence" => {
                if out.iter().any(|s| s.evidence.is_some()) {
                    return Err("sources manifest names more than one evidence source".into());
                }
                match evidence_source(&e, &read(&e.path)?, grants)? {
                    Some(l) => l,
                    // Nothing in the file is granted now: no row, no section, no error (D43).
                    None => continue,
                }
            }
            "knowledge" | "memory" => {
                let one = |s: &LoadedSource| {
                    if e.kind == "knowledge" {
                        s.knowledge.is_some()
                    } else {
                        s.memories.is_some()
                    }
                };
                if out.iter().any(one) {
                    return Err(
                        format!("sources manifest names more than one {} source", e.kind).into(),
                    );
                }
                match granted_source(&e, &read(&e.path)?, grants)? {
                    Some(l) => l,
                    // Nothing in the file is granted now: no row, no section, no error (D43).
                    None => continue,
                }
            }
            "derived" => {
                if out.iter().any(|s| s.derived.is_some()) {
                    return Err("sources manifest names more than one derived source".into());
                }
                derived_source(&e, &read(&e.path)?, binding, grants)?
            }
            other => return Err(format!("unknown source kind {other:?} for {:?}", e.id).into()),
        };
        out.push(loaded);
    }
    Ok(out)
}

/// The board's project and repository list as an exported file (#1718, D161). Parsed and checked here;
/// it is only read against the repositories the registry grant can see when the page is built. Its own
/// freshness is unknown, so `observed_at` is null. A contradictory or unreadable file is refused.
fn directory_source(e: &Entry, bytes: &[u8]) -> Result<LoadedSource> {
    let entries = project_directory::parse(bytes)
        .map_err(|err| format!("source {:?} is not a project directory: {}", e.id, err.0))?;
    Ok(LoadedSource {
        status: SourceStatus {
            id: e.id.clone(),
            label: e.label.clone(),
            kind: e.kind.clone(),
            observed_at: None,
            cutoff: None,
            state: SourceState::Complete,
            gaps: Vec::new(),
        },
        derived: None,
        knowledge: None,
        memories: None,
        handoff: None,
        evidence: None,
        priorities: None,
        directory: Some(entries),
    })
}

/// Which visible repositories the board directory places, and which it does not (#1718, D161).
/// Only repositories the registry grant can see are listed, so a hidden one leaves no trace (D43), and
/// the board's own list is never copied: a board repo PI does not see is not shown. `null` means no
/// directory source was named, never "everything unassigned".
fn unassigned(extra: &[LoadedSource], repositories: &[String]) -> Result<Json> {
    let Some(s) = extra.iter().find(|s| s.directory.is_some()) else {
        return Ok(Json::Null);
    };
    let entries = s.directory.clone().unwrap_or_default();
    let rows = project_directory::assign(&entries, repositories).map_err(|e| e.0)?;
    Ok(json!({"source": s.status.id, "repositories": rows}))
}

/// The operator's priorities input (U7, D126). Parsed and checked here; it is cut to the registry grant
/// and ranked only when the page is built, so a subject the caller cannot see moves nothing.
fn priorities_source(e: &Entry, bytes: &[u8]) -> Result<LoadedSource> {
    let input = crate::priorities_report::Input::parse(bytes)
        .map_err(|err| format!("source {:?} is not a priorities input: {err}", e.id))?;
    Ok(LoadedSource {
        status: SourceStatus {
            id: e.id.clone(),
            label: e.label.clone(),
            kind: e.kind.clone(),
            observed_at: None,
            cutoff: None,
            state: SourceState::Complete,
            gaps: Vec::new(),
        },
        derived: None,
        knowledge: None,
        memories: None,
        handoff: None,
        evidence: None,
        priorities: Some(input),
        directory: None,
    })
}

/// A saved `evidence-read` file, cut to the scopes the policy lists now. `None` when nothing is left.
fn evidence_source(e: &Entry, bytes: &[u8], grants: &ScopeGrants) -> Result<Option<LoadedSource>> {
    let l: EvidenceListing = serde_json::from_slice(bytes)
        .map_err(|err| format!("source {:?} is not an evidence listing: {err}", e.id))?;
    if l.contract != crate::evidence_read::CONTRACT {
        return Err(format!(
            "source {:?} is not a {} file",
            e.id,
            crate::evidence_read::CONTRACT
        )
        .into());
    }
    let scopes: Vec<ScopeRefs> = l
        .scopes
        .into_iter()
        .filter(|s| grants.evidence.contains(&s.scope))
        .collect();
    if scopes.is_empty() {
        return Ok(None);
    }
    let cut = scopes.iter().filter(|s| s.truncated).count();
    let gaps = if cut > 0 {
        vec![format!(
            "{cut} scopes hold more refs than the {} listed",
            crate::evidence_read::MAX_REFS
        )]
    } else {
        Vec::new()
    };
    Ok(Some(LoadedSource {
        status: SourceStatus {
            id: e.id.clone(),
            label: e.label.clone(),
            kind: e.kind.clone(),
            observed_at: Some(l.observed_at),
            cutoff: None,
            state: if gaps.is_empty() {
                SourceState::Complete
            } else {
                SourceState::Partial
            },
            gaps,
        },
        derived: None,
        knowledge: None,
        memories: None,
        handoff: None,
        evidence: Some(scopes),
        priorities: None,
        directory: None,
    }))
}

/// A saved `knowledge-read` or `memory-read` file, cut to the scopes the policy lists now. `None`
/// when nothing is left, so an ungranted source is indistinguishable from one never named.
fn granted_source(e: &Entry, bytes: &[u8], grants: &ScopeGrants) -> Result<Option<LoadedSource>> {
    let (observed_at, knowledge, memories) = if e.kind == "knowledge" {
        let l: KnowledgeListing = serde_json::from_slice(bytes)
            .map_err(|err| format!("source {:?} is not a knowledge listing: {err}", e.id))?;
        if l.contract != crate::knowledge_read::CONTRACT {
            return Err(format!(
                "source {:?} is not a {} file",
                e.id,
                crate::knowledge_read::CONTRACT
            )
            .into());
        }
        let scopes: Vec<ScopeListing> = l
            .scopes
            .into_iter()
            .filter(|s| grants.knowledge.contains(&s.scope))
            .collect();
        if scopes.is_empty() {
            return Ok(None);
        }
        (l.observed_at, Some(scopes), None)
    } else {
        let l: MemoryListing = serde_json::from_slice(bytes)
            .map_err(|err| format!("source {:?} is not a memory listing: {err}", e.id))?;
        if l.contract != crate::knowledge_read::MEMORY_CONTRACT {
            return Err(format!(
                "source {:?} is not a {} file",
                e.id,
                crate::knowledge_read::MEMORY_CONTRACT
            )
            .into());
        }
        if !grants.memory.contains(&l.scope) {
            return Ok(None);
        }
        (l.observed_at.clone(), None, Some(l))
    };
    let mut gaps = Vec::new();
    if let Some(m) = &memories {
        if !m.trimmed_ids.is_empty() {
            gaps.push(format!(
                "{} memories did not fit the search budget",
                m.trimmed_ids.len()
            ));
        }
        if m.next_offset.is_some() {
            gaps.push("the search has more pages than this file holds".to_string());
        }
    }
    Ok(Some(LoadedSource {
        status: SourceStatus {
            id: e.id.clone(),
            label: e.label.clone(),
            kind: e.kind.clone(),
            observed_at: Some(observed_at),
            cutoff: None,
            state: if gaps.is_empty() {
                SourceState::Complete
            } else {
                SourceState::Partial
            },
            gaps,
        },
        derived: None,
        knowledge,
        memories,
        handoff: None,
        evidence: None,
        priorities: None,
        directory: None,
    }))
}

/// Handoff records already cut to the current grant. The history carries no time of its own, so its
/// observation time is unknown rather than the time the page was built.
fn handoff_source(e: &Entry, records: Vec<Json>) -> LoadedSource {
    let capped = records.len() >= HANDOFF_LIST_LIMIT;
    let gaps = if capped {
        vec![format!(
            "only the newest {HANDOFF_LIST_LIMIT} records are shown"
        )]
    } else {
        Vec::new()
    };
    LoadedSource {
        status: SourceStatus {
            id: e.id.clone(),
            label: e.label.clone(),
            kind: e.kind.clone(),
            observed_at: None,
            cutoff: None,
            state: if capped {
                SourceState::Partial
            } else {
                SourceState::Complete
            },
            gaps,
        },
        derived: None,
        knowledge: None,
        memories: None,
        handoff: Some(records),
        evidence: None,
        priorities: None,
        directory: None,
    }
}

/// The history store lists at most this many records (D97).
const HANDOFF_LIST_LIMIT: usize = 100;

fn derived_source(
    e: &Entry,
    bytes: &[u8],
    binding: &dyn Fn(&str) -> Result<ConfigBinding>,
    grants: &ScopeGrants,
) -> Result<LoadedSource> {
    let d: DerivedDocument = serde_json::from_slice(bytes)
        .map_err(|err| format!("source {:?} is not a derived document: {err}", e.id))?;
    d.check_supported()
        .map_err(|err| format!("source {:?}: {err}", e.id))?;
    let config = e.config.as_deref().ok_or_else(|| {
        format!(
            "derived source {:?} needs a config to check its binding",
            e.id
        )
    })?;
    let bound = binding(config)?;
    if !grants.registry.contains(&bound.scope_id) {
        return Err(format!(
            "derived source {:?} is bound to a source scope the registry grant does not authorize",
            e.id
        )
        .into());
    }
    if d.source_binding != bound.binding {
        return Err(format!(
            "derived source {:?} is for another scope or grant; run development and derive again",
            e.id
        )
        .into());
    }
    Ok(LoadedSource {
        status: SourceStatus {
            id: e.id.clone(),
            label: e.label.clone(),
            kind: e.kind.clone(),
            observed_at: Some(d.snapshot_generated_at.clone()),
            cutoff: None,
            state: SourceState::Complete,
            gaps: Vec::new(),
        },
        derived: Some(d),
        knowledge: None,
        memories: None,
        handoff: None,
        evidence: None,
        priorities: None,
        directory: None,
    })
}

pub const SCHEMA: &str = "portfolio-workbench-v2";
/// Contract of the operator manifest that names extra sources read at snapshot time (D107).
pub const SOURCES_CONTRACT: &str = "portfolio-workbench-sources-v1";
/// Upper bound on manifest entries, so a bundle stays bounded.
const MAX_SOURCES: usize = 32;
const PAGE: usize = 100;
/// Upper bound on pages followed per query, so a bundle is always bounded.
const MAX_PAGES: usize = 20;

fn all(
    model: &RegistryModel,
    d: &Defaults,
    q: Query,
    activity: Option<&DerivedDocument>,
    access: &impl RegistryAccess,
    auth: &impl DecisionAuthority,
) -> Result<(Vec<Json>, bool, bool)> {
    let (mut items, mut cursor, mut partial, mut cut) = (Vec::new(), None, false, false);
    for page in 0..=MAX_PAGES {
        let r = aq::query_with(
            model,
            &WireRequest {
                contract: aq::CONTRACT.into(),
                knowledge: d.knowledge.clone(),
                effective: d.effective.clone(),
                stale_before: d.stale_before.clone(),
                limit: PAGE,
                cursor: cursor.take(),
                query: q.clone(),
            },
            access,
            auth,
            activity,
        )?;
        partial |= r.partial;
        items.extend(r.items);
        match r.next_cursor {
            Some(c) if page < MAX_PAGES => cursor = Some(c),
            Some(_) => cut = true,
            None => break,
        }
    }
    Ok((items, partial, cut))
}

/// Build the bundle under the caller's current grant. `scope` labels every view with the grant it
/// was built under (record count only, never ids), so the scope persists across views.
pub fn bundle(
    model: &RegistryModel,
    d: &Defaults,
    scope_sources: usize,
    extra_sources: &[LoadedSource],
    access: &impl RegistryAccess,
    auth: &impl DecisionAuthority,
) -> Result<Json> {
    let flags = std::cell::Cell::new((false, false));
    let run = |q: Query| -> Result<Vec<Json>> {
        let (items, p, t) = all(model, d, q, None, access, auth)?;
        let (a, b) = flags.get();
        flags.set((a | p, b | t));
        Ok(items)
    };
    let mut projects = Vec::new();
    for kind in [EntityKind::Project, EntityKind::Repository] {
        let mut cursor = None;
        loop {
            let page = model.query(
                &rq::Request {
                    contract: rq::CONTRACT.into(),
                    knowledge: d.knowledge.clone(),
                    effective: d.effective.clone(),
                    stale_before: Some(d.stale_before.clone()),
                    limit: PAGE,
                    cursor: cursor.take(),
                    query: rq::Query::Entities { kind: Some(kind) },
                },
                access,
                auth,
            )?;
            projects.extend(page["items"].as_array().cloned().unwrap_or_default());
            match page["next_cursor"].as_str() {
                Some(c) => cursor = Some(c.to_string()),
                None => break,
            }
        }
    }
    let mut details = Vec::new();
    for p in &projects {
        let Some(id) = p["entity"]["id"].as_str() else {
            continue;
        };
        let project = id.to_string();
        details.push(json!({
            "id": id,
            "context": run(Query::GetProjectContext { project: project.clone() })?.into_iter().next(),
            "relationships": run(Query::ExplainProjectRelationships { project: project.clone() })?,
            "similar": run(Query::FindSimilarProjects { project: project.clone() })?,
            "next_actions": run(Query::RecommendNextAction { project })?,
        }));
    }
    let mut out = json!({
        "schema": SCHEMA,
        "scope": {"readable_sources": scope_sources, "knowledge": d.knowledge, "effective": d.effective, "stale_before": d.stale_before},
        "projects": projects.iter().map(|p| p["entity"].clone()).collect::<Vec<_>>(),
        "details": details,
        "capabilities": run(Query::FindExistingCapability { capability: None })?,
        "duplicates": run(Query::IdentifyDuplicates)?,
        "consolidation": run(Query::RecommendConsolidation)?,
        "priorities": run(Query::GetPortfolioPriorities)?,
    });
    let (partial, truncated) = flags.get();
    out["partial"] = json!(partial);
    out["truncated"] = json!(truncated);
    let view = model.view(&d.knowledge, &d.effective, access, auth)?;
    let visible: BTreeSet<String> = view
        .entities
        .iter()
        .filter(|e| e.kind == EntityKind::Repository)
        .map(|e| e.id.clone())
        .collect();
    out["sources"] = json!(sources(d, partial, truncated, extra_sources, &visible));
    out["activity"] = activity(model, d, extra_sources, access, auth)?;
    out["knowledge"] = knowledge(extra_sources);
    out["evidence"] = evidence(extra_sources);
    let entity_ids: BTreeSet<String> = view.entities.iter().map(|e| e.id.clone()).collect();
    out["whatif"] = whatif(extra_sources, &entity_ids);
    let known: Vec<KnownEntity> = view
        .entities
        .iter()
        .map(|e| KnownEntity {
            id: e.id.clone(),
            name: e.label.clone(),
        })
        .collect();
    let project_ids: BTreeSet<String> = view
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Project | EntityKind::Repository))
        .map(|e| e.id.clone())
        .collect();
    out["resume"] = resume(d, &known, &project_ids, &visible, extra_sources)?;
    out["proposals"] = proposals(extra_sources);
    let mut repo_names: Vec<String> = view
        .entities
        .iter()
        .filter(|e| e.kind == EntityKind::Repository)
        .map(|e| e.label.clone())
        .collect();
    repo_names.sort();
    out["unassigned"] = unassigned(extra_sources, &repo_names)?;
    Ok(out)
}

/// Advisory activity candidates from the verified derived source, read through the same
/// `get_activity_candidates` query as the CLI and MCP, so the grant is rechecked and hidden
/// repositories leave no trace. With no derived source the section says so and holds no items.
fn activity(
    model: &RegistryModel,
    d: &Defaults,
    extra: &[LoadedSource],
    access: &impl RegistryAccess,
    auth: &impl DecisionAuthority,
) -> Result<Json> {
    let Some(source) = extra.iter().find(|s| s.derived.is_some()) else {
        return Ok(json!({"source": null, "items": [], "truncated": false}));
    };
    let (items, _, truncated) = all(
        model,
        d,
        Query::GetActivityCandidates { project: None },
        source.derived.as_ref(),
        access,
        auth,
    )?;
    Ok(json!({"source": source.status.id, "items": items, "truncated": truncated}))
}

/// What the page can honestly say about restarting each project, from the verified derived source alone.
/// The visible entities come from the registry grant (D123), so a project the caller cannot see gets no
/// row. Link candidates become dependencies and the newest observed work of a linked repository becomes
/// last activity, both labelled inferred because the link is a name match (D94). Registry relations,
/// Board links, knowledge and memory are not gathered here, and each project's `sources` says so.
fn resume(
    d: &Defaults,
    known: &[KnownEntity],
    project_ids: &BTreeSet<String>,
    visible: &BTreeSet<String>,
    extra: &[LoadedSource],
) -> Result<Json> {
    let Some(doc) = extra.iter().find_map(|s| s.derived.as_ref()) else {
        return Ok(json!({"source": null, "projects": [], "without_links": 0}));
    };
    let source = extra
        .iter()
        .find(|s| s.derived.is_some())
        .map(|s| s.status.id.clone());
    let links: Vec<_> = doc
        .derived
        .links
        .iter()
        .filter(|l| visible.contains(&repository_entity_id(l.repo_id)))
        .cloned()
        .collect();
    let sources = [
        (Family::Registry, cont::SourceStatus::Available),
        (Family::Activity, cont::SourceStatus::Available),
        (Family::Knowledge, cont::SourceStatus::Unavailable),
        (Family::Memory, cont::SourceStatus::Unavailable),
        (Family::Board, cont::SourceStatus::Unavailable),
    ];
    let (mut rows, mut without_links) = (Vec::new(), 0usize);
    for project in known.iter().filter(|e| project_ids.contains(&e.id)) {
        let mine: Vec<_> = links
            .iter()
            .filter(|l| l.project_id == project.id)
            .collect();
        if mine.is_empty() {
            without_links += 1;
            continue;
        }
        let mut observations: Vec<Observation> = from_links(&project.id, known, &links, &[], &[]);
        for o in &doc.derived.observations {
            if o.kind != ActivityKind::MeaningfulWork || o.occurred_at.is_none() {
                continue;
            }
            if !mine.iter().any(|l| l.repo_id == o.repo_id) {
                continue;
            }
            observations.push(Observation {
                field: Field::LastMeaningfulActivity,
                text: o.description.clone(),
                basis: Basis::Inferred,
                source: Cite {
                    family: Family::Activity,
                    locator: repository_entity_id(o.repo_id),
                },
                observed_at: o.occurred_at.clone(),
                standing: if o.complete {
                    Standing::Current
                } else {
                    Standing::Uncertain
                },
            });
        }
        let input = ResumeInput {
            project_id: project.id.clone(),
            name: project.name.clone(),
            as_of: d.effective.clone(),
            stale_after_days: doc.window_days,
            dormant_after_days: doc.window_days,
            sources: sources.iter().copied().collect(),
            last_push: None,
            observations,
        };
        let r =
            cont::resume(&input).map_err(|_| "the effective time is not an RFC 3339 timestamp")?;
        rows.push(serde_json::to_value(r)?);
    }
    Ok(json!({"source": source, "projects": rows, "without_links": without_links}))
}

/// Proposals and refusals from the granted handoff history. A recommendation is not stored anywhere,
/// and a proposal carries no approved state, so those two are `null` (unavailable), never empty.
fn proposals(extra: &[LoadedSource]) -> Json {
    let history = extra.iter().find(|s| s.handoff.is_some());
    json!({
        "history": history.map(|s| json!({"source": s.status.id, "records": s.handoff})),
        "recommendations": null,
        "owner_decisions": null,
    })
}

/// The priority report and what-if comparisons, built from the operator's input after it is cut to the
/// subjects the registry grant can see (D123). `null` when no priorities source is named: shown as
/// unavailable, never as an empty ranking.
fn whatif(extra: &[LoadedSource], visible: &BTreeSet<String>) -> Json {
    let found = extra
        .iter()
        .find_map(|s| s.priorities.as_ref().map(|input| (&s.status.id, input)));
    let Some((id, input)) = found else {
        return Json::Null;
    };
    let mut v = crate::priorities_report::build(input, Some(visible));
    v["source"] = json!(id);
    v
}

/// Evidence refs from the granted scopes: ids, times, digests and the opaque access scope only. The two
/// times are kept apart and unknown stays null. No source named or granted is `null`, shown as unavailable.
fn evidence(extra: &[LoadedSource]) -> Json {
    match extra.iter().find(|s| s.evidence.is_some()) {
        Some(s) => json!({"source": s.status.id, "scopes": s.evidence}),
        None => Json::Null,
    }
}

/// Imported knowledge and memories from the granted, named sources. Document text is never here.
/// Candidates have no reader yet, and the section says so rather than showing none.
fn knowledge(extra: &[LoadedSource]) -> Json {
    let documents = extra.iter().find(|s| s.knowledge.is_some());
    let memories = extra.iter().find(|s| s.memories.is_some());
    json!({
        "documents": documents.map(|s| json!({"source": s.status.id, "scopes": s.knowledge})),
        "memories": memories.map(|s| json!({"source": s.status.id, "listing": s.memories})),
        "candidates": null,
    })
}

/// A derived source's completeness under the current grant: only repositories the caller can see
/// count, so a hidden repository can never change what is shown (D43). Mirrors the agent query's
/// `snapshot_complete`: a visible repository that was not observed, or observed only in part, is a gap.
fn scoped_status(
    mut status: SourceStatus,
    d: &DerivedDocument,
    visible: &BTreeSet<String>,
) -> SourceStatus {
    let seen = |id: u64| visible.contains(&repository_entity_id(id));
    let unread = d.unavailable.iter().filter(|id| seen(**id)).count();
    let partial = d
        .derived
        .observations
        .iter()
        .filter(|o| !o.complete && seen(o.repo_id))
        .count();
    let mut gaps = Vec::new();
    if unread > 0 {
        gaps.push(format!("{unread} repositories were not observed"));
    }
    if partial > 0 {
        gaps.push(format!("{partial} repositories were observed only in part"));
    }
    status.state = if gaps.is_empty() {
        SourceState::Complete
    } else {
        SourceState::Partial
    };
    status.gaps = gaps;
    status
}

/// The freshness table: the registry first, then the operator's sources in manifest order.
fn sources(
    d: &Defaults,
    partial: bool,
    truncated: bool,
    extra: &[LoadedSource],
    visible: &BTreeSet<String>,
) -> Vec<SourceStatus> {
    let mut gaps = Vec::new();
    if partial {
        gaps.push("the registry declares a whole-registry gap".to_string());
    }
    if truncated {
        gaps.push("more rows exist than this snapshot holds".to_string());
    }
    let registry = SourceStatus {
        id: "registry".into(),
        label: "Registry".into(),
        kind: "registry".into(),
        observed_at: None,
        cutoff: Some(d.knowledge.clone()),
        state: if gaps.is_empty() {
            SourceState::Complete
        } else {
            SourceState::Partial
        },
        gaps,
    };
    std::iter::once(registry)
        .chain(extra.iter().map(|s| match &s.derived {
            Some(doc) => scoped_status(s.status.clone(), doc, visible),
            None => s.status.clone(),
        }))
        .collect()
}

/// Embed `bundle` in the page template. Every `<` is escaped (valid JSON) so evidence text can neither
/// close the script nor open an HTML comment or nested script that would stop it closing.
pub fn render(template: &str, bundle: &Json) -> Result<String> {
    const MARK: &str = "null /*BUNDLE*/";
    if template.matches(MARK).count() != 1 {
        return Err("workbench template must contain the bundle marker exactly once".into());
    }
    let data = serde_json::to_string(bundle)?
        .replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    Ok(template.replace(MARK, &data))
}
