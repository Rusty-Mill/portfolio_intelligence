//! Std-only decoder for the part of a SCIP index (protobuf) the code graph reads (#1743, D1127, D1190).
//!
//! The index is untrusted evidence produced outside PI (D11): this module only parses bytes, bounded and
//! fail closed, and never executes or trusts anything in it. Unknown fields are skipped, as protobuf
//! intends. Wire facts come from `scip.proto`; field numbers used: Index 1 metadata, 2 documents;
//! Metadata 2 tool_info{1 name, 2 version}; Document 1 relative_path, 2 occurrences, 5 text;
//! Occurrence 1 range (packed), 2 symbol, 3 symbol_roles, 7 enclosing_range (packed), 8 and 9 typed ranges.
//! Typed ranges are refused, not guessed: the spike index carries packed ranges only.
use std::collections::BTreeSet;
use std::fmt;

/// Bounds that make hostile or runaway input fail closed instead of exhausting memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_documents: usize,
    pub max_occurrences: usize,
    pub max_string: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 << 20,
            max_documents: 5_000,
            max_occurrences: 5_000_000,
            max_string: 4_096,
        }
    }
}

/// A half-open 0-based range, as in SCIP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Range {
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub symbol: String,
    /// The Definition role bit. Other roles are not read: the spike index sets no other.
    pub definition: bool,
    pub range: Range,
    pub enclosing: Option<Range>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Document {
    /// Repository-relative path with `/` separators (backslashes normalised).
    pub path: String,
    /// True when the producer embedded source text. Text is never needed, and its absence is normal.
    pub has_text: bool,
    pub occurrences: Vec<Occurrence>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScipIndex {
    /// Self-reported by the producer: a label to record, never evidence of provenance.
    pub tool_name: String,
    pub tool_version: String,
    pub documents: Vec<Document>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScipError {
    TooLarge,
    Truncated,
    BadVarint,
    BadWireType,
    StringTooLong,
    NotUtf8,
    TooManyDocuments,
    TooManyOccurrences,
    BadRange,
    UnsupportedRange,
    MissingMetadata,
    DuplicateMetadata,
    BadPath(String),
    DuplicatePath(String),
}

impl fmt::Display for ScipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "index over the size bound"),
            Self::Truncated => write!(f, "index is truncated"),
            Self::BadVarint => write!(f, "malformed varint"),
            Self::BadWireType => write!(f, "unsupported protobuf wire type"),
            Self::StringTooLong => write!(f, "a string is over the length bound"),
            Self::NotUtf8 => write!(f, "a string is not UTF-8"),
            Self::TooManyDocuments => write!(f, "too many documents"),
            Self::TooManyOccurrences => write!(f, "too many occurrences"),
            Self::BadRange => write!(f, "malformed or inverted range"),
            Self::UnsupportedRange => write!(f, "typed range encoding is not supported"),
            Self::MissingMetadata => write!(f, "index has no tool metadata"),
            Self::DuplicateMetadata => write!(f, "index repeats its metadata"),
            Self::BadPath(p) => write!(f, "unsafe document path {p:?}"),
            Self::DuplicatePath(p) => write!(f, "document path repeated: {p:?}"),
        }
    }
}
impl std::error::Error for ScipError {}

type Res<T> = Result<T, ScipError>;

enum Val<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    /// Fixed-width values: skipped, no field read here uses them.
    Fixed,
}

fn varint(b: &[u8], i: &mut usize) -> Res<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*i).ok_or(ScipError::Truncated)?;
        *i += 1;
        if shift == 63 && byte > 1 {
            return Err(ScipError::BadVarint);
        }
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(ScipError::BadVarint)
}

fn take<'a>(b: &'a [u8], i: &mut usize, n: usize) -> Res<&'a [u8]> {
    let end = i
        .checked_add(n)
        .filter(|e| *e <= b.len())
        .ok_or(ScipError::Truncated)?;
    let s = &b[*i..end];
    *i = end;
    Ok(s)
}

/// Visit every field of one message, in order. Groups and unknown wire types are refused.
fn fields<'a>(buf: &'a [u8], mut visit: impl FnMut(u32, Val<'a>) -> Res<()>) -> Res<()> {
    let mut i = 0;
    while i < buf.len() {
        let tag = varint(buf, &mut i)?;
        let field = u32::try_from(tag >> 3).map_err(|_| ScipError::BadVarint)?;
        let val = match tag & 7 {
            0 => Val::Varint(varint(buf, &mut i)?),
            1 => {
                take(buf, &mut i, 8)?;
                Val::Fixed
            }
            2 => {
                let n = usize::try_from(varint(buf, &mut i)?).map_err(|_| ScipError::Truncated)?;
                Val::Bytes(take(buf, &mut i, n)?)
            }
            5 => {
                take(buf, &mut i, 4)?;
                Val::Fixed
            }
            _ => return Err(ScipError::BadWireType),
        };
        visit(field, val)?;
    }
    Ok(())
}

