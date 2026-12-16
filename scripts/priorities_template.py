"""Write a blank portfolio-priorities-input-v1 file for every project in a JSON file with `projects[].id`.

Usage: priorities_template.py PROJECTS_JSON > priorities.json
Every factor starts `unknown` ("unknown is never zero"), so the file is valid and ranks nothing until the
owner replaces an estimate. Weights and ceilings are neutral placeholders the owner must set.
"""
import json
import sys

FACTORS = ["strategic_value", "reuse", "maturity", "remaining_effort", "technical_risk",
           "dependencies", "duplication_reduction", "opportunity_cost", "owner_preference",
           "evidence_confidence"]
PENDING = {"state": "unknown", "reason": "awaiting owner judgement"}


def template(project_ids: list[str]) -> dict:
    return {
        "contract": "portfolio-priorities-input-v1",
        "assessments": [
            {"schema_version": 1, "subject": pid, "estimates": [[f, PENDING] for f in FACTORS]}
            for pid in sorted(set(project_ids))
        ],
        "config": {"schema_version": 1, "weights": [[f, 10] for f in FACTORS],
                   "effort_ceiling_days": 60, "dependency_ceiling": 10},
        "graph": {"prerequisites": {}, "resolved": []},
        "scenarios": [],
        "stale_subjects": [],
    }


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    with open(argv[1], encoding="utf-8") as f:
        ids = [p["id"] for p in json.load(f)["projects"]]
    json.dump(template(ids), sys.stdout, indent=1)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
