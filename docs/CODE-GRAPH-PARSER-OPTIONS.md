# Code graph precision: parser crate, SCIP ingest or keep the scanner (#1743)

Status: **options note, docs only.** Nothing here is approved. No code and no dependency follows until the owner chooses (D14, D153). Written for Mill Board #1743; companion to [CODE-GRAPH-PROPOSAL.md](CODE-GRAPH-PROPOSAL.md) section 3, which listed these options before the scanner existed.

## 1. The question

D152 stopped patching the std-only scanner and merged it with documented limits, deferring "a parser crate (tree-sitter) or SCIP ingest" to a separate owner decision (D153 created #1743 for it). This note compares the three paths so that decision can be one tap. Recorded and binding: D139 (build our own, adopt no product), D140 (std-only first; b and c revisited under D14), D152, D153, D136 (graph DB allowed if needed), D14 (justify each dependency; a new family is the owner's call), D11 (repository content is never executed), D12 (check existing capability), D1, D9, D10 (inferred stays inferred, gaps never dropped), D21 (contract change means version, fixtures, negative tests), D101 (operator-supplied export pattern).

## 2. What the scanner cannot do today

From [contracts/v1/CODE-GRAPH.md](../contracts/v1/CODE-GRAPH.md): every edge is `inferred` (`qualified`, `scope` or `name`); no trait-object or generic dispatch, no macro expansion, no stored closures, no scope tracking for aliases; braced or array const-generic arguments are recorded as gaps, so such files make answers non-`complete`. It found no gaps on this repository, and about eleven review rounds each found a narrower edge case (D152). The cost of staying is an endless tail of edge cases plus ambiguity (`name` edges list every candidate). Two kinds of miss differ: a recognized unsupported form is recorded as a gap, so the answer is not `complete`; but calls made through macro expansion or generated code, trait-object or generic dispatch and stored closures are omitted **without** a gap. `complete` only means freshness is `fresh` and no gap is recorded, never that callers are exhaustive (CODE-GRAPH.md "Answer"; `code_graph::callers`).

## 3. Options

### A. Keep the std-only scanner (D140 default)

- **Capability:** as section 2. Syntactic and name-based only.
- **Dependency cost:** none. Offline, no token (CODE-GRAPH.md "Boundary").
- **Fit:** exact fit with D14, D11, D7, D139. Nothing to approve.
- **Failure modes:** missed edges in constructs it does not parse; `name` edges over-approximate; each new Rust syntax form is more scanner code. Over-approximation shows in `resolution`; unsupported syntax shows as a gap; macro-generated, dynamic-dispatch and stored-closure calls are missed silently (section 2). A reader must not take a gap-free answer as exhaustive.
- **Cost to change later:** none; B and C stay available behind the extraction port.

### B. Parser crate (tree-sitter)

- **Capability (unverified assumption, not measured here):** a real, error-tolerant syntax tree for Rust that should close the const-generic forms and much of the syntax tail and replace hand-written lexing. No grammar was run against this repository, so how much of the tail it closes is not known. It does **not** resolve names, macros, traits or types: edges stay `inferred`, only fewer syntax gaps. A tree-sitter grammar does not add type resolution.
- **Dependency cost:** a new dependency family (core crate plus a Rust grammar crate). tree-sitter's core crate compiles a C runtime from a build script (`cc` build dependency, per its docs.rs page), so CI and operators need a C toolchain, and the generated grammar is C source we would not review. Pure-Rust ports exist (for example `tree-sitter-c2rust`) but are third-party forks. This is the largest audit and supply-chain step of the three, against D14's "minimal dependencies". The `portfolio-domain` crate has no dependency beyond serde and sha2 today, so the crate must be placed in an adapter behind the port (D7), not in the domain.
- **Fit:** D11 holds (parse only, nothing executed). D139 holds (we build the graph; the parser is a library, not a product). Needs an explicit D14 owner decision and a justification row.
- **Failure modes:** grammar and runtime version drift changes trees and so changes digests; a build-script or C-toolchain failure on a platform; error-tolerant parsing can produce a tree with `ERROR` nodes that we must turn into gaps or the "complete" claim weakens; false sense of precision, since edges are still name-based.
- **Contract impact:** probably none if the scanner's output shape is kept; `analyzer` in the graph file would need a new value (D21 review).

### C. SCIP ingest (operator-supplied index)

- **Capability (unverified assumption, not measured here):** rust-analyzer's `scip` command is reported to write a SCIP index (protobuf) with resolved definitions and references. That it resolves through macros and traits, and that edges could carry a label stronger than `inferred`, are assumptions from general knowledge, not checked against primary documentation or a run on this repository. D10 would keep any such edge labelled with its producer.
- **Dependency cost:** two ways to read the file. A std-only protobuf decoder (hand-written, bounded; SCIP's schema is small) adds no dependency but is code we own and must fuzz-test with negative cases. Or a protobuf crate (the Sourcegraph `scip` crate pulls one), a new family. Producing the index is outside PI: rust-analyzer loads the project and runs build scripts and proc macros on the operator's machine.
- **Fit:** D11 holds only because PI itself executes nothing; the execution moves to the operator, as in the D101 Ledger export pattern. That is the same boundary the proposal accepted (section 3, option c). It adds a new input contract (D21), alongside `portfolio-source-bundle-v1`.
- **Failure modes:** the index is untrusted evidence produced by code that executed repository build logic, so it needs a trust rule, none of which is recorded yet. Proposed here, not decided: stamp repository and commit and refuse a mismatch; refuse unknown SCIP versions and tool names (fail closed, D21); bound size and counts; mark results as produced by an external indexer outside PI; keep gaps for files the index does not cover. Further risks: stale index versus `--current` (already handled by freshness); rust-analyzer needs a buildable workspace, so it can fail or give partial indexes on a broken checkout; it gives nothing for repositories nobody indexed, so cohort coverage depends on operator work and conflicts with fully derived-from-repos rebuilds (CODE-GRAPH-PROPOSAL section 1: "rebuildable from the repos alone"); SCIP symbol strings need a mapping onto our symbol paths.
- **Interaction with #1742:** the live producer (D154-D160) fetches `.rs` text through the content ports. It cannot produce a SCIP index, because indexing needs a full checkout and a build. C therefore means an operator-run step on every refresh.

## 4. Comparison

| | A scanner | B tree-sitter | C SCIP ingest |
|---|---|---|---|
| Precision | syntactic, name-based (measured: CODE-GRAPH.md) | assumed better syntax, still name-based | assumed resolved by rust-analyzer |
| New dependency | none | new family, C build step | none (own decoder) or protobuf crate |
| Runs in PI offline from bundle | yes | yes | needs operator-built index |
| Works with #1742 live producer | yes | yes | no, needs checkout and build |
| D11 | holds | holds | holds, execution moved to operator |
| New contract (D21) | no | unlikely | yes, plus trust rules |
| Main risk | edge-case tail | supply chain, tree drift | provenance, coverage, upkeep |

## 5. Recommendation

**Stay on A and close #1743 unless a real answer is wrong enough to matter.** Reasons: A is the only path with no decision cost, it records gaps for the syntax it recognizes it cannot read (it still misses macro-generated and dynamic calls without a gap, so answers stay advisory), and the card's trigger in D140 is "when precision needs it"; no consumer has yet reported a wrong caller list. B buys less than it appears: it fixes syntax gaps but not resolution, and costs the biggest dependency. C buys the real precision but changes the trust model and coverage story, and cannot ride the #1742 producer.

If precision is wanted now, prefer **C with a std-only decoder** over B: no dependency, PI still executes nothing, and it reuses the D101 export pattern. Treat B as the last resort. The expert's view agrees (ESCALATE; recommend A unless precision is needed now, else C).

## 6. The one decision for the owner

Which path may #1743 move to design: **(a)** stay std-only and close #1743; **(b)** approve a tree-sitter dependency family; **(c)** approve a std-only SCIP reader (own decoder, new input contract, no crate). Recommended: **a**, or **c** if precision is needed now. Approval authorizes a design note and then code in separate steps (D14, D21). This choice has no question number yet; it needs one logged by the expert (never invented here).

## 7. Sources and what was not verified

Repo docs and decision rows cited above. External facts were read from search summaries on 2026-12-14, not from source: rust-analyzer has a `scip` subcommand writing protobuf, and tree-sitter's core crate builds C code with `cc`. Check both, and the current grammar crate, before relying on them in a design. Only section 2 and the scanner rows are measured or documented in this repository; every capability claimed for B and C (syntax coverage, macro and trait resolution, edge labels) is an unverified assumption until a spike on this repository or primary documentation confirms it. The recommendation does not depend on them: it rests on D140's trigger, the dependency and trust cost, and the #1742 incompatibility.
