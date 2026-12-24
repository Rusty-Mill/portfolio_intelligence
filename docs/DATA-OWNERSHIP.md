# Data ownership: what Portfolio Intelligence owns

Status: **design proposal for Mill Board #1718. Nothing here is approved or built.** Nano approves this note before any code. Public-safe: no private repository details.

Principle (Nano, 2026-12-07): each kind of fact has one owner. GitHub owns which repos exist. Mill Board owns projects, their status and the repo each maps to. remind-me owns decisions and questions. Portfolio Intelligence (PI) owns derived analysis only.

## 1. Classes

- **Read-only**: owned elsewhere; PI reads it behind a port and never writes it (D1, D9).
- **Cache**: a copy of a read-only source kept for audit and offline use. Never an authority; may lag; a refetch or re-import replaces nothing that was preserved.
- **Derived**: computed by PI from read-only data and caches. Deleting it loses nothing: it is rebuilt from the same inputs, which are preserved caches.
- **Owned**: written only by PI, and not recomputable from another system (operator config, PI's own proposal history).

## 2. Data sets

| Data set | Where | Class | Authority / rebuild from |
|---|---|---|---|
| Projects, status, repo-to-project mapping, cards | Mill Board | Read-only | Mill Board (live read behind a port, D146; not yet built, see section 4) |
| Repo existence, metadata, activity | GitHub | Read-only | GitHub |
| Decisions and questions (D/Q numbers), memories | remind-me | Read-only | remind-me |
| Ledger evidence | external Ledger | Read-only | Ledger |
| Sync store (pages, checkpoints, inputs; GITHUB-SYNC) | SQLite | Cache | GitHub. Distinct past versions are kept as evidence; a refetch gives only the current state |
| Knowledge store (documents, revisions, tombstones; D95/D96) | SQLite | Cache | operator's export files; digest-only unless `--retain-original` |
| Evidence store (LEDGER-EVIDENCE, #1697; D100-D102) | SQLite | Cache | operator's Ledger exports; Ledger stays the authority |
| Registry snapshots: exact published bytes, lineage, original artifacts, identity crosswalks (PERSISTENCE) | SQLite | Cache | published inputs, kept as evidence; includes claims and verified decisions supplied by publication that no other store can recover |
| Registry relational projections and queries (v1/v2) | SQLite | Derived | the preserved snapshots (`rebuild`) |
| Development snapshots and history (commits, releases, PR metadata; GITHUB-DEVELOPMENT, D90) | SQLite | Cache | GitHub; append-only, a refetch cannot reproduce an earlier observation |
| `derive` output (activity, dormancy and link candidates) | files | Derived | development snapshots, registry, config |
| Scores, what-ifs, priority report, similarity, duplicates, capability and resume views | computed | Derived | registry, caches |
| Workbench bundle, `agent-query` and MCP answers | files or computed | Derived | the above |
| City view | files | Derived, paused (D103) | GitHub |
| Handoff store: recommendations, owner-decision proposals, refusals (D97) | SQLite | **Owned** | PI's own output history. A proposal is not a decision |
| Read policy (grants, scopes), `SOURCES_JSON`, scoring weights, taxonomy | config files | **Owned** | operator |

Nothing else is stored. PI keeps no project list, no repo list, no decision text and no card status of its own.

## 3. Rules

1. **Repo and project list.** Read from Mill Board. A repo in a PI source but unknown to the board is shown `unassigned` with its evidence; PI never keeps a second list or assigns it (D9).
2. **Discovery is evidence only.** GitHub sync stays, but supplies evidence about each repo (metadata, activity, content reads), not which repos are tracked.
3. **Rebuild.** Every derived set is a pure function of read-only inputs and caches plus config. Acceptance test: rebuild on a fixture and compare byte for byte (digests exist already). Caches are the inputs; they are preserved, not rebuilt.
4. **Evidence on every insight.** Each insight carries source refs, with observed, inferred, planned and approved kept distinct (D10). Inactivity is shown as dormancy candidate, never abandonment; similarity as candidate, never verified duplication (D1, D9).
5. **Accepting a recommendation writes nothing authoritative in PI.** Nano records the decision in remind-me (D/Q number) and the work as a Mill Board card. PI stores no decision text. At read time it may cite the D number and card number as evidence refs, and shows an unresolved reference as unresolved. Authority stays with D19 (decisions only through the authority port, owner-approved).
6. **Wheelhouse Portfolio tab** reads PI's derived output only (workbench bundle or `agent-query`), read-only. It never reads PI's caches or Mill Board through PI.
7. **Hidden means absent.** A source outside the grant leaves no trace in any derived output (D43).

## 4. Until Mill Board #1716 lands

Nothing changes (D144). The sync config (`allowed_owners`, `organizations`, `public_users`, `repositories`) remains the only repo source and is labelled interim. #1716 is not yet usable: its implementation is in an open Rusty Mill PR (#2202) that is not deployed, so no board repo list exists to read. After #1716, the board list becomes the input and PI's config keys narrow to evidence scope and grants.

## 5. Build slices

Status (D161-D172): slices 1 and 2 are built on fixtures, and the live read is built but never run. The `ProjectDirectory` port (`portfolio-app`), a file adapter over a saved `board_projects` answer and `assign` mark a repo the directory does not list `unassigned`. The workbench reads an optional `directory` source and emits `unassigned` (contracts/v2/WORKBENCH.md). The live read is `portfolio-cli board-directory-fetch OUTPUT_JSON`: one operator-run `POST $MILL_BOARD_URL/api/board_projects` with body `{}` and `Authorization: Bearer $MILL_BOARD_TOKEN`, https only except plain http to a literal `127.0.0.1` or `[::1]` (never the name `localhost`; no proxy is used for it, D170), no redirects, 1 MiB cap, on the curl transport (D45). It refuses a body that is not decodable JSON or that echoes the token, and saves a rebuilt copy holding only the fields PI reads (D172), so a failed run keeps the previous file, and the workbench stays offline and deterministic by reading that file. No agent holds a token or has run it: the first live call is Nano's, with a dedicated token (D168).

1. `ProjectDirectory` port in the app crate (read-only, no copy kept as authority). A fixture implementation serves tests only until a live transport is approved (Q-B). Add `unassigned` to registry and workbench views.
2. Registry build takes the repo list from the port; sync keeps evidence only.
3. Evidence refs for D and card numbers on proposals (read-only citation). Built as a library only (`portfolio-app` `citations`, D176): an operator file maps proposal ids to `{kind, number}` refs, optional saved lookup exports mark each `resolved` or `unresolved`, refs for proposals outside the grant are cut (D43), no text is stored. A `citations` section of the workbench bundle waits for Nano's answer (Q1053).
4. A rebuild-equals-fixture test over all derived sets. Built for the impact graph, code graph, code bundle, continuity, registry projections (entities, relationships), the priorities report and the workbench bundle (`crates/portfolio-cli/tests/rebuild.rs`, goldens in `fixtures/rebuild/`). Each build runs in its own process, so hash-order dependence fails the test; no covered path reads the wall clock.

## 6. Questions for Nano

- **Q-A (answered, D145).** a) Keep D1, D22 and D100 as written; this note only adds the board as the repo list source, and PI discovery keeps evidence only.
- **Q-B (answered, D146).** PI reads the project and repo list from the authoritative source (Mill Board) itself, never from a copy kept as authority. A live read is therefore the target. Still open, and not built by this note: transport (MCP or API), authentication, and approval to build (a later decision, D99 pattern).
- **Q-C (answered, D147).** The Wheelhouse tab reads existing workbench or `agent-query` output; no new contract.
- **Q-D (answered, D148).** The handoff store is owned.
- **Q-E (decided as default, D143).** Absent repos show `unassigned`; accepted recommendations are cited, not stored.

## 7. Out of scope

New analyses, the city view, any change to Mill Board or remind-me (#1716, #1717, #1711), acting on recommendations automatically.
