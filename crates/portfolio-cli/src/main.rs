use portfolio_adapters::registry::RegistrySqliteStore;
use portfolio_adapters::{board_file, mcp};
use portfolio_adapters::{read_fixture, SqliteStore};
use portfolio_app::{
    agent_query,
    capability_query::{self, WireRequest},
    planning_preview,
    registry::{NoAuthority, RegistryAccess},
    registry_query::Request,
    registry_store::RegistryStore,
    workbench,
};
use portfolio_app::{identify_overlaps, project_context, PortfolioStore};
use portfolio_domain::{registry::SourceRef, source::SourceKind, Result};
// Explicit operator-supplied local read policy, separate from discovery/request data.
/// Contract of the versioned read policy (D115). The legacy bare array is still read as v1.
const POLICY_V2: &str = "portfolio-read-policy-v2";

/// The operator's reviewed read grant. `sources` gates the registry; the two scope lists gate the
/// knowledge and memory readers. A scope that is not listed is dropped before any count or row, so
/// it leaves no trace (D43, D113). Both lists are empty for a v1 policy: nothing is readable (D116).
struct LocalReadPolicy {
    sources: Vec<SourceRef>,
    knowledge_scopes: Vec<String>,
    memory_scopes: Vec<String>,
    handoff_repositories: Vec<String>,
    evidence_scopes: Vec<String>,
    impact_repositories: Vec<String>,
}
impl RegistryAccess for LocalReadPolicy {
    fn can_read(&self, source: &SourceRef) -> bool {
        self.sources.contains(source)
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyV2 {
    contract: String,
    sources: Vec<SourceRef>,
    #[serde(default)]
    knowledge_scopes: Vec<String>,
    #[serde(default)]
    memory_scopes: Vec<String>,
    #[serde(default)]
    handoff_repositories: Vec<String>,
    #[serde(default)]
    evidence_scopes: Vec<String>,
    #[serde(default)]
    impact_repositories: Vec<String>,
}
/// Parse a policy: a bare array (v1) or a `portfolio-read-policy-v2` object. Any other contract
/// version, unknown field or shape is refused (D21).
fn parse_policy(bytes: &[u8]) -> Result<LocalReadPolicy> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    if value.is_array() {
        return Ok(LocalReadPolicy {
            sources: serde_json::from_value(value)?,
            knowledge_scopes: Vec::new(),
            memory_scopes: Vec::new(),
            handoff_repositories: Vec::new(),
            evidence_scopes: Vec::new(),
            impact_repositories: Vec::new(),
        });
    }
    let v2: PolicyV2 = serde_json::from_value(value)?;
    if v2.contract != POLICY_V2 {
        return Err(format!("read policy must declare contract {POLICY_V2}").into());
    }
    Ok(LocalReadPolicy {
        sources: v2.sources,
        knowledge_scopes: v2.knowledge_scopes,
        memory_scopes: v2.memory_scopes,
        handoff_repositories: v2.handoff_repositories,
        evidence_scopes: v2.evidence_scopes,
        impact_repositories: v2.impact_repositories,
    })
}
/// Read an approved POLICY_JSON. A `*.draft.json` file from `policy` is refused: saving the
/// reviewed draft under another name is the operator's approval (D77).
fn read_policy(path: &str) -> Result<LocalReadPolicy> {
    if path.ends_with(live::DRAFT_SUFFIX) {
        return Err(format!("{path} is an unreviewed draft; review it and save the approved list under another name").into());
    }
    parse_policy(&std::fs::read(path)?)
}
use serde_json::json;
mod board_fetch;
mod handoff;
mod impact;
mod knowledge;
mod live;
mod serve;
use std::path::{Path, PathBuf};
/// Refuse an output path that is, or links to, any file the command read: a read-only command must not
/// overwrite its manifest, registry, policy or source artifacts. Checked after reading and before writing.
fn refuse_aliased_output(output: &Path, inputs: &[PathBuf]) -> Result<()> {
    let resolve = |p: &Path| -> Option<PathBuf> {
        match std::fs::canonicalize(p) {
            Ok(c) => Some(c),
            Err(_) => {
                let name = p.file_name()?;
                let dir = p
                    .parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                Some(std::fs::canonicalize(dir).ok()?.join(name))
            }
        }
    };
    let Some(out) = resolve(output) else {
        return Ok(());
    };
    // Two names for one file (a hard link) resolve to different paths, so identity is compared as well.
    let same = |i: &PathBuf| same_file(output, i) || resolve(i).is_some_and(|r| r == out);
    if inputs.iter().any(same) {
        return Err(format!(
            "{} is also an input of this command; choose another output path",
            output.display()
        )
        .into());
    }
    Ok(())
}
/// Whether two existing paths are the same file on disk (device and inode). Elsewhere this is false and
/// `write_output` protects the input by never writing through the output's name.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}
#[cfg(not(unix))]
fn same_file(_: &Path, _: &Path) -> bool {
    false
}

/// Write the page to a new file beside `path` and rename it into place. The existing output is replaced
/// as a name, never truncated in place, so a hard link or any other second name for an input keeps the
/// input's bytes: the command cannot destroy a source by being pointed at it.
fn write_output(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().ok_or("the output path has no file name")?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Current UTC time as RFC 3339, from the system clock (civil-from-days, no dependency).
fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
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
fn run() -> Result<i32> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty() || args == ["--help"] {
        println!(
            "portfolio-cli ingest FIXTURE DATABASE | report DATABASE | context DATABASE PROJECT_ID | registry-query DATABASE REGISTRY_ID REQUEST_JSON POLICY_JSON | capability-query DATABASE REGISTRY_ID REQUEST_JSON POLICY_JSON | agent-query DATABASE REGISTRY_ID REQUEST_JSON POLICY_JSON [CONFIG_JSON DERIVED_JSON] | mcp-serve DATABASE REGISTRY_ID POLICY_JSON [KNOWLEDGE EFFECTIVE STALE_BEFORE] | workbench DATABASE REGISTRY_ID POLICY_JSON OUTPUT_HTML [KNOWLEDGE EFFECTIVE STALE_BEFORE] | plan-preview DATABASE REGISTRY_ID POLICY_JSON SELECTION_JSON BOARD_JSON | extract CONFIG_JSON OUTPUT_JSON | policy CONFIG_JSON SYNC_DATABASE EXTRACTION_JSON DRAFT_JSON | publish CONFIG_JSON SYNC_DATABASE REGISTRY_DATABASE REGISTRY_ID EXTRACTION_JSON POLICY_JSON | sync CONFIG_JSON DATABASE | repos CONFIG_JSON DATABASE | activity CONFIG_JSON DATABASE OUTPUT_JSON | development CONFIG_JSON DATABASE OUTPUT_JSON [HISTORY_DATABASE] | derive CONFIG_JSON DEVELOPMENT_JSON REGISTRY_DATABASE REGISTRY_ID POLICY_JSON OUTPUT_JSON [--window-days N] [--now RFC3339] | impact-build BUNDLE_JSON GRAPH_JSON [--now RFC3339] | impact GRAPH_JSON REPOSITORY_ID PACKAGE [--current CURRENT_JSON] [--direction dependents|dependencies] | impact-serve CONFIG_JSON POLICY_JSON | code-bundle DIR REPOSITORY_ID COMMIT OUTPUT_JSON | code-bundle-live CONFIG_JSON REPOSITORY_ID COMMIT OUTPUT_JSON | board-directory-fetch OUTPUT_JSON | code-graph-build SOURCE_BUNDLE GRAPH_JSON [--now RFC3339] | scip-graph-build SOURCE_BUNDLE SCIP_INDEX GRAPH_JSON (--provenance RECORD_JSON | --allow-unbound) [--now RFC3339] | scip-bundle-digest SOURCE_BUNDLE | callers GRAPH_JSON SYMBOL [--current COMMIT] [--direction callers|callees] | city CONFIG_JSON DATABASE [ACTIVITY_JSON] | recommend CANDIDATES_JSON FACTS_JSON DECISIONS_JSON POLICY_JSON CONTRACT_A CONTRACT_B | propose CANDIDATES_JSON FACTS_JSON DECISIONS_JSON POLICY_JSON CONTRACT_A CONTRACT_B OWNER_SYSTEM HANDOFF_DATABASE | proposals HANDOFF_DATABASE POLICY_JSON | resume INPUT_JSON | knowledge-read DATABASE POLICY_JSON [SCOPE_ID] | memory-read POLICY_JSON SEARCH_JSON MEMORY_SCOPE_ID | evidence-import DATABASE BINDING SCOPE_ID EXPORT_JSON | evidence-read DATABASE POLICY_JSON BINDING [SCOPE_ID] | knowledge-import DATABASE SCOPE_ID FORMAT INPUT [--source-id ID] [--coverage unknown|complete] [--tombstone ID]... [--retain-original]"
        );
        return Ok(0);
    }
    let mut code = 0;
    let result = match args[0].as_str() {
        "registry-query" if args.len() == 5 => {
            let policy = read_policy(&args[4])?;
            let request: Request = serde_json::from_slice(&std::fs::read(&args[3])?)?;
            let model = RegistrySqliteStore::open_read_only(Path::new(&args[1]))?
                .query_snapshot(&args[2])?;
            model.query(&request, &policy, &NoAuthority)?
        }
        "capability-query" if args.len() == 5 => {
            let policy = read_policy(&args[4])?;
            let request: WireRequest = serde_json::from_slice(&std::fs::read(&args[3])?)?;
            let model = RegistrySqliteStore::open_read_only(Path::new(&args[1]))?
                .query_snapshot(&args[2])?;
            let response = capability_query::query(&model, &request, &policy, &NoAuthority)?;
            // Valid but partial output has its own exit status, like a partial sync.
            code = if response.partial { 2 } else { 0 };
            serde_json::to_value(response)?
        }
        "agent-query" if args.len() == 5 || args.len() == 7 => {
            let policy = read_policy(&args[4])?;
            let request: agent_query::WireRequest =
                serde_json::from_slice(&std::fs::read(&args[3])?)?;
            let model = RegistrySqliteStore::open_read_only(Path::new(&args[1]))?
                .query_snapshot(&args[2])?;
            let derived = match args.get(6) {
                Some(file) => Some(read_derived(Path::new(&args[5]), Path::new(file))?),
                None => None,
            };
            let response =
                agent_query::query_with(&model, &request, &policy, &NoAuthority, derived.as_ref())?;
            code = if response.partial { 2 } else { 0 };
            serde_json::to_value(response)?
        }
        "mcp-serve" if args.len() == 4 || args.len() == 7 => {
            let now = utc_now();
            let d = agent_query::Defaults {
                knowledge: args.get(4).cloned().unwrap_or_else(|| now.clone()),
                effective: args.get(5).cloned().unwrap_or_else(|| now.clone()),
                stale_before: args
                    .get(6)
                    .cloned()
                    .unwrap_or_else(|| "1970-01-01T00:00:00Z".into()),
            };
            // Registry and policy are reread on every call: a revoked grant takes effect at once.
            let call = |name: &str,
                        a: &serde_json::Value|
             -> std::result::Result<serde_json::Value, String> {
                let run = || -> Result<serde_json::Value> {
                    let request = agent_query::tool_request(name, a, &d)?;
                    let model = RegistrySqliteStore::open_read_only(Path::new(&args[1]))?
                        .query_snapshot(&args[2])?;
                    let response = agent_query::query(
                        &model,
                        &request,
                        &read_policy(&args[3])?,
                        &NoAuthority,
                    )?;
                    Ok(serde_json::to_value(response)?)
                };
                run().map_err(|e| e.to_string())
            };
            let host = mcp::Host {
                name: "portfolio-intelligence",
                version: env!("CARGO_PKG_VERSION"),
                tools: agent_query::tool_specs(),
                call: &call,
            };
            mcp::serve(&host, std::io::stdin().lock(), std::io::stdout().lock())?;
            return Ok(0);
        }
        "impact-serve" if args.len() == 3 => {
            // Graph files and policy are reread on every call: a rebuilt graph or revoked grant applies at once.
            let call = |name: &str,
                        a: &serde_json::Value|
             -> std::result::Result<serde_json::Value, String> {
                let run = || -> Result<serde_json::Value> {
                    let policy = read_policy(&args[2])?;
                    let loaded = impact::load(Path::new(&args[1]))?;
                    let allow = |r: &str| policy.impact_repositories.iter().any(|g| g == r);
                    Ok(portfolio_app::impact_tools::call(name, a, &loaded, &allow)?)
                };
                run().map_err(|e| e.to_string())
            };
            let host = mcp::Host {
                name: "portfolio-intelligence-impact",
                version: env!("CARGO_PKG_VERSION"),
                tools: portfolio_app::impact_tools::tool_specs(),
                call: &call,
            };
            mcp::serve(&host, std::io::stdin().lock(), std::io::stdout().lock())?;
            return Ok(0);
        }
        "workbench" if matches!(args.len(), 5 | 8 | 9) => {
            let built = build_workbench(&args)?;
            refuse_aliased_output(Path::new(&args[4]), &built.inputs)?;
            write_output(Path::new(&args[4]), built.page.as_bytes())?;
            let bundle = &built.bundle;
            code = if bundle["partial"] == true { 2 } else { 0 };
            json!({"schema_version":1,"output":args[4],"projects":bundle["projects"].as_array().map_or(0,Vec::len),"partial":bundle["partial"],"truncated":bundle["truncated"]})
        }
        // `workbench-serve DATABASE REGISTRY_ID POLICY_JSON PORT [KNOWLEDGE EFFECTIVE STALE_BEFORE [SOURCES_JSON]]`
        // (U9): the same page on 127.0.0.1 only, rebuilt from the live policy on every request.
        "workbench-serve" if matches!(args.len(), 5 | 8 | 9) => {
            let port: u16 = args[4].parse().map_err(|_| {
                "PORT must be a number from 0 to 65535; the server binds 127.0.0.1 only"
            })?;
            // Check once that a page can be built, so a bad argument fails now and not on the first request.
            build_workbench(&args)?;
            // No operating-system randomness means no token and so no server (D134).
            let token = serve::Token::generate().map_err(|_| {
                "no operating-system random source (/dev/urandom): refusing to serve without an access token"
            })?;
            let listener = serve::bind(port)?;
            let url = format!("http://127.0.0.1:{}/", listener.local_addr()?.port());
            println!(
                "{}",
                json!({"schema_version":1,"listening":url,"read_only":true})
            );
            std::io::Write::flush(&mut std::io::stdout())?;
            // The one intentional display of the token (D135): stderr, once, never stored or logged. The
            // stdout line above stays token-free so a script that captures it does not keep the secret.
            eprintln!(
                "access token for this launch (shown once, not stored): {}\nbrowser prompt: any user name, this token as the password",
                token.reveal()
            );
            // The policy, registry and sources are read again on every request.
            serve::run(&listener, &token, &|| {
                build_workbench(&args)
                    .map(|b| b.page)
                    .map_err(|e| e.to_string())
            });
            return Ok(0);
        }
        "plan-preview" if args.len() == 6 => {
            let policy = read_policy(&args[3])?;
            let choice: planning_preview::Choice =
                serde_json::from_slice(&std::fs::read(&args[4])?)?;
            let model = RegistrySqliteStore::open_read_only(Path::new(&args[1]))?
                .query_snapshot(&args[2])?;
            let board = board_file::FileBoard(args[5].clone().into());
            serde_json::to_value(planning_preview::preview(
                &model,
                &choice,
                &board,
                &policy,
                &NoAuthority,
            )?)?
        }
        "publish" if args.len() == 7 => {
            let policy = read_policy(&args[6])?;
            let (report, complete) = live::publish(
                Path::new(&args[1]),
                Path::new(&args[2]),
                Path::new(&args[3]),
                &args[4],
                Path::new(&args[5]),
                &policy,
            )?;
            code = if complete { 0 } else { 2 };
            report
        }
        "policy" if args.len() == 5 => live::policy(
            Path::new(&args[1]),
            Path::new(&args[2]),
            Path::new(&args[3]),
            Path::new(&args[4]),
        )?,
        "extract" if args.len() == 3 => {
            let (report, complete) = live::extract(Path::new(&args[1]), Path::new(&args[2]))?;
            code = if complete { 0 } else { 2 };
            report
        }
        "board-directory-fetch" if args.len() == 2 => {
            board_fetch::run(Path::new(&args[1]), write_output)?
        }
        "code-bundle-live" if args.len() == 5 => {
            let (report, complete) = live::code_bundle_live(
                Path::new(&args[1]),
                &args[2],
                &args[3],
                Path::new(&args[4]),
            )?;
            code = if complete { 0 } else { 2 };
            report
        }
        "sync" if args.len() == 3 => {
            let (report, complete) = live::sync(Path::new(&args[1]), Path::new(&args[2]))?;
            code = if complete { 0 } else { 2 };
            report
        }
        "repos" if args.len() == 3 => live::repos(Path::new(&args[1]), Path::new(&args[2]))?,
        "activity" if args.len() == 4 => {
            let (report, complete) = live::activity(
                Path::new(&args[1]),
                Path::new(&args[2]),
                Path::new(&args[3]),
            )?;
            code = if complete { 0 } else { 2 };
            report
        }
        "development" if args.len() == 4 || args.len() == 5 => {
            let (report, complete) = live::development(
                Path::new(&args[1]),
                Path::new(&args[2]),
                Path::new(&args[3]),
                args.get(4).map(Path::new),
            )?;
            code = if complete { 0 } else { 2 };
            report
        }
        "derive" if args.len() >= 7 => {
            let (document, complete) = derive_command(&args)?;
            code = if complete { 0 } else { 2 };
            document
        }
        "impact-build" if args.len() == 3 || args.len() == 5 => {
            refuse_aliased_output(Path::new(&args[2]), &[PathBuf::from(&args[1])])?;
            let (report, bytes) = impact::build_command(&args[1..], utc_now())?;
            write_output(Path::new(&args[2]), &bytes)?;
            report
        }
        "impact" if matches!(args.len(), 4 | 6 | 8) => {
            let (answer, complete) = impact::query_command(&args[1..])?;
            code = if complete { 0 } else { 2 };
            answer
        }
        "code-bundle" if args.len() == 5 => {
            let (report, bytes, complete, inputs) = impact::code_bundle_command(&args[1..])?;
            refuse_aliased_output(Path::new(&args[4]), &inputs)?;
            write_output(Path::new(&args[4]), &bytes)?;
            code = if complete { 0 } else { 2 };
            report
        }
        "code-graph-build" if args.len() == 3 || args.len() == 5 => {
            refuse_aliased_output(Path::new(&args[2]), &[PathBuf::from(&args[1])])?;
            let (report, bytes) = impact::code_graph_build_command(&args[1..], utc_now())?;
            write_output(Path::new(&args[2]), &bytes)?;
            report
        }
        "scip-graph-build" if args.len() >= 5 => {
            let (report, bytes, complete, inputs) =
                impact::scip_graph_build_command(&args[1..], utc_now())?;
            refuse_aliased_output(Path::new(&args[3]), &inputs)?;
            write_output(Path::new(&args[3]), &bytes)?;
            code = if complete { 0 } else { 2 };
            report
        }
        "scip-bundle-digest" if args.len() == 2 => impact::scip_bundle_digest_command(&args[1])?,
        "callers" if matches!(args.len(), 3 | 5 | 7) => {
            let (answer, complete) = impact::callers_command(&args[1..])?;
            code = if complete { 0 } else { 2 };
            answer
        }
        "city" if args.len() == 3 || args.len() == 4 => live::city(
            Path::new(&args[1]),
            Path::new(&args[2]),
            args.get(3).map(Path::new),
        )?,
        "recommend" if args.len() == 7 => {
            let (report, status) = handoff::recommend(&args[1..])?;
            code = status;
            report
        }
        "propose" if args.len() == 9 => {
            let (report, status) = handoff::propose(&args[1..])?;
            code = status;
            report
        }
        "proposals" if args.len() == 3 => handoff::proposals(&args[1..])?,
        "knowledge-import" if args.len() >= 5 => knowledge::run(&args[1..])?,
        "knowledge-read" if matches!(args.len(), 3 | 4) => knowledge::read(
            &args[1],
            &read_policy(&args[2])?.knowledge_scopes,
            args.get(3),
            &utc_now(),
        )?,
        "evidence-import" if args.len() == 5 => {
            knowledge::import_evidence(&args[1], &args[2], &args[3], &args[4])?
        }
        "evidence-read" if matches!(args.len(), 4 | 5) => knowledge::read_evidence(
            &args[1],
            &args[3],
            &read_policy(&args[2])?.evidence_scopes,
            args.get(4),
            &utc_now(),
        )?,
        "priorities-report" if args.len() == 2 => {
            let input = portfolio_app::priorities_report::Input::parse(&std::fs::read(&args[1])?)?;
            portfolio_app::priorities_report::build(&input, None)
        }
        "memory-read" if args.len() == 4 => knowledge::read_memory(
            &args[2],
            &args[3],
            &read_policy(&args[1])?.memory_scopes,
            &utc_now(),
        )?,
        "resume" if args.len() == 2 => {
            let input: portfolio_domain::continuity::ResumeInput =
                serde_json::from_slice(&std::fs::read(&args[1])?)?;
            serde_json::to_value(
                portfolio_domain::continuity::resume(&input)
                    .map_err(|_| "as_of is not an RFC 3339 timestamp")?,
            )?
        }
        "ingest" if args.len() == 3 => {
            let p = read_fixture(Path::new(&args[1]))?;
            let mut store = SqliteStore::open(Path::new(&args[2]))?;
            json!({"schema_version":1,"inserted":store.ingest(&p)?,"repositories":p.repositories.len()})
        }
        "report" if args.len() == 2 => {
            let p = SqliteStore::open_read_only(Path::new(&args[1]))?.load()?;
            json!({"schema_version":1,"captured_at":p.captured_at,"source":"revision-pinned curated discovery; not live synchronization","projects":p.projects,"repositories":p.repositories,"recommendations":identify_overlaps(&p),"observations":p.observations,"evidence":p.evidence.iter().map(|e|json!({"id":e.id,"url":e.url,"revision":e.revision,"sha256":e.sha256,"retrieved_at":e.retrieved_at})).collect::<Vec<_>>(),"relationships":p.relationships})
        }
        "context" if args.len() == 3 => {
            let p = SqliteStore::open_read_only(Path::new(&args[1]))?.load()?;
            json!({"schema_version":1,"captured_at":p.captured_at,"context":project_context(&p,&args[2])?})
        }
        _ => return Err("invalid arguments; run --help".into()),
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(code)
}
/// One built workbench page and everything it read.
struct Built {
    page: String,
    bundle: serde_json::Value,
    /// Every file the build read, so a snapshot output can be checked against all of them.
    inputs: Vec<PathBuf>,
}

/// Build the workbench page from the `workbench` argument list (`args[4]` is not used here). The policy,
/// registry and every source named by the manifest are read afresh, so each call reflects the grant now.
fn build_workbench(args: &[String]) -> Result<Built> {
    let now = utc_now();
    let d = agent_query::Defaults {
        knowledge: args.get(5).cloned().unwrap_or_else(|| now.clone()),
        effective: args.get(6).cloned().unwrap_or(now.clone()),
        stale_before: args
            .get(7)
            .cloned()
            .unwrap_or_else(|| "1970-01-01T00:00:00Z".into()),
    };
    let policy = read_policy(&args[3])?;
    let model =
        RegistrySqliteStore::open_read_only(Path::new(&args[1]))?.query_snapshot(&args[2])?;
    // Sources named by the operator manifest resolve relative to its folder (D107).
    let inputs = std::cell::RefCell::new(vec![PathBuf::from(&args[1]), PathBuf::from(&args[3])]);
    inputs.borrow_mut().extend(args.get(8).map(PathBuf::from));
    // The source scopes the registry grant authorizes: a derived file must be bound to one.
    let registry_scopes: Vec<String> = model
        .view(&d.knowledge, &d.effective, &policy, &NoAuthority)?
        .evidence
        .iter()
        .filter(|e| e.source.source == SourceKind::GitHub)
        .map(|e| e.source.scope_id.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let extra = match args.get(8) {
        Some(manifest) => {
            let base = Path::new(manifest).parent().unwrap_or(Path::new("."));
            // Every file the manifest names is an input the output must not be, whether or not this grant
            // reads it (a handoff database is only opened when a repository is granted).
            inputs
                .borrow_mut()
                .extend(manifest_paths(&std::fs::read(manifest)?, base));
            workbench::sources_from_manifest(
                &std::fs::read(manifest)?,
                &|p| {
                    inputs.borrow_mut().push(base.join(p));
                    Ok(std::fs::read(base.join(p))?)
                },
                &|p| {
                    inputs.borrow_mut().push(base.join(p));
                    let (scope_id, binding) = live::bound(&base.join(p))?;
                    Ok(workbench::ConfigBinding { scope_id, binding })
                },
                &workbench::ScopeGrants {
                    knowledge: &policy.knowledge_scopes,
                    memory: &policy.memory_scopes,
                    handoff: &policy.handoff_repositories,
                    evidence: &policy.evidence_scopes,
                    registry: &registry_scopes,
                },
                &|path| handoff::list(&base.join(path), &policy.handoff_repositories),
            )?
        }
        None => Vec::new(),
    };
    let bundle = workbench::bundle(
        &model,
        &d,
        policy.sources.len(),
        &extra,
        &policy,
        &NoAuthority,
    )?;
    let page = workbench::render(include_str!("../../../web/workbench/index.html"), &bundle)?;
    Ok(Built {
        page,
        bundle,
        inputs: inputs.into_inner(),
    })
}

/// Every `path` and `config` a sources manifest names, resolved beside the manifest. Unparseable input
/// yields none: the manifest is refused with its own error right after.
fn manifest_paths(manifest: &[u8], base: &Path) -> Vec<PathBuf> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(manifest) else {
        return Vec::new();
    };
    let Some(sources) = v.get("sources").and_then(|s| s.as_array()) else {
        return Vec::new();
    };
    sources
        .iter()
        .flat_map(|e| ["path", "config"].map(|k| e.get(k).and_then(|p| p.as_str())))
        .flatten()
        .map(|p| base.join(p))
        .collect()
}

fn main() {
    match run() {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

/// A derived document for `get_activity_candidates`, accepted only when it was derived from a
/// snapshot read under the current configuration (scope, policy and grant revision). Checking
/// needs no token (D93); a stale or foreign document is an error, never an empty answer.
fn read_derived(
    config: &Path,
    file: &Path,
) -> Result<portfolio_app::activity_derive::DerivedDocument> {
    let doc: portfolio_app::activity_derive::DerivedDocument =
        serde_json::from_slice(&std::fs::read(file)?)?;
    if doc.source_binding != live::binding(config)? {
        return Err(
            "derived document is for another scope or grant; run development and derive again"
                .into(),
        );
    }
    Ok(doc)
}

/// `derive`: verify a development snapshot against the current config, then write advisory
/// candidates beside it (D88). Registry entities come through the current grant and policy.
fn derive_command(args: &[String]) -> Result<(serde_json::Value, bool)> {
    use portfolio_app::activity_derive::{
        derive_snapshot, known_entities, Config, DevelopmentSnapshot,
    };
    let mut config = Config::default();
    let mut now = None;
    let mut rest = args[7..].iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or("a flag needs a value")?;
        match flag.as_str() {
            "--window-days" => config.window_days = value.parse()?,
            "--now" => now = Some(value.clone()),
            other => return Err(format!("unknown flag {other}").into()),
        }
    }
    let snapshot: DevelopmentSnapshot = serde_json::from_slice(&std::fs::read(&args[2])?)?;
    snapshot
        .verify(&live::binding(Path::new(&args[1]))?)
        .map_err(|_| {
            "development snapshot is for another contract, scope or grant; run development again"
        })?;
    // Same inputs, same output: time defaults to the snapshot's own read time.
    let now = now.unwrap_or_else(|| snapshot.generated_at.clone());
    let policy = read_policy(&args[5])?;
    let model =
        RegistrySqliteStore::open_read_only(Path::new(&args[3]))?.query_snapshot(&args[4])?;
    let view = model.view(&now, &now, &policy, &NoAuthority)?;
    let document = derive_snapshot(&snapshot, &known_entities(&view), config, &now)
        .map_err(|e| format!("cannot derive: {e:?}"))?;
    live::write_atomically(Path::new(&args[6]), &serde_json::to_vec_pretty(&document)?)?;
    let complete = document.complete;
    Ok((
        json!({
            "schema_version": document.schema_version,
            "contract": document.contract,
            "complete": complete,
            "observations": document.derived.observations.len(),
            "links": document.derived.links.len(),
            "dormancy": document.derived.dormancy.len(),
        }),
        complete,
    ))
}
