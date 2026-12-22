# SCIP spike result (#1743, D1190)

Status: **findings, docs only.** One operator-approved spike of the SCIP reader design ([SCIP-READER-DESIGN.md](SCIP-READER-DESIGN.md) section 8). No code, dependency or contract change. Everything below is measured on one index of this repository; the proposals at the end are not decided.

## What was run

On the operator's Windows machine, in a clean clone outside any other repository, at commit `0ddcee6d133a81913cc7509411405d0690b56f1c` of this repository (main at the time): `code-bundle` produced a bundle (197 files, none skipped, SHA-256 `5cf610fa0c242298fc06d9e90e9c97cd5aab2e610005a23efdca941619a6dc49`), and rust-analyzer `scip` produced an index. The index files are not committed. An agent, at the owner's request, ran the commands and a throwaway read-only decoder; it changed nothing in the repository.

- **rust-analyzer 1.93.0 (the repo's pinned toolchain): crashed twice**, exit 101, panic "Invariant violation: file emitted multiple times" in its own SCIP command. Cause not established. No index.
- **rust-analyzer 1.99.1 (stable, 2026-10-13), with cargo and sysroot still on the pinned 1.93.0: exit 0 in 24 s.** Index 9,667,955 bytes, SHA-256 `6ea99f7c0b301236a189ba15afc126f32bb682424c7cf511ef927cd13e6fc43c`. Its log held 396 "Duplicate symbol" reports (88 for crate roots), 129 "enclosing definition with no name" errors and 74 "definition should have been in an SCIP document but was not" errors.

The index decoded with no error or unknown field.

## Findings against the unknowns in the design note

| Unknown (design section 2) | Measured |
|---|---|
| Typed or packed ranges | **Packed only** (field 1); no typed ranges. The decoder must read packed `range`; typed ranges stay tolerated. |
| Enclosing ranges | **Present on all 16,046 definitions** (packed field 7). So caller attribution by innermost enclosing range works. `enclosing_symbol` is set on 11,116 of 16,205 symbol records, so it is not a substitute. |
| Roles | **Only `Definition`** is ever set (16,046 of 99,126 occurrences); the rest have no role. No `Import`, `Generated`, `Test` or `ForwardDefinition`. The `Generated` flag in the design has nothing to read; references are told apart only by absence of the Definition bit. |
| `text` | **No document carries source text.** The index cannot show which revision it came from, which confirms the provenance boundary of design section 3a. |
| Paths | **Backslashes** (all 182 documents), because it was produced on Windows. They must be normalised to `/` before matching the bundle, and the traversal and absolute-path refusals must run after normalising. |
| Metadata | tool name `rust-analyzer`, version `1.99.1 (58cf8f9c 2026-10-13)`, no arguments, protocol version left at default, UTF-8 text and position encoding. `project_root` is a local absolute `file://` path: **the reader must not copy it into the graph.** |
| Symbols | 5,649 global symbols, 490 distinct locals (260 reused across files, so locals are per file). Examples: a function `name().`, a method `Type#name().`, macros `name!`, a trait-impl method `impl#[Type][Trait]name().`. 11 macro symbols, 2 defined in the index. No `external_symbols`. |
| Cross-file references | 14,570 resolved across files, for example a test file's call to the function it tests. |
| Size | 182 documents, 99,126 occurrences, at most 3,495 in one file. |

## Findings that change the design

1. **Global symbol strings are not unique.** 140 have more than one definition (139 across files). 134 of those are defined only under `tests/`; none has two definitions outside tests. The mapping must keep every candidate and mark an ambiguous edge, not pick one, as `name` edges already do.
2. **Unresolved references are common.** 957 references to this repository's own symbols (201 distinct, mostly derived `PartialEq`, `Clone` and `Default` methods) have no definition in the index, and 39,003 further global references have no definition in it (external crates included). They must be counted as unresolved, never silently dropped and never treated as callers or as none.
3. **Coverage is not complete.** 15 of the 197 bundle files have no document, all under `fixtures/` (sample crates that are not workspace members). Under design section 4 each would be a gap, so every answer from this repository would be non-`complete`. A rule for files outside the indexed workspace is needed (record them as gaps, or let the provenance record list an excluded set). The log also reported 74 definitions missing from their document, so even indexed files can be partial.
4. **The tool allow-list must name a working version.** 1.93.0 crashed; 1.99.1 ran only when called directly from the stable toolchain, while cargo and sysroot stayed on the pinned 1.93.0. Allow-listing "rust-analyzer 1.99.1 on that setup" is evidence-based; allow-listing the name alone is not enough. Index quality also moves with the version (the error counts above), so the version belongs in the graph.
5. **The index stays untrusted.** Besides the missing revision, the producer reported internal errors and the symbol table has duplicates, so the `attested` label must keep meaning "operator-attested, externally produced, still inferred where ambiguous".

## Proposals for the contract decision (decided 2026-12-22: v2, Nano "v2", D1219, index D176; the alternatives below were not chosen; no code approved, Q1051)

Graph file structs deny unknown fields, so a new field or a new `resolution` value makes every reader that predates it refuse the file (fail closed, D21). That settles the question the note left open, as a recommendation:

- Recommended: **`portfolio-code-graph-v2`**. It needs a provenance block (state `attested` or `unbound`, the index digest, tool name and version, counts of unresolved references) and an `indexed` resolution plus an `ambiguous` marker. Doing this inside v1 would work only if every reader is rebuilt with it and no old graph file is kept, which the contract does not promise.
- Alternative: keep v1 and ship the SCIP graph as a separate file contract (`portfolio-scip-graph-v1`) with its own commands. Costs a second query path; leaves the scanner's graph untouched.
- Not recommended: add values to v1 and rely on version skew not happening.

Further sizing proposals, from this one sample, for the fail-closed caps: index up to 64 MiB, up to 5,000 documents, up to 5 million occurrences, each string up to 4 KiB. This repository used under 15 percent of the byte cap and under 4 percent of the document cap. Caps are limits to refuse hostile input, not a promise to index larger repositories.

## What the spike does not show

One repository, one commit, one toolchain, one operator machine. It does not show that the index is accurate (resolved edges were sampled, not checked against a compiler), how macro-generated or trait-dispatched calls appear, other repositories' behaviour, or whether a run with the pinned toolchain's own analyzer would pass on another version. It does not approve the reader, any code or any dependency.
