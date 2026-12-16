//! `knowledge-import`: import one authorized export into the local knowledge store (D96).
use portfolio_adapters::{knowledge, knowledge_store::KnowledgeSqliteStore};
use portfolio_app::knowledge_import::{import, tombstone};
use portfolio_domain::knowledge::{Coverage, ImportBatch, ImportLimits, Retention};
use portfolio_domain::source::{SourceKind, SourceScope};
use portfolio_domain::Result;
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;

/// `DATABASE SCOPE_ID FORMAT INPUT [--source-id ID] [--coverage unknown|complete] [--tombstone ID]... [--retain-original]`
pub fn run(args: &[String]) -> Result<Value> {
    let [database, scope_id, format, input, flags @ ..] = args else {
        return Err("knowledge-import needs DATABASE SCOPE_ID FORMAT INPUT".into());
    };
    let (mut source_id, mut coverage, mut tombstones) = (None, Coverage::Unknown, Vec::new());
    let mut retention = Retention::DigestOnly;
    let mut flags = flags.iter().peekable();
    while let Some(flag) = flags.next() {
        if flag == "--retain-original" {
            retention = Retention::KeepOriginal;
            continue;
        }
        let value = flags.next().ok_or("a flag needs a value")?;
        match flag.as_str() {
            "--source-id" => source_id = Some(value.clone()),
            "--coverage" => {
                coverage = match value.as_str() {
                    "unknown" => Coverage::Unknown,
                    "complete" => Coverage::Complete,
                    _ => return Err("--coverage is unknown or complete".into()),
                }
            }
            "--tombstone" => tombstones.push(value.clone()),
            other => return Err(format!("unknown flag {other}").into()),
        }
    }
    let scope = SourceScope {
        source: SourceKind::ConversationExport,
        id: scope_id.clone(),
    };
    let limits = ImportLimits::default();
    // Bounded read: a FIFO, /dev/zero or a growing file can never exceed the import limit in memory.
    let mut bytes = Vec::new();
    std::fs::File::open(input)?
        .take(limits.max_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limits.max_bytes {
        return Err("input is larger than the import byte limit".into());
    }
    let (batch, skipped_empty): (ImportBatch, Vec<String>) = match format.as_str() {
        "markdown" => {
            let id = source_id
                .or_else(|| {
                    Path::new(input)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .ok_or("--source-id is required")?;
            (
                knowledge::parse_markdown(&scope, &id, &bytes, coverage, limits)
                    .map_err(|e| format!("cannot import: {e:?}"))?,
                Vec::new(),
            )
        }
        "chatgpt" => {
            let p = knowledge::parse_chatgpt_conversations(&scope, &bytes, coverage, limits)
                .map_err(|e| format!("cannot import: {e:?}"))?;
            (p.batch, p.skipped_empty)
        }
        _ => return Err("FORMAT is markdown or chatgpt".into()),
    };
    let mut store = KnowledgeSqliteStore::open(Path::new(database))
        .map_err(|e| format!("cannot open knowledge store: {e:?}"))?;
    // Nothing cancels a command-line import; cancellation stays a library property (D96).
    let report = import(&mut store, &scope, &batch, retention, None, || false)
        .map_err(|e| format!("cannot import: {e:?}"))?;
    let mut tombstoned = report.tombstoned;
    for id in &tombstones {
        if tombstone(&mut store, &scope, id).map_err(|e| format!("cannot tombstone: {e:?}"))? {
            tombstoned.push(id.clone());
        }
    }
    let outcomes: Vec<Value> = report
        .outcomes
        .iter()
        .map(|(id, o)| json!({"source_id": id, "outcome": format!("{o:?}").to_lowercase()}))
        .collect();
    Ok(json!({
        "schema_version": 1,
        "scope": scope_id,
        "artifact_sha256": batch.artifact_sha256,
        "coverage": coverage,
        "retention": retention,
        "outcomes": outcomes,
        "tombstoned": tombstoned,
        "skipped_empty": skipped_empty,
    }))
}

/// `knowledge-read DATABASE POLICY_JSON [SCOPE_ID]` (U3a): list granted scopes, metadata only.
/// `granted` is the policy's `knowledge_scopes`. A named scope the grant does not list answers
/// exactly like an empty one, so the grant is not revealed by the error (D43). Never creates the store.
pub fn read(
    database: &str,
    granted: &[String],
    scope: Option<&String>,
    now: &str,
) -> Result<Value> {
    let wanted: Vec<&String> = match scope {
        Some(s) => granted.iter().filter(|g| *g == s).collect(),
        None => granted.iter().collect(),
    };
    let store = portfolio_adapters::knowledge_store::KnowledgeSqliteStore::open_existing(
        Path::new(database),
    )
    .map_err(|e| format!("knowledge store: {e:?}"))?;
    let mut scopes = Vec::new();
    for id in wanted {
        let listing = portfolio_app::knowledge_read::list_scope(&store, id)
            .map_err(|e| format!("knowledge store: {e:?}"))?;
        // A scope with no documents is left out, so a granted-but-empty or absent scope answers exactly
        // like an ungranted one: the response never says which of the three it was (D43).
        if !listing.documents.is_empty() {
            scopes.push(listing);
        }
    }
    Ok(
        json!({"contract": portfolio_app::knowledge_read::CONTRACT, "observed_at": now, "scopes": scopes}),
    )
}

/// `evidence-import DATABASE BINDING SCOPE_ID EXPORT_JSON` (U6 feed, D100/D101): append one operator-supplied
/// `ledger-evidence-export-v1` file to the local evidence store under `binding`, all or nothing. The export's
/// scope must equal `SCOPE_ID`. Re-importing the same file adds nothing; a changed ref is refused.
pub fn import_evidence(
    database: &str,
    binding: &str,
    scope_id: &str,
    input: &str,
) -> Result<Value> {
    if binding.is_empty() {
        return Err("BINDING must not be empty".into());
    }
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(input)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("export is larger than the import byte limit".into());
    }
    let scope = SourceScope {
        source: SourceKind::Ledger,
        id: scope_id.to_string(),
    };
    let set = portfolio_adapters::ledger_export::parse_export_v1(&bytes, &scope)
        .map_err(|e| format!("cannot import: {e:?}"))?;
    let mut store =
        portfolio_adapters::evidence_store::EvidenceSqliteStore::open(Path::new(database))
            .map_err(|e| format!("evidence store: {e:?}"))?;
    let done = store
        .append(&set, binding)
        .map_err(|e| format!("evidence store: {e:?}"))?;
    Ok(
        json!({"schema_version": 1, "scope": scope_id, "inserted": done.inserted, "unchanged": done.unchanged}),
    )
}

/// `evidence-read DATABASE POLICY_JSON BINDING [SCOPE_ID]` (U6): the refs of the scopes the policy's
/// `evidence_scopes` lists now, from an existing evidence store opened read-only. The store is keyed by
/// the grant binding it was appended under, so another binding's refs are invisible. A scope with no
/// refs is left out, so granted-but-empty, absent and ungranted answer alike (D43).
pub fn read_evidence(
    database: &str,
    binding: &str,
    granted: &[String],
    scope: Option<&String>,
    now: &str,
) -> Result<Value> {
    let wanted: Vec<&String> = match scope {
        Some(s) => granted.iter().filter(|g| *g == s).collect(),
        None => granted.iter().collect(),
    };
    let store =
        portfolio_adapters::evidence_store::EvidenceSqliteStore::open_existing(Path::new(database))
            .map_err(|e| format!("evidence store: {e:?}"))?;
    let mut scopes = Vec::new();
    for id in wanted {
        let refs = store
            .list(binding, id)
            .map_err(|e| format!("evidence store: {e:?}"))?;
        if !refs.is_empty() {
            scopes.push(portfolio_app::evidence_read::bound(id, refs));
        }
    }
    Ok(
        json!({"contract": portfolio_app::evidence_read::CONTRACT, "observed_at": now, "scopes": scopes}),
    )
}

/// `memory-read POLICY_JSON SEARCH_JSON MEMORY_SCOPE_ID` (U3a): one saved `remind_me_search`
/// envelope, labelled by the operator with a memory scope. Memories carry no scope of their own,
/// so the label is what the grant lists. An unlisted label answers as an empty scope.
pub fn read_memory(search: &str, scope: &str, granted: &[String], now: &str) -> Result<Value> {
    let envelope = |memories: Value, trimmed: Value, next: Value| {
        json!({"contract": "portfolio-memory-read-v1", "observed_at": now, "scope": scope,
        "memories": memories, "trimmed_ids": trimmed, "next_offset": next})
    };
    // Same full shape as an empty granted read, and the file is not opened (D43).
    if !granted.iter().any(|g| g == scope) {
        return Ok(envelope(json!([]), json!([]), Value::Null));
    }
    let page = portfolio_adapters::remind_me::parse_search(&std::fs::read(search)?, 0)
        .map_err(|e| format!("memory search file: {e:?}"))?;
    Ok(envelope(
        json!(page.records),
        json!(page.trimmed_ids),
        json!(page.next_offset),
    ))
}
