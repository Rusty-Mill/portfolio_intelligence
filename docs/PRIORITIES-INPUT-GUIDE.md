# Priorities input: what the owner fills in

Feeds the What-if view (D124, D126). Contract: [WORKBENCH](../contracts/v2/WORKBENCH.md), factors: [PRIORITIZATION](../contracts/v1/PRIORITIZATION.md). Advisory only: nothing is written to Mill Board.

## Make the blank file
`python3 -I scripts/priorities_template.py PROJECTS.json > priorities.json`

`PROJECTS.json` is any JSON with `projects[].id` (the live bundle, or `fixtures/portfolio-v1.json`). Each project becomes one assessment with all ten factors `unknown`. Check it with `portfolio-cli priorities-report priorities.json`.

## What to judge, per project
Replace a factor's `{"state":"unknown",...}` with:

```json
{"state":"known","value":70,"provenance":{"kind":"owner_estimate","owner":"nano","recorded_at":"2026-12-16T00:00:00Z"}}
```

| Factor | Your answer |
|---|---|
| `strategic_value`, `reuse`, `maturity`, `duplication_reduction`, `owner_preference`, `evidence_confidence` | 0-100, higher is better |
| `technical_risk`, `opportunity_cost` | 0-100, higher is worse |
| `remaining_effort` | person-days |
| `dependencies` | count of unresolved prerequisites |

Leave a factor `unknown` when you do not know. It is left out of the score and listed as a gap, never counted as zero. The more you leave unknown, the lower the confidence shown.

## Also yours to set
- `config.weights`: how much each factor counts (0-100, 0 ignores it). The blank file uses 10 for all, a neutral placeholder.
- `config.effort_ceiling_days` (60) and `dependency_ceiling` (10): placeholders; effort or dependencies at or above these count as the worst.
- `graph.prerequisites`: `{"app": ["lib"]}` means app needs lib. `graph.resolved`: finished prerequisites.
- `scenarios`: `{"id":"archive-x","subject":"x","action":{"kind":"archive"},"overrides":[]}`; action is `resume`, `archive` or `{"kind":"consolidate","into":"y"}`.
- `stale_subjects`: projects whose evidence you distrust.

## Hosting
The file is read at page build from the sources manifest (`SOURCES_JSON`, `portfolio-workbench-sources-v1`): add one entry `{"id":"pri","label":"Priorities","kind":"priorities","path":"priorities.json"}` (path relative to the manifest) and place the file beside it. At most one. Subjects the registry grant cannot see are dropped before ranking.
