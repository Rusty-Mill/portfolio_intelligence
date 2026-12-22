# SCIP spike result (#1743, D1190)

Status: **evidence only.** Records the operator-run spike that [SCIP-READER-DESIGN.md](SCIP-READER-DESIGN.md) section 8 asked for. No code, dependency or contract change is approved by it. Code approval stays a separate owner step (D1127, D1187).

## Run

Operator action on the owner's machine (Beast), one fresh clone of this repository at `0ddcee6d133a81913cc7509411405d0690b56f1c`, nothing committed, pushed or uploaded. rust-analyzer ran dependencies' build scripts and proc macros during analysis; PI ran nothing.

| Tool | Result |
|---|---|
| rust-analyzer 1.93.0 (the repo's pinned toolchain) | `scip` panics, exit 101: "Invariant violation: file emitted multiple times". No index. Likely cause, unconfirmed: four integration tests each declare `mod common;`, so one file is compiled into four targets. |
| rust-analyzer 1.99.1 (58cf8f9c, 2026-10-13, stable toolchain) | exit 0 in 9 s. `index.scip` 9,667,954 bytes, sha256 `06bad2899bc581976341a7c37ee951d3a9596d60889731a406ef971b38f7934d`. |

The index and its provenance record (`bundle_digest` still a placeholder, since no reader exists to compute it) stay on the operator's machine at `C:\dev\pi_spike`; 9.7 MB is too large to commit as a fixture without a decision.

## Answers to design section 8

The `scip` CLI was not installed, so these come from a small throwaway decoder run by the operator session. Treat them as unverified until a PI test decodes the same file.

- Documents: 182. Only tracked `.rs` files missing: 15 under `fixtures/`.
- Ranges: packed `range`, not the typed single/multi-line fields.
- `enclosing_range`: on 45,869 of 99,126 occurrences. `enclosing_symbol`: on 11,116 of 16,205 symbol entries. Attribution works for about half of occurrences; the module-fallback path of section 3 is the common case.
- Roles: only `Definition` (16,046). No `Generated`, no `Test`.
- `Document.text`: absent in every document.
- Symbol spelling, e.g. `rust-analyzer cargo portfolio-adapters 0.1.0 board_file/impl#[FileBoard][BoardRead]cards().`; a macro `rust-analyzer cargo portfolio-domain 0.1.0 registry/new_times!`; an external `rust-analyzer cargo serde_json 1.0.157 macros/json!`.
- Macro output: not marked (no `Generated` role), so macro-produced edges cannot be told apart.

## Findings that change the design

1. **Symbols are not unique across documents.** 139 symbols are defined in more than one file (a package's `crate/` is shared by its lib or bin and its integration tests). Section 3's "definition" mapping must handle several definitions per symbol.
2. **Windows paths.** `relative_path` uses backslashes and `project_root` holds a local path. Normalise `\` to `/` before the path checks of section 4, and never trust or store `project_root`.
3. **The export reports its own gaps** while exiting 0: 396 "duplicate symbol", 129 "enclosing definition with no name", 74 "definition should have been in an SCIP document". The reader cannot see these, so `complete` over an indexer-produced file needs the operator to attach the log, or must never be claimed.
4. **Tool version matters.** The pinned toolchain's rust-analyzer cannot export this repository. Version 1.99.1 can. The allow-list (D1190, rust-analyzer only, by name and version) should name 1.99.1 and later, not the repo's pin.
5. Size: 9.7 MB for 182 files, so the size cap in section 4 must be at least tens of MB.

## Still open

Additive `resolution` value in v1 or a v2 graph (D21), decided with code approval. This result does not settle it.

<!-- Sections below from the Compare-parser thread's write-up of the same spike (second run, 24 s). Its contract proposal was decided v2 (D1219) after the reader code was approved as additive v1 (D1205): see Q1051. -->

## Proposals for the contract decision (decided 2026-12-22: v2, Nano "v2", D1219, index D176; the alternatives below were not chosen; no code approved, Q1051)

Graph file structs deny unknown fields, so a new field or a new `resolution` value makes every reader that predates it refuse the file (fail closed, D21). That settles the question the note left open, as a recommendation:

- Recommended: **`portfolio-code-graph-v2`**. It needs a provenance block (state `attested` or `unbound`, the index digest, tool name and version, counts of unresolved references) and an `indexed` resolution plus an `ambiguous` marker. Doing this inside v1 would work only if every reader is rebuilt with it and no old graph file is kept, which the contract does not promise.
- Alternative: keep v1 and ship the SCIP graph as a separate file contract (`portfolio-scip-graph-v1`) with its own commands. Costs a second query path; leaves the scanner's graph untouched.
- Not recommended: add values to v1 and rely on version skew not happening.

Further sizing proposals, from this one sample, for the fail-closed caps: index up to 64 MiB, up to 5,000 documents, up to 5 million occurrences, each string up to 4 KiB. This repository used under 15 percent of the byte cap and under 4 percent of the document cap. Caps are limits to refuse hostile input, not a promise to index larger repositories.

## What the spike does not show

One repository, one commit, one toolchain, one operator machine. It does not show that the index is accurate (resolved edges were sampled, not checked against a compiler), how macro-generated or trait-dispatched calls appear, other repositories' behaviour, or whether a run with the pinned toolchain's own analyzer would pass on another version. It does not approve the reader, any code or any dependency.
