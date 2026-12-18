# Live bundle to agent query: operator runbook (Mill Board #1742)

Status: documentation of what is merged. Writing this authorizes no live run, token or cohort (Q48, Q49 stay open). Design: [LIVE-BUNDLE-PRODUCER.md](LIVE-BUNDLE-PRODUCER.md), [LIVE-BUNDLE-CLI-DESIGN.md](LIVE-BUNDLE-CLI-DESIGN.md). Contracts: [CODE-GRAPH](../contracts/v1/CODE-GRAPH.md), [IMPACT-TOOLS](../contracts/v1/IMPACT-TOOLS.md).

## Does Portfolio Intelligence have an MCP?

Yes, for impact queries. `portfolio-cli impact-serve CONFIG_JSON POLICY_JSON` is a read-only MCP stdio server with `impact`, `callers` and `change_impact` (PR 119, D149). It holds no token and makes no network call. It is also merged: `mcp-serve` for the registry and capability queries. What is missing is not the MCP but real data: until an operator runs the steps below, it serves only the graphs they built by hand.

An earlier card note said no MCP was confirmed. That was checked against the card text, not the code; `impact-serve` and its test (`crates/portfolio-cli/tests/impact_serve.rs`) are on `main`.

## Pipeline

```
code-bundle-live   -> bundle.json   (token, network; operator only)
code-graph-build   -> code.json     (offline)
impact-serve       -> agents        (offline, grant rechecked per call)
```

1. `portfolio-cli code-bundle-live CONFIG_JSON REPOSITORY_ID COMMIT bundle.json`. Exit 0 complete, 2 written with skips, 1 nothing written. Needs the `source_bundle` budget in the config (no defaults).
2. `portfolio-cli code-graph-build bundle.json code.json`. Every skipped file becomes a gap, so a partial fetch is never `complete`.
3. Point `impact-serve` at the graph: config `{"contract":"portfolio-impact-config-v1","code_graphs":["code.json"]}`, and list the repository in the read policy's `impact_repositories`.

Refresh is an explicit rerun with a new commit (D154(4)); a stale graph is reported `stale` once the caller passes `current`, never assumed fresh.

## Card acceptance, mapped to merged code

| Acceptance | Where |
|---|---|
| Producer output equals the offline format | same `portfolio-source-bundle-v1`; no contract change (PR 121, 124) |
| Grants rechecked on every read | fetch: adapter fence per call; query: `impact_serve.rs` `real_stdio_session_answers_and_rechecks_the_grant_on_every_call` |
| Stale graph | `impact.rs` `a_stale_graph_exits_two_and_says_stale`, `code_graph.rs` `freshness_is_fresh_stale_or_unchecked_and_never_assumed` |
| Skipped file | `code_bundle_live.rs` `an_oversized_file_is_listed_as_skipped_and_the_exit_is_two`, `code_graph.rs` `files_the_producer_skipped_are_gaps_so_the_answer_is_not_complete` |
| Revoked grant | same stdio test as above |

## Still the owner's

Q48 the live go (repository, token scope, who runs; proposal: this repo, fine-grained read-only token, run by Nano). Q49 scheduled refresh. The Cargo-bundle producer for Layer 1 (design in the producer note §3, no code approved). Parser or SCIP (#1743).
