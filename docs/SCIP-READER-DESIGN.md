# SCIP reader design note (#1743, D1127)

Status: **design note, docs only.** Owner chose path (c) of [CODE-GRAPH-PARSER-OPTIONS.md](CODE-GRAPH-PARSER-OPTIONS.md) (D1127, answers Q1018): a std-only SCIP reader. That approves this note only. No code, no dependency, no live use, and card #1743 is not moved by it. Everything below is **proposed**, not decided, until the owner approves it.

## 1. Goal and boundary

Give the code graph resolved edges for Rust by reading an index that an operator produced outside PI. PI parses bytes and executes nothing (D11). The index is untrusted evidence (D10), read offline with no token, like the source bundle. Graph stays derived, rebuildable and stamped with a commit (D9, CODE-GRAPH.md). No change to the std-only scanner, which stays the default and the fallback.

## 2. What SCIP gives (read from `scip.proto` on 2026-12-14, via a fetch summary: re-check the file before coding)

- `Index { metadata = 1, documents = 2, external_symbols = 3 }`; `Metadata { version, tool_info{name,version,arguments}, project_root, text_document_encoding }`.
- `Document { relative_path = 1, occurrences = 2, symbols = 3, language = 4, text = 5 (optional), position_encoding = 6 }`.
- `Occurrence { symbol = 2, symbol_roles = 3 (bitset), single_line_range = 8 / multi_line_range = 9 (older packed `range = 1`), enclosing ranges = 10/11 (older `7`), ... }`. Roles: Definition 0x1, Import 0x2, Generated 0x10, Test 0x20, ForwardDefinition 0x40. Ranges are 0-based, half-open.
- `SymbolInformation { symbol, relationships, kind, display_name, enclosing_symbol = 8, ... }`.
- Symbol string: `<scheme> <manager> <package> <version> <descriptors>` or `local <id>`; descriptor suffixes `/` namespace, `#` type, `.` term, `!` macro, `(...).` method.
- Two facts shape the design: **the index carries no commit or repository identity**, and `ProtocolVersion` has only `Unspecified`, so there is no version to check beyond field shape.
- Not verified: whether rust-analyzer fills the enclosing ranges, `enclosing_symbol` or `Generated` roles, how it spells Rust symbols, and what it does for macro output. See the spike (section 8).

## 3. Proposed shape

**Input.** `portfolio-cli scip-graph-build SOURCE_BUNDLE SCIP_INDEX PROVENANCE_JSON GRAPH_JSON [--now RFC3339]`: three operator-supplied files, no network (D101 pattern). The source bundle (`portfolio-source-bundle-v1`) pins repository, commit and the `.rs` files; the `.scip` file supplies resolution; the **provenance record** (section 3a) binds the exact index bytes to that bundle. The bundle alone pins itself, not the index, so no edge is trusted on the bundle's say-so.

### 3a. Provenance boundary (fail closed)

Problem: an older index with the same paths, and no `text`, would otherwise pass every path check and be stamped current for a different commit; equal text in one file proves nothing about cross-file resolution; `tool_info` is self-reported by the producer, so it is not provenance.

Record `portfolio-scip-provenance-v1`, written by the operator who ran the indexer, unknown fields refused: `{contract, repository_id, commit, index_sha256, bundle_digest, tool: {name, version}, produced_by, produced_at}`.

- `index_sha256` is SHA-256 of the exact `.scip` bytes. PI recomputes it and refuses a mismatch, so the record names one index and an edited or swapped index cannot ride on it.
- `bundle_digest` is SHA-256 over the bundle's repository ID, commit and the full sorted list of `(path, sha256(text))` of **every** file in it (the `files` identity the graph already computes, CODE-GRAPH.md). PI recomputes it from the bundle and refuses a mismatch. This is a whole-tree binding, not per document, so a change to any `.rs` file between the two commits changes it; one file's text matching proves nothing and is not used as proof.
- `repository_id` and `commit` must equal the bundle's. `tool` is recorded in the graph and checked against the owner's allow-list, but is never evidence of provenance.

States, shown in the graph, every answer and the exit code:

- **`attested`**: record present and all three bindings match. Edges are labelled as produced by the named external indexer, per the operator's attestation. Only this state can be `fresh` or `complete`.
- **`unbound`**: no record, or `scip-graph-build` run with `--allow-unbound` (the default is to refuse, exit 1, nothing written). Edges are written, marked unverified, never `fresh` or `complete`, always exit 2.