fn string(b: &[u8], lim: &Limits) -> Res<String> {
    if b.len() > lim.max_string {
        return Err(ScipError::StringTooLong);
    }
    std::str::from_utf8(b)
        .map(str::to_owned)
        .map_err(|_| ScipError::NotUtf8)
}

/// The values of a packed (or repeated, unpacked) `int32` field, each a non-negative `u32`.
fn push_ints(v: Val<'_>, out: &mut Vec<u32>) -> Res<()> {
    let mut one = |n: u64| -> Res<()> {
        let n = u32::try_from(n)
            .ok()
            .filter(|n| *n <= i32::MAX as u32)
            .ok_or(ScipError::BadRange)?;
        if out.len() >= 4 {
            return Err(ScipError::BadRange);
        }
        out.push(n);
        Ok(())
    };
    match v {
        Val::Varint(n) => one(n),
        Val::Bytes(b) => {
            let mut i = 0;
            while i < b.len() {
                one(varint(b, &mut i)?)?;
            }
            Ok(())
        }
        Val::Fixed => Err(ScipError::BadWireType),
    }
}

fn range(v: &[u32]) -> Res<Range> {
    let r = match *v {
        [l, s, e] => Range {
            start_line: l,
            start_col: s,
            end_line: l,
            end_col: e,
        },
        [sl, sc, el, ec] => Range {
            start_line: sl,
            start_col: sc,
            end_line: el,
            end_col: ec,
        },
        _ => return Err(ScipError::BadRange),
    };
    if (r.start_line, r.start_col) > (r.end_line, r.end_col) {
        return Err(ScipError::BadRange);
    }
    Ok(r)
}

fn occurrence(b: &[u8], lim: &Limits) -> Res<Occurrence> {
    let (mut symbol, mut roles, mut typed) = (None, 0u64, false);
    let (mut r, mut enc) = (Vec::new(), Vec::new());
    fields(b, |n, v| match (n, v) {
        (1, v) => push_ints(v, &mut r),
        (2, Val::Bytes(s)) => {
            symbol = Some(string(s, lim)?);
            Ok(())
        }
        (3, Val::Varint(n)) => {
            roles = n;
            Ok(())
        }
        (7, v) => push_ints(v, &mut enc),
        // Typed ranges would have to be proven equal to the packed ones, which this reader cannot do.
        (8 | 9, _) => {
            typed = true;
            Ok(())
        }
        (2 | 3, _) => Err(ScipError::BadWireType),
        _ => Ok(()),
    })?;
    if typed {
        return Err(ScipError::UnsupportedRange);
    }
    Ok(Occurrence {
        symbol: symbol.unwrap_or_default(),
        definition: roles & 1 == 1,
        range: range(&r)?,
        enclosing: if enc.is_empty() {
            None
        } else {
            Some(range(&enc)?)
        },
    })
}

/// Repository-relative, `/`-separated, no traversal. Applied after normalising backslashes.
fn path(raw: &str) -> Res<String> {
    let p = raw.replace('\\', "/");
    let drive = p.as_bytes().get(1) == Some(&b':');
    let bad = p.is_empty()
        || p.starts_with('/')
        || drive
        || p.contains('\0')
        || p.split('/').any(|c| c == "..");
    if bad {
        return Err(ScipError::BadPath(raw.to_owned()));
    }
    Ok(p)
}

fn document(b: &[u8], lim: &Limits, total: &mut usize) -> Res<Document> {
    let (mut p, mut has_text, mut occs) = (None, false, Vec::new());
    fields(b, |n, v| match (n, v) {
        (1, Val::Bytes(s)) => {
            p = Some(string(s, lim)?);
            Ok(())
        }
        (2, Val::Bytes(o)) => {
            *total += 1;
            if *total > lim.max_occurrences {
                return Err(ScipError::TooManyOccurrences);
            }
            occs.push(occurrence(o, lim)?);
            Ok(())
        }
        (5, Val::Bytes(t)) => {
            has_text = !t.is_empty();
            Ok(())
        }
        (1 | 2 | 5, _) => Err(ScipError::BadWireType),
        _ => Ok(()),
    })?;
    Ok(Document {
        path: path(&p.unwrap_or_default())?,
        has_text,
        occurrences: occs,
    })
}

fn tool(b: &[u8], lim: &Limits) -> Res<(String, String)> {
    let (mut name, mut version) = (String::new(), String::new());
    fields(b, |n, v| match (n, v) {
        (2, Val::Bytes(info)) => fields(info, |n, v| match (n, v) {
            (1, Val::Bytes(s)) => {
                name = string(s, lim)?;
                Ok(())
            }
            (2, Val::Bytes(s)) => {
                version = string(s, lim)?;
                Ok(())
            }
            _ => Ok(()),
        }),
        _ => Ok(()),
    })?;
    Ok((name, version))
}

