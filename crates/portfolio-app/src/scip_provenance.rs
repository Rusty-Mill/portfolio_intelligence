//! Fail-closed provenance check for an operator-supplied SCIP index (#1743, D1127, D1190).
//!
//! A SCIP index names neither a repository nor a commit, and its `tool_info` is self-reported. The
//! source bundle pins itself, not the index. So an index is trusted only through a record, written by the
//! operator who ran the indexer, that binds the exact index bytes to the exact bundle (design section 3a
//! of `docs/SCIP-READER-DESIGN.md`). This proves the three belong together, not that the indexer ran on
//! that checkout: the result is `Attested`, never "verified". With no record the index is `Unbound`,
//! only when the caller asks for that, and an unbound result is never fresh or complete.
use crate::code_graph::SourceBundle;
use portfolio_domain::scip::ScipIndex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PROVENANCE_CONTRACT: &str = "portfolio-scip-provenance-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRec {
    pub name: String,
    pub version: String,
}

/// Operator-written record binding one index to one source bundle.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceRecord {
    pub contract: String,
    pub repository_id: String,
    pub commit: String,
    pub index_sha256: String,
    pub bundle_digest: String,
    pub tool: ToolRec,
    pub produced_by: String,
    pub produced_at: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Provenance {
    /// All bindings matched. Still the operator's claim about how the index was produced.
    Attested,
    /// No record. Edges from this index are unverified: never fresh, never complete.
    Unbound,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProvenanceError {
    /// No record and the caller did not allow an unbound result.
    Missing,
    /// A binding did not match. Never downgraded to `Unbound`.
    Mismatch(&'static str),
    ToolNotAllowed {
        name: String,
        version: String,
    },
}

impl std::fmt::Display for ProvenanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(
                f,
                "no provenance record; pass the record or allow an unbound result"
            ),
            Self::Mismatch(what) => write!(f, "provenance record does not match: {what}"),
            Self::ToolNotAllowed { name, version } => {
                write!(f, "indexer {name} {version} is not on the allow-list")
            }
        }
    }
}
impl std::error::Error for ProvenanceError {}

fn hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// SHA-256 of the index file bytes, as the record must state it.
pub fn index_sha256(index_bytes: &[u8]) -> String {
    hex(index_bytes)
}

/// Identity of the whole bundle: repository, commit and every `(path, sha256(text))` in path order, so a
/// change to any file changes it and equal text in one file proves nothing about the rest.
pub fn bundle_digest(b: &SourceBundle) -> String {
    let mut files: Vec<(&str, String)> = b
        .files
        .iter()
        .map(|f| (f.path.as_str(), hex(f.text.as_bytes())))
        .collect();
    files.sort();
    hex(&serde_json::to_vec(&(&b.repository_id, &b.commit, files)).unwrap_or_default())
}

