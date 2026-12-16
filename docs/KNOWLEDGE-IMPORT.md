# Knowledge import (M4.1, #1033)

Local, read-only import of authorized exports as evidence. Imported text is untrusted data, never instructions (D11). Contract semantics stay in `contracts/v1/SOURCE-READS.md` (`conversation_export`); this page documents the importer and adds no contract file.

## Formats chosen for this slice (builder's conservative set, pending owner confirmation)

| Format | Input | Document | Chunk locator |
| --- | --- | --- | --- |
| `markdown` | One UTF-8 file | One; id supplied by the caller; no timestamps | `L<start>-L<end>` blank-line blocks; `@<byte>` for pieces of an over-long block |
| `chat_gpt_conversations` | ChatGPT export `conversations.json` (JSON array) | One per conversation; id is the conversation `id`; create/update time converted from epoch seconds, else unknown | `message:<id>/<role>`, `@<byte>` for pieces; text parts only, ordered by time then id |

Everything else is rejected, not guessed. No other format parser and no new dependency were added.

## Behaviour

- Each revision keeps the extracted records and the SHA-256 of its source bytes; the artifact digest is recorded on the batch. The original bytes themselves are kept only on explicit opt-in (`Retention::KeepOriginal`, CLI `--retain-original`); by default no raw payload is stored (D95).
- Repeat import of identical bytes is `Unchanged`. Changed bytes append a revision; old revisions are never rewritten.
- Deletion: only an explicit tombstone, or a batch the operator declares `Coverage::Complete`. Coverage defaults to `Unknown` and then nothing is ever tombstoned. Tombstones keep every revision. A reappearing document is `Restored`.
- Cancellation is polled between documents. Stored documents are whole; a `Checkpoint` (digest of scope, artifact and the ordered document sequence, plus a count) resumes only the same batch under the same scope; any other batch, scope or an out-of-range count is refused before anything is written.
- Limits (defaults in `ImportLimits`): bytes, documents, chunks per document, chunk size. Violations are explicit `ImportError`s.
- Conversations with no text parts are still stored as present documents with no chunks (bytes and presence preserved, never tombstoned by a complete export) and are also listed in `skipped_empty` for the reviewer.
- The per-document chunk budget is checked before each chunk is allocated, so an oversized message cannot allocate past it.

## Limits of what this proves

Coverage is only the supplied artifact. ChatGPT history crawling, Project operations and automatic Project creation are unsupported. No classification of the text happens here.

## Persistent store and CLI (D95, D96)

`KnowledgeSqliteStore` (adapter `knowledge_store`) keeps everything in its own SQLite file (application ID `0x50494B53`, schema v1); the sync, registry and development-history files are untouched. Revisions (parsed document, source digest and, only on opt-in, the original bytes) are append-only: triggers refuse UPDATE and DELETE, retained bytes that no longer match the digest are refused on read (a digest-only row has none to check), and a foreign, future or altered file is refused on open. A revision and its cleared tombstone are written in one transaction. The `KnowledgeStore` port is fallible (`ImportError::Store`). By default the file holds extracted records and digests, not the raw export. With the opt-in it also holds raw private conversation bytes. The tool never prunes it.

```
portfolio-cli knowledge-import DATABASE SCOPE_ID FORMAT INPUT [--source-id ID] [--coverage unknown|complete] [--tombstone ID]... [--retain-original]
```

`FORMAT` is `markdown` (source id defaults to the file name) or `chatgpt`. The JSON report (outcomes, tombstoned, skipped_empty) goes to stdout; exit 0 on success, 1 on error. Coverage defaults to `unknown`, so nothing is tombstoned unless `--coverage complete` or `--tombstone` is given. The command cannot be cancelled and persists no checkpoint: re-running skips unchanged documents. Cancellation and checkpoints stay library behaviour.

Retention is per run. Opting in on a rerun of an already-imported, unchanged document is `Unchanged` and adds no bytes after the fact (revisions are append-only); only a new or changed revision keeps them. A checkpoint is bound to the retention mode it was made under.

**Retained bytes are not erased by later runs.** A later default (digest-only) run, a changed document imported without the opt-in, or a tombstone never removes or rewrites bytes an earlier opt-in run kept: revisions are append-only and tombstones only mark a document inactive (D95). Removing retained bytes needs the operator to delete the database file; the tool has no prune command.

## Not built yet

Any other format, a prune command, and surfacing imported knowledge in queries.

## Reading it back (U3a, D112-D115)

```
portfolio-cli knowledge-read DATABASE POLICY_JSON [SCOPE_ID]
portfolio-cli memory-read POLICY_JSON SEARCH_JSON MEMORY_SCOPE_ID
```

Both are read-only and gated by the lists in a `portfolio-read-policy-v2` POLICY_JSON ([QUERIES](../contracts/v2/QUERIES.md)): `knowledge_scopes` and `memory_scopes`. A scope that is not listed is dropped before any count or row, and a named scope that is not listed answers exactly like an empty one, so the grant is not revealed. A bare-array (v1) policy grants nothing.

`knowledge-read` prints `portfolio-knowledge-read-v1` with an `observed_at` (when the store was read): per granted scope, each document's id, title, times, chunk count, tombstone flag and every revision's digest. Document text is not returned. Import coverage is not stored, so it reads `"not recorded"`. It opens the store through a read-only connection and only if it is already an initialized knowledge store: a missing, empty, uninitialized or foreign file is an error and is never created, initialized or modified, even under a policy that grants nothing. A scope with no documents is left out of the listing, so an ungranted scope, a granted scope that is absent, and an empty one all answer identically. An ungranted `memory-read` label returns the same full envelope as an empty granted read (`memories`, `trimmed_ids`, `next_offset`), without opening the file. `memory-read` prints `portfolio-memory-read-v1` (also with `observed_at`) from one saved `remind_me_search` envelope (parsed as in [REMIND-ME-RETRIEVAL](REMIND-ME-RETRIEVAL.md)); memories carry no scope of their own, so the operator labels the file and the policy lists the label. Candidate extraction still has no reader; it needs registry entities and its own grant (not in U3a).

## Feeding the workbench from saved exports

`scripts/knowledge_feed.sh PORTFOLIO_CLI POLICY_JSON EXPORT_DIR OUT_DIR` wraps the three commands above for an operator or a scheduled refresh. It uses saved files only and opens no connection (D99). Layout: `EXPORT_DIR/knowledge/<scope>/conversations.json` (ChatGPT) and `*.md` per scope, and at most one `EXPORT_DIR/memory/<label>.json` (a saved `remind_me_search` envelope; the file stem is the memory scope label). It builds in a private (umask 077) staging directory and publishes by rename only after every step passed, so a failed run keeps the last good output and an existing link in `OUT_DIR` is replaced, never written through; the all-scope database is not published. Output: `OUT_DIR/knowledge.json`, `memory.json` and a manifest `knowledge.sources.json` whose `sources` the caller merges into the real `SOURCES_JSON` (paths resolve beside the manifest). A scope the policy does not list is dropped by the readers, so it never reaches the page. With no exports the manifest is empty and the view stays honestly empty. Export files hold private text: keep them out of the repository.