/// Decode an index. Fails closed on any malformed, oversized or unsafe input; nothing is partial.
pub fn decode(bytes: &[u8], lim: &Limits) -> Res<ScipIndex> {
    if bytes.len() > lim.max_bytes {
        return Err(ScipError::TooLarge);
    }
    let (mut meta, mut docs, mut total) = (None, Vec::new(), 0usize);
    let mut seen = BTreeSet::new();
    fields(bytes, |n, v| match (n, v) {
        (1, Val::Bytes(m)) => {
            if meta.is_some() {
                return Err(ScipError::DuplicateMetadata);
            }
            meta = Some(tool(m, lim)?);
            Ok(())
        }
        (2, Val::Bytes(d)) => {
            if docs.len() >= lim.max_documents {
                return Err(ScipError::TooManyDocuments);
            }
            let d = document(d, lim, &mut total)?;
            if !seen.insert(d.path.clone()) {
                return Err(ScipError::DuplicatePath(d.path));
            }
            docs.push(d);
            Ok(())
        }
        (1 | 2, _) => Err(ScipError::BadWireType),
        _ => Ok(()),
    })?;
    let (tool_name, tool_version) = meta.ok_or(ScipError::MissingMetadata)?;
    Ok(ScipIndex {
        tool_name,
        tool_version,
        documents: docs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(mut v: u64) -> Vec<u8> {
        let mut o = Vec::new();
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                o.push(b);
                return o;
            }
            o.push(b | 0x80);
        }
    }
    fn len(field: u32, body: &[u8]) -> Vec<u8> {
        let mut o = var(u64::from(field) << 3 | 2);
        o.extend(var(body.len() as u64));
        o.extend_from_slice(body);
        o
    }
    fn num(field: u32, n: u64) -> Vec<u8> {
        let mut o = var(u64::from(field) << 3);
        o.extend(var(n));
        o
    }
    fn packed(field: u32, v: &[u64]) -> Vec<u8> {
        len(field, &v.iter().flat_map(|n| var(*n)).collect::<Vec<_>>())
    }
    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }
    fn meta(name: &str, version: &str) -> Vec<u8> {
        len(
            1,
            &len(
                2,
                &cat(&[len(1, name.as_bytes()), len(2, version.as_bytes())]),
            ),
        )
    }
    fn occ(symbol: &str, roles: u64, range: &[u64], enclosing: Option<&[u64]>) -> Vec<u8> {
        let mut p = vec![packed(1, range), len(2, symbol.as_bytes())];
        if roles != 0 {
            p.push(num(3, roles));
        }
        if let Some(e) = enclosing {
            p.push(packed(7, e));
        }
        cat(&p)
    }
    fn doc(path: &str, occs: &[Vec<u8>]) -> Vec<u8> {
        let mut p = vec![len(1, path.as_bytes())];
        p.extend(occs.iter().map(|o| len(2, o)));
        len(2, &cat(&p))
    }

    fn sample() -> Vec<u8> {
        cat(&[
            meta("rust-analyzer", "1.99.1"),
            doc(
                "src\\a.rs",
                &[
                    occ("s a().", 1, &[3, 4, 5], Some(&[3, 0, 6, 1])),
                    occ("s b().", 0, &[9, 2, 3], None),
                ],
            ),
            doc("src/b.rs", &[occ("s b().", 1, &[1, 0, 2, 4], None)]),
        ])
    }

    #[test]
    fn decodes_tool_documents_ranges_and_roles() {
        let i = decode(&sample(), &Limits::default()).unwrap();
        assert_eq!(
            (i.tool_name.as_str(), i.tool_version.as_str()),
            ("rust-analyzer", "1.99.1")
        );
        assert_eq!(i.documents.len(), 2);
        assert_eq!(
            i.documents[0].path, "src/a.rs",
            "backslashes are normalised"
        );
        let a = &i.documents[0].occurrences;
        assert!(a[0].definition && !a[1].definition);
        assert_eq!(
            a[0].range,
            Range {
                start_line: 3,
                start_col: 4,
                end_line: 3,
                end_col: 5
            }
        );
        assert_eq!(
            a[0].enclosing,
            Some(Range {
                start_line: 3,
                start_col: 0,
                end_line: 6,
                end_col: 1
            })
        );
        assert_eq!(a[1].enclosing, None);
        assert_eq!(
            i.documents[1].occurrences[0].range.end_line, 2,
            "four element range is multi-line"
        );
        assert!(!i.documents[0].has_text);
    }

    #[test]
    fn unknown_fields_are_skipped_and_text_is_noted() {
        let mut d = len(1, b"x.rs");
        d.extend(len(5, b"fn x() {}"));
        d.extend(num(99, 7));
        let mut b = meta("t", "1");
        b.extend(len(77, b"ignored"));
        b.extend(len(2, &d));
        let i = decode(&b, &Limits::default()).unwrap();
        assert!(i.documents[0].has_text);
    }

    #[test]
    fn refuses_truncation_bad_varints_and_lengths_past_the_end() {
        let s = sample();
        assert_eq!(
            decode(&s[..s.len() - 1], &Limits::default()),
            Err(ScipError::Truncated)
        );
        assert_eq!(
            decode(&[0x0a, 0xff], &Limits::default()),
            Err(ScipError::Truncated)
        );
        let over = [
            0x08, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
        ];
        assert_eq!(decode(&over, &Limits::default()), Err(ScipError::BadVarint));
        assert_eq!(
            decode(&[0x0a, 0x09, 0x00], &Limits::default()),
            Err(ScipError::Truncated)
        );
        assert_eq!(
            decode(&[0x0b], &Limits::default()),
            Err(ScipError::BadWireType),
            "group start"
        );
    }

    #[test]
    fn enforces_bounds() {
        let lim = Limits {
            max_bytes: 10,
            ..Limits::default()
        };
        assert_eq!(decode(&sample(), &lim), Err(ScipError::TooLarge));
        let lim = Limits {
            max_documents: 1,
            ..Limits::default()
        };
        assert_eq!(decode(&sample(), &lim), Err(ScipError::TooManyDocuments));
        let lim = Limits {
            max_occurrences: 2,
            ..Limits::default()
        };
        assert_eq!(decode(&sample(), &lim), Err(ScipError::TooManyOccurrences));
        let lim = Limits {
            max_string: 5,
            ..Limits::default()
        };
        assert_eq!(decode(&sample(), &lim), Err(ScipError::StringTooLong));
    }

    #[test]
    fn refuses_unsafe_or_repeated_paths_and_missing_or_repeated_metadata() {
        for bad in [
            "",
            "/abs.rs",
            "C:\\x.rs",
            "a/../b.rs",
            "..\\b.rs",
            "a\0b.rs",
        ] {
            let b = cat(&[meta("t", "1"), doc(bad, &[])]);
            assert!(
                matches!(decode(&b, &Limits::default()), Err(ScipError::BadPath(_))),
                "{bad:?}"
            );
        }
        let dup = cat(&[meta("t", "1"), doc("src\\a.rs", &[]), doc("src/a.rs", &[])]);
        assert_eq!(
            decode(&dup, &Limits::default()),
            Err(ScipError::DuplicatePath("src/a.rs".into()))
        );
        assert_eq!(
            decode(&doc("a.rs", &[]), &Limits::default()),
            Err(ScipError::MissingMetadata)
        );
        assert_eq!(
            decode(&cat(&[meta("t", "1"), meta("t", "1")]), &Limits::default()),
            Err(ScipError::DuplicateMetadata)
        );
    }

    #[test]
    fn refuses_inverted_negative_missing_and_typed_ranges() {
        let wrap = |o: Vec<u8>| cat(&[meta("t", "1"), doc("a.rs", &[o])]);
        let lim = Limits::default();
        assert_eq!(
            decode(&wrap(occ("s", 1, &[5, 9, 3], None)), &lim),
            Err(ScipError::BadRange)
        );
        assert_eq!(
            decode(&wrap(occ("s", 1, &[5, 1, 4, 0], None)), &lim),
            Err(ScipError::BadRange)
        );
        assert_eq!(
            decode(&wrap(occ("s", 1, &[1, 2], None)), &lim),
            Err(ScipError::BadRange)
        );
        assert_eq!(
            decode(&wrap(occ("s", 1, &[u64::MAX, 2, 3], None)), &lim),
            Err(ScipError::BadRange)
        );
        assert_eq!(
            decode(&wrap(len(2, b"s")), &lim),
            Err(ScipError::BadRange),
            "no range at all"
        );
        let typed = cat(&[len(2, b"s"), len(8, &[0, 1, 2])]);
        assert_eq!(decode(&wrap(typed), &lim), Err(ScipError::UnsupportedRange));
        let both = cat(&[occ("s", 1, &[1, 2, 3], None), len(9, &[0])]);
        assert_eq!(decode(&wrap(both), &lim), Err(ScipError::UnsupportedRange));
    }

    #[test]
    fn accepts_unpacked_repeated_ranges() {
        let o = cat(&[num(1, 4), num(1, 1), num(1, 2), len(2, b"s"), num(3, 1)]);
        let b = cat(&[meta("t", "1"), doc("a.rs", &[o])]);
        let i = decode(&b, &Limits::default()).unwrap();
        assert_eq!(i.documents[0].occurrences[0].range.start_line, 4);
    }
}
