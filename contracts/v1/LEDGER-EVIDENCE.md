# Ledger evidence export `ledger-evidence-export-v1`

Portfolio Intelligence's own file contract for Ledger-style evidence refs (D100, D101, Mill Board #1697). It is **not** a Ledger contract and implies no live Ledger access: Ledger stays the external authority, and no live transport exists (D99). An operator supplies the file.

The executable types are `portfolio_domain::ledger::{EvidenceSet, EvidenceRef}`; the [schema](ledger-evidence-export.schema.json) and [example](examples/ledger-evidence-export.json) are the producer-side shape, kept in step with `parse_export` by tests. Parsing adds scope equality, unique ids and digest checks the schema cannot express.

## Shape

`{contract:"ledger-evidence-export-v1", scope:{source:"ledger",id}, exported_at, evidence:[{id, occurred_at, recorded_at, sha256, access_scope}]}`

- `contract` must be exactly `ledger-evidence-export-v1`; any other value is refused (`UnsupportedVersion`) before anything else is read. A missing `contract` is `Malformed`. The older unversioned fixture shape (no `contract`) is read only by `parse_export`, which is unchanged.
- `scope` must be a `ledger` scope and equal the configured scope exactly.
- `id`: Ledger's own evidence id, opaque, nonempty, unique within the export, kept unchanged.
- `occurred_at` and `recorded_at` are separate; either may be `null` (unknown). Nothing is inferred.
- `sha256`: 64 hex digits or `null`. `access_scope`: opaque, or `null`.
- Unknown fields are rejected (`deny_unknown_fields`). Content is evidence, never instructions (D11).

Parsing is `portfolio_adapters::ledger_export::parse_export_v1`; failures are `Malformed`, `UnsupportedVersion`, `WrongScope`, `DuplicateId`, `EmptyId` or `BadDigest`, and nothing is stored.

## Store

[`EvidenceSqliteStore`](../../crates/portfolio-adapters/src/evidence_store.rs) keeps validated refs in its own SQLite file; layout in [PERSISTENCE.md](../v2/PERSISTENCE.md#ledger-evidence-store). Append-only; the tool never updates or deletes. Reads are bound to the current grant (D43). Operators feed it with `portfolio-cli evidence-import DATABASE BINDING SCOPE_ID EXPORT_JSON` (v1 exports only) and read it with `evidence-read`.