/// Check an index against its record and bundle. `allowed` lists `(name, version)` indexers the owner
/// accepts; the check is by exact name and version, never by the index's own claim alone.
pub fn check(
    record: Option<&ProvenanceRecord>,
    index_bytes: &[u8],
    index: &ScipIndex,
    bundle: &SourceBundle,
    allowed: &[(&str, &str)],
    allow_unbound: bool,
) -> Result<Provenance, ProvenanceError> {
    let Some(r) = record else {
        return if allow_unbound {
            Ok(Provenance::Unbound)
        } else {
            Err(ProvenanceError::Missing)
        };
    };
    let mismatch = ProvenanceError::Mismatch;
    if r.contract != PROVENANCE_CONTRACT {
        return Err(mismatch("contract"));
    }
    if r.repository_id != bundle.repository_id {
        return Err(mismatch("repository_id"));
    }
    if r.commit != bundle.commit {
        return Err(mismatch("commit"));
    }
    if r.index_sha256 != index_sha256(index_bytes) {
        return Err(mismatch("index_sha256"));
    }
    if r.bundle_digest != bundle_digest(bundle) {
        return Err(mismatch("bundle_digest"));
    }
    if (r.tool.name.as_str(), r.tool.version.as_str())
        != (index.tool_name.as_str(), index.tool_version.as_str())
    {
        return Err(mismatch("tool differs from the index's own tool_info"));
    }
    if !allowed
        .iter()
        .any(|(n, v)| (*n, *v) == (r.tool.name.as_str(), r.tool.version.as_str()))
    {
        return Err(ProvenanceError::ToolNotAllowed {
            name: r.tool.name.clone(),
            version: r.tool.version.clone(),
        });
    }
    Ok(Provenance::Attested)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_graph::{SourceFile, BUNDLE_CONTRACT};

    const ALLOWED: &[(&str, &str)] = &[("rust-analyzer", "1.99.1")];

    /// Two commits with identical paths; `a.rs` is identical, `b.rs` differs.
    fn bundle(commit: &str, b_text: &str) -> SourceBundle {
        let file = |path: &str, text: &str| SourceFile {
            path: path.into(),
            text: text.into(),
        };
        SourceBundle {
            contract: BUNDLE_CONTRACT.into(),
            repository_id: "42".into(),
            commit: commit.into(),
            files: vec![file("a.rs", "fn a() {}"), file("b.rs", b_text)],
            skipped: vec![],
        }
    }
    fn index() -> ScipIndex {
        ScipIndex {
            tool_name: "rust-analyzer".into(),
            tool_version: "1.99.1".into(),
            documents: vec![],
        }
    }
    const I1: &[u8] = b"index bytes built for commit one";
    fn record(b: &SourceBundle, index_bytes: &[u8]) -> ProvenanceRecord {
        ProvenanceRecord {
            contract: PROVENANCE_CONTRACT.into(),
            repository_id: b.repository_id.clone(),
            commit: b.commit.clone(),
            index_sha256: index_sha256(index_bytes),
            bundle_digest: bundle_digest(b),
            tool: ToolRec {
                name: "rust-analyzer".into(),
                version: "1.99.1".into(),
            },
            produced_by: "operator".into(),
            produced_at: "2026-12-22T00:00:00Z".into(),
        }
    }
    fn run(
        r: Option<&ProvenanceRecord>,
        b: &SourceBundle,
        bytes: &[u8],
        unbound: bool,
    ) -> Result<Provenance, ProvenanceError> {
        check(r, bytes, &index(), b, ALLOWED, unbound)
    }

    #[test]
    fn case1_matching_record_is_attested() {
        let b1 = bundle("c1", "fn b() {}");
        assert_eq!(
            run(Some(&record(&b1, I1)), &b1, I1, false),
            Ok(Provenance::Attested)
        );
    }

    #[test]
    fn case2_older_index_with_same_paths_is_refused_for_the_other_commit() {
        let (b1, b2) = (bundle("c1", "fn b() {}"), bundle("c2", "fn b() { a(); }"));
        let r1 = record(&b1, I1);
        assert_eq!(
            run(Some(&r1), &b2, I1, false),
            Err(ProvenanceError::Mismatch("commit"))
        );
        // Even a record that claims the new commit but keeps the old digest is refused by content.
        let mut lying = r1;
        lying.commit = "c2".into();
        assert_eq!(
            run(Some(&lying), &b2, I1, false),
            Err(ProvenanceError::Mismatch("bundle_digest"))
        );
    }

    #[test]
    fn identical_text_in_one_file_is_not_a_binding() {
        // Same commit label and same a.rs; only b.rs differs.
        let (b1, b1x) = (bundle("c1", "fn b() {}"), bundle("c1", "fn other() {}"));
        assert_eq!(
            run(Some(&record(&b1, I1)), &b1x, I1, false),
            Err(ProvenanceError::Mismatch("bundle_digest"))
        );
    }

    #[test]
    fn case3_a_matching_forged_record_passes_as_attested_only() {
        // Documented residual: the record is the operator's claim. The label says attested, nothing more.
        let b2 = bundle("c2", "fn b() { a(); }");
        assert_eq!(
            run(Some(&record(&b2, I1)), &b2, I1, false),
            Ok(Provenance::Attested)
        );
    }

    #[test]
    fn case4_swapped_or_edited_index_is_refused() {
        let b1 = bundle("c1", "fn b() {}");
        assert_eq!(
            run(Some(&record(&b1, I1)), &b1, b"another index", false),
            Err(ProvenanceError::Mismatch("index_sha256"))
        );
    }

    #[test]
    fn case5_no_record_refuses_unless_unbound_is_allowed() {
        let b1 = bundle("c1", "fn b() {}");
        assert_eq!(run(None, &b1, I1, false), Err(ProvenanceError::Missing));
        assert_eq!(run(None, &b1, I1, true), Ok(Provenance::Unbound));
    }

    #[test]
    fn a_bad_record_is_never_downgraded_to_unbound() {
        let b1 = bundle("c1", "fn b() {}");
        let mut r = record(&b1, I1);
        r.index_sha256 = "0".repeat(64);
        assert_eq!(
            run(Some(&r), &b1, I1, true),
            Err(ProvenanceError::Mismatch("index_sha256"))
        );
    }

    #[test]
    fn case6_other_commit_or_repository_or_contract_is_refused() {
        let b1 = bundle("c1", "fn b() {}");
        for (field, edit) in [
            (
                "commit",
                (|r: &mut ProvenanceRecord| r.commit = "c9".into()) as fn(&mut ProvenanceRecord),
            ),
            ("repository_id", |r| r.repository_id = "43".into()),
            ("contract", |r| {
                r.contract = "portfolio-scip-provenance-v0".into()
            }),
        ] {
            let mut r = record(&b1, I1);
            edit(&mut r);
            assert_eq!(
                run(Some(&r), &b1, I1, false),
                Err(ProvenanceError::Mismatch(field))
            );
        }
    }

    #[test]
    fn tool_must_match_the_index_and_the_allow_list() {
        let b1 = bundle("c1", "fn b() {}");
        let mut r = record(&b1, I1);
        r.tool.version = "1.93.0".into();
        assert!(matches!(
            run(Some(&r), &b1, I1, false),
            Err(ProvenanceError::Mismatch(_))
        ));
        let other = ScipIndex {
            tool_version: "1.93.0".into(),
            ..index()
        };
        let err = check(Some(&r), I1, &other, &b1, ALLOWED, false);
        assert_eq!(
            err,
            Err(ProvenanceError::ToolNotAllowed {
                name: "rust-analyzer".into(),
                version: "1.93.0".into()
            })
        );
    }

    #[test]
    fn bundle_digest_ignores_file_order_and_sees_every_file() {
        let b = bundle("c1", "fn b() {}");
        let mut rev = b.clone();
        rev.files.reverse();
        assert_eq!(bundle_digest(&b), bundle_digest(&rev));
        let mut extra = b.clone();
        extra.files.push(SourceFile {
            path: "c.rs".into(),
            text: String::new(),
        });
        assert_ne!(bundle_digest(&b), bundle_digest(&extra));
    }

    #[test]
    fn record_rejects_unknown_fields() {
        let b1 = bundle("c1", "fn b() {}");
        let mut v = serde_json::to_value(record(&b1, I1)).unwrap();
        v["extra"] = 1.into();
        assert!(serde_json::from_value::<ProvenanceRecord>(v).is_err());
    }
}
