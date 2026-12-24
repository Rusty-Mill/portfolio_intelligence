//! Read-only citation of decision (D) and card numbers on proposals (#1718 slice 3, D176).
//! Authority stays elsewhere: remind-me owns decisions, Mill Board owns cards (DATA-OWNERSHIP §3.5).
//! A proposal is not changed and its id is untouched; an operator-supplied file says which numbers a
//! proposal id cites, and optional saved lookup exports say which numbers exist. Nothing here stores
//! decision text, and an unknown number is shown `unresolved`, never dropped or guessed.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Decision,
    Card,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Ref {
    pub kind: Kind,
    pub number: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Resolved,
    Unresolved,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Citation {
    #[serde(flatten)]
    pub reference: Ref,
    pub status: Status,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ProposalCitations {
    pub proposal_id: String,
    pub citations: Vec<Citation>,
}

/// The citation input or a lookup export is unreadable or malformed. Carries a reason, never content.
#[derive(Debug, PartialEq, Eq)]
pub struct CitationsInvalid(pub String);

/// Proposal id to the numbers it cites. `BTreeMap` keeps iteration order stable.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CitationMap(BTreeMap<String, BTreeSet<Ref>>);

/// Numbers known to exist, from saved exports. A kind with no export resolves nothing.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Lookup(BTreeSet<Ref>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MapFile {
    citations: BTreeMap<String, Vec<Ref>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LookupFile {
    #[serde(default)]
    decisions: Vec<u64>,
    #[serde(default)]
    cards: Vec<u64>,
}

fn invalid(what: &str, e: impl std::fmt::Display) -> CitationsInvalid {
    CitationsInvalid(format!("{what}: {e}"))
}

/// Parse `{"citations": {"<proposal id>": [{"kind": "decision"|"card", "number": N}]}}`. Number 0 is
/// refused; unknown members are refused rather than ignored.
pub fn parse_map(bytes: &[u8]) -> Result<CitationMap, CitationsInvalid> {
    let file: MapFile = serde_json::from_slice(bytes).map_err(|e| invalid("citations", e))?;
    let mut map = BTreeMap::new();
    for (id, refs) in file.citations {
        if refs.iter().any(|r| r.number == 0) {
            return Err(CitationsInvalid("citations: number 0".into()));
        }
        map.insert(id, refs.into_iter().collect());
    }
    Ok(CitationMap(map))
}

/// Parse `{"decisions": [N], "cards": [N]}`; either list may be absent. Several exports merge.
pub fn parse_lookup(exports: &[&[u8]]) -> Result<Lookup, CitationsInvalid> {
    let mut known = BTreeSet::new();
    for bytes in exports {
        let f: LookupFile = serde_json::from_slice(bytes).map_err(|e| invalid("lookup", e))?;
        known.extend(f.decisions.into_iter().map(|number| Ref {
            kind: Kind::Decision,
            number,
        }));
        known.extend(f.cards.into_iter().map(|number| Ref {
            kind: Kind::Card,
            number,
        }));
    }
    Ok(Lookup(known))
}

/// Citations for the visible proposals only, in the order given (D43: an id outside the grant leaves no
/// trace, so a citation for it is absent, not reported). A visible proposal that cites nothing is listed
/// with an empty list. Each citation is `resolved` only when the lookup holds that number.
pub fn resolve(map: &CitationMap, lookup: &Lookup, visible: &[&str]) -> Vec<ProposalCitations> {
    visible
        .iter()
        .map(|id| ProposalCitations {
            proposal_id: (*id).to_string(),
            citations: map
                .0
                .get(*id)
                .into_iter()
                .flatten()
                .map(|r| Citation {
                    reference: *r,
                    status: if lookup.0.contains(r) {
                        Status::Resolved
                    } else {
                        Status::Unresolved
                    },
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &[u8] = br#"{"citations": {
        "p1": [{"kind":"decision","number":143},{"kind":"card","number":1718},{"kind":"decision","number":143}],
        "hidden": [{"kind":"card","number":9}]}}"#;

    fn r(kind: Kind, number: u64) -> Ref {
        Ref { kind, number }
    }

    #[test]
    fn resolves_known_and_marks_the_rest_unresolved() {
        let lookup = parse_lookup(&[br#"{"decisions":[143]}"#, br#"{"cards":[]}"#]).unwrap();
        let out = resolve(&parse_map(MAP).unwrap(), &lookup, &["p1", "p2"]);
        let got: Vec<_> = out[0]
            .citations
            .iter()
            .map(|c| (c.reference, c.status))
            .collect();
        // Duplicates collapse, order is stable (decisions before cards), card has no export.
        assert_eq!(
            got,
            [
                (r(Kind::Decision, 143), Status::Resolved),
                (r(Kind::Card, 1718), Status::Unresolved)
            ]
        );
        assert_eq!(
            out[1],
            ProposalCitations {
                proposal_id: "p2".into(),
                citations: vec![]
            }
        );
    }

    #[test]
    fn hidden_proposals_leave_no_trace() {
        let out = resolve(&parse_map(MAP).unwrap(), &Lookup::default(), &["p1"]);
        assert!(!serde_json::to_string(&out).unwrap().contains("hidden"));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn no_lookup_means_every_ref_is_unresolved() {
        let out = resolve(&parse_map(MAP).unwrap(), &Lookup::default(), &["p1"]);
        assert!(out[0]
            .citations
            .iter()
            .all(|c| c.status == Status::Unresolved));
    }

    #[test]
    fn output_shape_is_stable_and_carries_no_text() {
        let lookup = parse_lookup(&[br#"{"cards":[1718]}"#]).unwrap();
        let out = resolve(&parse_map(MAP).unwrap(), &lookup, &["p1"]);
        assert_eq!(
            serde_json::to_string(&out).unwrap(),
            r#"[{"proposal_id":"p1","citations":[{"kind":"decision","number":143,"status":"unresolved"},{"kind":"card","number":1718,"status":"resolved"}]}]"#
        );
    }

    #[test]
    fn malformed_input_is_refused() {
        for bad in [
            &br#"{"citations":{"p":[{"kind":"decision","number":0}]}}"#[..],
            br#"{"citations":{"p":[{"kind":"issue","number":1}]}}"#,
            br#"{"citations":{"p":[{"kind":"card","number":1,"text":"x"}]}}"#,
            br#"{"citations":{},"extra":1}"#,
            b"not json",
        ] {
            assert!(parse_map(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        assert!(parse_lookup(&[br#"{"decisions":[-1]}"#]).is_err());
        assert!(parse_lookup(&[br#"{"decision":[1]}"#]).is_err());
    }
}