**Amended in the PR 140 review (no coverage receipt):** no SCIP graph is `complete`, attested or not, in any answer, and `scip-graph-build` always exits 2. Bindings say which index it is, not that the export covered everything (SCIP-SPIKE-RESULT.md: exports exit 0 with warnings the index omits). Where this section or the fixture cases below say an attested graph is `complete`, read `fresh` only. The record's tool `version` must also match the index's (equal, or its first word).
- Any binding mismatch is exit 1 with nothing written, never downgraded to `unbound`.

Residual, stated plainly: the record is still the operator's claim. PI proves the index, record and bundle belong together, not that the indexer ran on that checkout; a forged record whose digests match the files passes as `attested`, which is why the label says attested and the same trust as `code-bundle`'s commit applies. Also, the bundle holds `.rs` files only, so `Cargo.toml`, `Cargo.lock`, features and toolchain, which also steer resolution, are not covered by `bundle_digest`. A later contract may add a manifest digest; it is not proposed here.

**Decoder.** Std-only protobuf wire reader (varint, length-delimited, 32-bit and 64-bit skips), in `portfolio_domain` beside `code.rs`, pure with no I/O (D7). It reads only the fields in section 2 and skips every unknown field, as the proto format intends. No recursion, so nesting cannot overflow the stack.

**Mapping.** For each document whose `relative_path` is a bundle `.rs` file: a Definition occurrence becomes a symbol with line = range start + 1; a non-definition occurrence of a symbol defined in the index becomes an edge. The caller (`from`) is the innermost definition whose enclosing range contains the occurrence; with no enclosing range available, attribution falls back to the file's module symbol and the edge is marked so. `local` symbols are never edges. `Generated` occurrences are kept but flagged. External symbols (other packages, std) are not edges, as today.

**Symbol paths.** SCIP descriptors are parsed into our `crate::mod::Type::name` form on a best-effort basis; whatever cannot be mapped is a gap, not a guess. Symbols keep the SCIP string as evidence so a reader can see what was resolved.

**Output.** The same `portfolio-code-graph-v1` file and `callers` / `impact-serve` answers, with `analyzer` naming the SCIP path and a new edge `resolution` value (working name `indexed`). Whether adding that value is additive or needs `portfolio-code-graph-v2` is a D21 question for the owner (section 7); everything else in the answer shape is unchanged.

## 4. Trust and failure rules (proposed)

Fail closed, nothing written, exit 1: not protobuf or truncated; an index over a size cap; documents, occurrences or string lengths over caps; a negative or inverted range; `tool_info.name` not on an allow-list (set by the owner, initially rust-analyzer); a document path that is absolute, has `..` or is repeated. Exit 2 (valid but partial), each recorded as a gap: a bundle `.rs` file with no index document (stale or partial index); an index document whose path is not in the bundle; text in the index that disagrees with the bundle's text, when `text` is present (an extra check only, never proof of binding; most indexes may omit `text`); a symbol string that cannot be mapped. Any one gap makes the answer not `complete`. The answer says the edges came from an external indexer run outside PI, and a mismatching `--current` commit is `stale`, as now. The provenance checks of section 3a run first; with `unbound` or any mismatch nothing below can make an answer current. A clean index never claims exhaustive callers: macros, trait dispatch and anything the indexer skipped can still be absent without a gap, so `complete` keeps its meaning of "no recorded gap".

## 5. Tests (when code is approved)

**Two-commit provenance fixture** (hand-built bytes, `text` omitted from every document): commits C1 and C2 with identical paths `a.rs` and `b.rs`; `a.rs` has the same text in both, `b.rs` moves a function so a call's target line differs. Index I1 is built for C1 (hand-written). Bundles B1 and B2 are the two commits. Cases: (1) I1 + B1 + record(C1, sha(I1), digest(B1)) is `attested`, `fresh` against C1, complete if no gaps. (2) I1 + B2 + the same record: refuse, `bundle_digest` mismatch, although every path matches and `a.rs` is identical. (3) I1 + B2 + record(C2, sha(I1), digest(B2)): passes by design as `attested` and is documented as the residual forgery case, with the assertion that the label says `attested`, not verified. (4) I1 + B1 + record with another index digest: refuse, `index_sha256` mismatch. (5) I1 + B1 and no record: refuse; with `--allow-unbound` it writes `unbound` edges, never `fresh` or `complete`, exit 2. (6) record commit differs from the bundle's: refuse. Further cases:

Hand-built tiny SCIP byte fixtures (written in the test, no external tool) for: the happy path; unknown fields skipped; truncated varint; length past the end; oversize caps; foreign tool name; duplicate and traversal paths; missing and extra documents; inverted range; `local` symbols; enclosing-range attribution and its fallback; byte-identical rebuild. A second fixture from a real rust-analyzer run on this repository, produced by the operator, after the spike.

## 6. Cost and risk

Code: a decoder of about a few hundred lines plus the mapping, in the size class of the scanner. Risks: the symbol-string mapping is lossy; coverage depends on the operator indexing each repository (the pilot stays this repository, D137, so Layer 2 for the cohort needs operator work per repo); rust-analyzer needs a buildable workspace and its output changes by version, so the allow-list should record tool name and version in the graph; a hand-written decoder is code we must fuzz-test ourselves (D14 traded a dependency for this).

## 7. Decisions for the owner

1. **Provenance boundary (blocker from review of this note).** Approve section 3a as the design: record bound to exact index bytes and whole-bundle digest, `attested` versus `unbound`, refuse by default. Recommended: yes. The alternative named in review, keeping all edges explicitly unverified with no record at all, is what `unbound` already provides, so it stays available behind a flag.
   **Answered 2026-12-18: yes** (D1190, index D175).
2. **Spike gate.** May the operator produce one index of this repository with rust-analyzer (an operator action on their machine; PI and agents run nothing) so the fixture can be inspected before any code is approved? Recommended: yes, it settles section 2's unknowns, which decide whether attribution works at all. The alternative is to approve code on assumptions.
   **Answered 2026-12-18: yes**, one operator-run index only (D1190, index D175).
3. **Contract.** Additive `resolution` value in v1, or a v2 graph (D21)? Recommended: decide after the spike shows what the index really carries.
   **Answered 2026-12-18: not decided; decide after the spike** (D1190, index D175).
   **Answered 2026-12-22: v2** (`portfolio-code-graph-v2` with typed provenance; Nano, "v2"; D1219, index D179). Contract version only; no code approved (Q1051).
4. **Tool allow-list.** rust-analyzer only, or any indexer that emits SCIP? Recommended: rust-analyzer only, by name and version.
   **Answered 2026-12-18: rust-analyzer only, by name and version** (D1190, index D175).

Nano's words (project thread, 2026-12-18T20:47:26Z): "yes, yes, decide after spike, rust-analyzer only". These are design-level approvals and the operator-run spike only; no code, dependency, agent-run indexer, live access or card move (D1187, index D174).

Approval of this note does not authorize code; that is a separate step, as with every slice (D141, D149).

## 8. Spike (approved 2026-12-18, D1190; operator-run)

Operator runs `rust-analyzer scip` on this repository at a pinned commit, writes the provenance record for it, and gives both as a fixture. We then check, on the real file: tool name and version, whether typed or packed ranges are used, whether enclosing ranges and `enclosing_symbol` are set, how Rust symbols and macros are spelled, whether `Generated` and `Test` roles appear, and index size against the proposed caps. The result is written up before any code is proposed.

### Operator steps (proposed commands, unverified: check each flag against `rust-analyzer --help` first)

The operator runs these on their own machine; PI and agents run nothing. Indexing loads the workspace and runs its build scripts and proc macros there, so use a clean checkout at the pinned commit.

1. Pick the commit and check out a clean tree: `git clone <repo> spike && cd spike && git checkout <40-hex-commit>`.
2. Index it: `rust-analyzer scip . --output ../index.scip`. Note `rust-analyzer --version` and any warnings it prints.
3. Make the bundle from the same tree: `portfolio-cli code-bundle . <REPOSITORY_ID> <commit> ../bundle.json`.
4. Hash the index: `sha256sum ../index.scip`.
5. Share `index.scip`, `bundle.json`, the version line and the hash, and say how the index was produced. The provenance record is written by hand for the spike, since no code builds it yet.

The reader then inspects the real file offline, with no network, and the write-up lists what it found against section 2's unknowns.

Spike result: [SCIP-SPIKE-RESULT.md](SCIP-SPIKE-RESULT.md).
