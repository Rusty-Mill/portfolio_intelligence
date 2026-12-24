# Code graph and callers query (version 1)

Mill Board #1719 slice 2 (D139, D149, D150). Additive: no existing contract, fixture or schema changes. Code: [`portfolio_domain::code`](../../crates/portfolio-domain/src/code.rs) (scanner) and [`portfolio_app::code_graph`](../../crates/portfolio-app/src/code_graph.rs). Contract ids `portfolio-source-bundle-v1` (input), `portfolio-code-graph-v1` (stored graph) and, for answers, `portfolio-impact-query-v1` (see [IMPACT-QUERY.md](IMPACT-QUERY.md)). Fixtures: [`fixtures/code/`](../../fixtures/code/).

Layer 2 of the repo map: symbols inside one repository and who calls or uses them. Advisory and read-only (D1, D9); nothing acts on a result. Layer 1 (repository and crate dependencies) is [IMPACT-QUERY.md](IMPACT-QUERY.md).

## Boundary

Offline, no token, no new dependency. Source text is untrusted evidence (D11): it is lexed and shallowly parsed by a hand-written scanner, never compiled, expanded or executed, and no `mod` file is followed. The graph is derived data, rebuildable from the bundle alone. Rust only; one repository per graph.

## Bundle (`portfolio-source-bundle-v1`)

`{contract, repository_id, commit, files: [{path, text}]}`: one repository at one exact commit. Paths are repository-relative with `/`; an absolute, empty or `..` path, a repeated path and more than 5000 files are refused. A file over 256 KiB is not scanned and becomes a gap. Unknown fields and a foreign contract are refused.

`portfolio-cli code-bundle DIR REPOSITORY_ID COMMIT OUTPUT_JSON` makes the file from an operator's local directory. It reads `*.rs` files only, skips symlinks, hidden directories and `target`, runs no git and no network, and writes in path order. A file that is too large, not UTF-8 or unreadable is listed under `skipped` in the report and in the bundle's optional `skipped: [{path, why}]` list, and the exit status is 2 (the bundle is still written). `code-graph-build` turns each skipped entry into a gap, so the graph and its answers are never `complete` without those files. The output may not be, or link to, any scanned file (exit 1, nothing written). The commit is what the operator says it is.

## Producing a bundle from a repository (`portfolio_app::source_producer`, #1742, D155-D157)

`produce(lister, reader, scope, repository_id, commit)` makes the same `portfolio-source-bundle-v1` through the [content ports](CONTENT-READS.md) instead of a local directory. It adds no contract and no field. It is library code only: no command, token or network is wired to it yet, and it is tested on in-memory ports and a scripted GitHub transport. Directories are listed breadth first, at most 2000 `list` calls. That is a bound on the walk, not a request budget: one live `list` costs several HTTP requests (the identity checks around it, the commit, one tree per path segment) and file reads add more, so a live request budget is not decided here; `*.rs` files are fetched with the 256 KiB bound; hidden directories and `target` are skipped, as in `code-bundle`. Anything it cannot include is listed in `skipped` (oversized without fetching, unreadable, hash mismatch, symlink, submodule or non-UTF-8, a directory whose name the port cannot address, an answer for another repository, commit or path, a directory it could not list or reach under the list-call cap), so `code-graph-build` turns it into a gap and a partial fetch is never `complete`. A denial from either port aborts the run with no bundle, and no further file is read. More than 5000 files is an error. Known limit: a symlink or submodule *directory* is not followed or reported, as the local command does for symlinks.

### `code-bundle-live` (#1742, D159)

`portfolio-cli code-bundle-live CONFIG_JSON REPOSITORY_ID COMMIT OUTPUT_JSON` runs `produce` against GitHub with the existing live config (`scope_id`, `grant_revision`, `token_env`, `allowed_owners`, `repository_ids`, `repositories`; all unchanged). `REPOSITORY_ID` is the stable numeric ID of a configured repository and `COMMIT` a full lowercase 40-hex SHA, never a branch. It adds one config section, required by this command only and carried as an untyped value so no other command reads or rejects it:

`"source_bundle": {"owner/name": {"max_list_calls": N, "max_files": N, "max_requests": N}}`

There are no defaults. `max_list_calls` (at most 2000) and `max_files` (at most 5000) only lower the producer's ceilings; `max_requests` is the HTTP budget, retries included, which is a different thing from `list` calls. A missing section or route, an unknown field, a zero or an out-of-range bound, an unlisted or unmapped repository, a non-hex commit, or an output that is the config file is exit 1 before any request.

