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

**Input.** `portfolio-cli scip-graph-build SOURCE_BUNDLE SCIP_INDEX GRAPH_JSON [--now RFC3339]`. The source bundle (`portfolio-source-bundle-v1`, already carries repository ID, exact commit and file texts) supplies identity; the `.scip` file supplies resolution. This is the D101 export pattern: two operator-supplied files, no network. The commit is therefore still what the operator says it is, as for `code-bundle`.

**Decoder.** Std-only protobuf wire reader (varint, length-delimited, 32-bit and 64-bit skips), in `portfolio_domain` beside `code.rs`, pure with no I/O (D7). It reads only the fields in section 2 and skips every unknown field, as the proto format intends. No recursion, so nesting cannot overflow the stack.

**Mapping.** For each document whose `relative_path` is a bundle `.rs` file: a Definition occurrence becomes a symbol with line = range start + 1; a non-definition occurrence of a symbol defined in the index becomes an edge. The caller (`from`) is the innermost definition whose enclosing range contains the occurrence; with no enclosing range available, attribution falls back to the file's module symbol and the edge is marked so. `local` symbols are never edges. `Generated` occurrences are kept but flagged. External symbols (other packages, std) are not edges, as today.

**Symbol paths.** SCIP descriptors are parsed into our `crate::mod::Type::name` form on a best-effort basis; whatever cannot be mapped is a gap, not a guess. Symbols keep the SCIP string as evidence so a reader can see what was resolved.

**Output.** The same `portfolio-code-graph-v1` file and `callers` / `impact-serve` answers, with `analyzer` naming the SCIP path and a new edge `resolution` value (working name `indexed`). Whether adding that value is additive or needs `portfolio-code-graph-v2` is a D21 question for the owner (section 7); everything else in the answer shape is unchanged.

## 4. Trust and failure rules (proposed)

Fail closed, nothing written, exit 1: not protobuf or truncated; an index over a size cap; documents, occurrences or string lengths over caps; a negative or inverted range; `tool_info.name` not on an allow-list (set by the owner, initially rust-analyzer); a document path that is absolute, has `..` or is repeated. Exit 2 (valid but partial), each recorded as a gap: a bundle `.rs` file with no index document (stale or partial index); an index document whose path is not in the bundle; text in the index that disagrees with the bundle's text, when `text` is present; a symbol string that cannot be mapped. Any one gap makes the answer not `complete`. The answer says the edges came from an external indexer run outside PI, and a mismatching `--current` commit is `stale`, as now. A clean index never claims exhaustive callers: macros, trait dispatch and anything the indexer skipped can still be absent without a gap, so `complete` keeps its meaning of "no recorded gap".

## 5. Tests (when code is approved)

Hand-built tiny SCIP byte fixtures (written in the test, no external tool) for: the happy path; unknown fields skipped; truncated varint; length past the end; oversize caps; foreign tool name; duplicate and traversal paths; missing and extra documents; inverted range; `local` symbols; enclosing-range attribution and its fallback; byte-identical rebuild. A second fixture from a real rust-analyzer run on this repository, produced by the operator, after the spike.

## 6. Cost and risk

Code: a decoder of about a few hundred lines plus the mapping, in the size class of the scanner. Risks: the symbol-string mapping is lossy; coverage depends on the operator indexing each repository (the pilot stays this repository, D137, so Layer 2 for the cohort needs operator work per repo); rust-analyzer needs a buildable workspace and its output changes by version, so the allow-list should record tool name and version in the graph; a hand-written decoder is code we must fuzz-test ourselves (D14 traded a dependency for this).

## 7. Decisions for the owner

1. **Spike gate.** May the operator produce one index of this repository with rust-analyzer (an operator action on their machine; PI and agents run nothing) so the fixture can be inspected before any code is approved? Recommended: yes, it settles section 2's unknowns, which decide whether attribution works at all. The alternative is to approve code on assumptions.
2. **Contract.** Additive `resolution` value in v1, or a v2 graph (D21)? Recommended: decide after the spike shows what the index really carries.
3. **Tool allow-list.** rust-analyzer only, or any indexer that emits SCIP? Recommended: rust-analyzer only, by name and version.

Approval of this note would not authorize code; that is a separate step, as with every slice (D141, D149).

## 8. Spike (proposed, after decision 1)

Operator runs `rust-analyzer scip` on this repository at a pinned commit, and gives the `.scip` file as a fixture. We then check, on the real file: tool name and version, whether typed or packed ranges are used, whether enclosing ranges and `enclosing_symbol` are set, how Rust symbols and macros are spelled, whether `Generated` and `Test` roles appear, and index size against the proposed caps. The result is written up before any code is proposed.