The token comes from `token_env`, goes to curl on stdin, and appears in no argument, output, bundle or message. A 401, any denial, a spent request budget (the stderr message says so; raise `max_requests` and rerun) or more files than `max_files` is exit 1 with nothing written. Otherwise the bundle is written atomically: exit 0 when nothing was skipped, exit 2 when the `skipped` list is not empty. The stdout report is `{schema_version, contract, output, repository_id, commit, files, requests, skipped}`.

Not covered: any live run, the Cargo bundle, scheduling, and a parser. Tests use recorded responses through `PORTFOLIO_CURL`; there is no network in CI.

## Graph file (`portfolio-code-graph-v1`)

`{contract, analyzer, built_at, digest, repository_id, commit, files, symbols, edges, gaps}`, written whole through a temporary file and rename.

- `files`: `{path, sha256}` of every bundle file.
- `symbols`: `{kind, name, path, file, line}`, sorted. `kind` is `module`, `fn`, `method`, `struct`, `enum`, `trait`, `type`, `const`, `static`, `macro` or `impl`. `path` is crate, module, enclosing type or trait, then name, joined by `::`. Crate and module come from the file path alone (`crates/a-b/src/x/y.rs` is `a_b::x::y`); no manifest is read.
- `edges`: `{from, to, kind, resolution, file, line}`, indexes into `symbols`. `kind` is `call`, `method`, `macro` or `use`. Edges at file level come from the file's module symbol.
- `gaps`: `{path, line, what}` for a file that could not be scanned (unterminated string or block comment, over the size bound). A gap is never evidence of absence.
- `digest` is SHA-256 over repository, commit, files, symbols, edges and gaps, so two builds of one bundle differ only in `built_at`. Loading checks the contract, recomputes the digest and checks every edge index: a foreign version, an edited file or a dangling index is refused, never upgraded or trusted (D21).

## What the scanner finds, and what it does not

Found: definitions with their enclosing modules, impls and traits; calls (`f()`, `Type::f()`), method calls (`.f()`), macro calls and path uses, each attributed to the enclosing function, method or item. `use` aliases and glob imports are read for resolution. Scopes are not tracked: an alias imported to two different paths in one file is not resolved through either, and such calls fall back to name-based resolution. Comments, strings, raw strings, char literals, lifetimes and attributes are not code.

Not found: calls made by macro expansion or generated code, trait-object and generic dispatch to a specific impl, closures stored and called later, anything outside the bundle (standard library and other crates are not edges), and enum variants (a use of `Kind::A` is a use of `Kind`). Known limits of the std-only scanner (it is a lexer plus a small item parser, not a compiler front end): const generic arguments written as braced expressions or array types (`take::<{ size() }>()`, `run::<[u8; 4]>()`, `impl S<{ 1 }>`) are not parsed fully, so calls inside them or on such impls can be missed. The scanner recognizes these forms and records a gap (`unsupported generic arguments`) at the line, so the graph and every answer from it is not `complete`; a fresh answer with no gaps still means only that no recorded limit applies, never that callers are exhaustively listed. A comparison written `a <{ b }` is flagged too, which only adds a gap. A parser crate or SCIP ingest (D140) would close these and is the owner's call. Local variables are told apart from items only by naming (a lowercase bare word with no call is skipped).

## Resolution: every edge is inferred

No edge is observed. `resolution` says how strongly a reference was tied to a definition:

- `qualified`: the segment before the name matched (`Type::name`, `module::name`, a `use` path, `Self::name`, or a glob import's last segment).
- `scope`: a bare name defined in the same module.
- `name`: a bare name only. Every definition of that name is a candidate, so a `name` edge may point at the wrong one, and a method call (`.f()`) is always `name` or `scope`.

Ambiguous names keep all candidates; nothing is dropped to look tidier.

## Graph from an external SCIP index (#1743, D1127, D1190, D1205)

Additive to v1: a scanner graph is byte-for-byte unchanged. `portfolio-cli scip-graph-build SOURCE_BUNDLE SCIP_INDEX GRAPH_JSON (--provenance RECORD_JSON | --allow-unbound) [--now RFC3339]` reads an index an operator produced outside PI (`rust-analyzer scip`); PI executes nothing and uses no network. Design and trust rules: [SCIP-READER-DESIGN.md](../../docs/SCIP-READER-DESIGN.md); what a real index carries: [SCIP-SPIKE-RESULT.md](../../docs/SCIP-SPIKE-RESULT.md). Code: [`portfolio_domain::scip`](../../crates/portfolio-domain/src/scip.rs) (std-only protobuf decoder) and [`portfolio_app::scip_graph`](../../crates/portfolio-app/src/scip_graph.rs).

- The index has no repository or commit. A **provenance record** `portfolio-scip-provenance-v1` `{contract, repository_id, commit, index_sha256, bundle_digest, tool: {name, version}, produced_by, produced_at}` (unknown fields refused) binds it. PI recomputes `index_sha256` (SHA-256 of the exact bytes) and `bundle_digest` (SHA-256 over repository ID, commit and the sorted `(path, sha256(text))` of every bundle file; `scip-bundle-digest SOURCE_BUNDLE` prints it) and refuses any mismatch, with exit 1 and nothing written.
- New graph fields: `provenance {state, tool, index_sha256, produced_by, produced_at}` (covered by the digest, absent on scanner graphs) and two `resolution` values: `indexed` (caller from the occurrence's enclosing range) and `indexed_module` (no enclosing definition: the caller is the file's module). `analyzer` is `scip-reader/1`.
- `state` is `attested` (record present, all bindings matched; still the operator's claim, not proof the indexer ran on that checkout) or `unbound` (`--allow-unbound`). An unbound graph is never `fresh` (freshness stays `unchecked`), in `callers` and in `change_impact` alike. No SCIP graph is ever `complete`, attested or not: binding the index bytes and the bundle says which index it is, not that the export covered everything (the spike saw exports that exit 0 with warnings the index does not carry), and there is no coverage receipt. Every answer carries `provenance`, and `scip-graph-build` exits 2 with `completeness: "not claimed"`. A record's tool `version` must equal the index's, or its first word (`1.99.1` for `1.99.1 (58cf8f9c 2026-10-13)`), else the build refuses.
- Allow-list: the index and the record must both name `rust-analyzer` (D1190). The version is recorded, not compared; the spike showed 1.93.0 cannot export this repository and 1.99.1 can.
- Gaps (exit 2): a bundle file with no index document, an index document outside the bundle, `Document.text` that differs from the bundle's, a definition whose symbol cannot be mapped to a `crate::module::Type::name` path. Refused outright: not protobuf or truncated, a cap exceeded (256 MiB, 5000 documents, 5M occurrences, 4096-byte strings), a negative, inverted or missing packed range, an unsafe or repeated document path (backslashes are normalised), a tool off the list.
- Limits: kinds are coarse (`type` covers struct, enum and trait); fields and type parameters are not symbols; SCIP does not mark macro output, so macro-generated edges cannot be told apart; a symbol defined in several files gets an edge to each; typed range fields are not read. A clean index never claims exhaustive callers.

## Commands

`portfolio-cli code-graph-build SOURCE_BUNDLE GRAPH_JSON [--now RFC3339]` writes the graph and prints `{schema_version, contract, output, digest, commit, files, symbols, edges, gaps}`. The output may not be the bundle or a link to it. Exit 1 on any error, with no file written.

`portfolio-cli callers GRAPH_JSON SYMBOL [--current COMMIT] [--direction callers|callees]` prints the answer. `SYMBOL` is a `::` path matched against the end of each symbol path (`Graph::build` and `depgraph::Graph::build` both work); every match is answered separately.

## Answer

`{contract, graph_digest, built_at, repository_id, commit, freshness, current?, matches, gaps, complete}`. Each match is `{symbol: {path, kind, file, line}, related: [{path, kind, reference, resolution, file, line}]}`, sorted.

- `commit` is what the graph was built from. `freshness` compares it with the caller's `--current`: `fresh` (equal), `stale` (different; `current` shows it) or `unchecked` (none given). No `--current` is never treated as fresh.
- `complete` is true only when `freshness` is `fresh` and `gaps` is empty. It does not mean the edges are exact: they stay inferred.
- Exit 0 when `complete`; 2 when valid but not complete; 1 on error. An unknown symbol, a foreign or edited graph, an unreadable file and an unknown flag are errors with a stderr message and no stdout, never an empty success.

## Not covered

Grant filtering (D20, D43): the graph is an operator-owned local file and these commands read no registry, as for [IMPACT-QUERY.md](IMPACT-QUERY.md); the MCP surface in [IMPACT-TOOLS.md](IMPACT-TOOLS.md) filters by grant. Also not covered: other languages, a live source producer, a parser crate or compiler-backed index (D140), and a graph database (D136).
