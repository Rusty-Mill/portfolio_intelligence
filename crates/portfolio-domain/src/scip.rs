//! Std-only reader for the parts of a SCIP index the code graph uses (#1743, D1127, D1205).
//!
//! A protobuf wire decoder, pure and without I/O (D7): it reads only the fields in
//! `docs/SCIP-READER-DESIGN.md` section 2, skips every other field, never recurses, and fails closed on
//! malformed bytes or anything over a cap. The index is untrusted evidence (D10); nothing is executed.
use std::collections::BTreeSet;

pub const MAX_INDEX_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_DOCUMENTS: usize = 5_000;
pub const MAX_OCCURRENCES: usize = 5_000_000;
pub const MAX_STRING: usize = 4_096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScipError {
    /// Truncated or malformed protobuf.
    Malformed(&'static str),
    /// A cap was exceeded.
    TooLarge(&'static str),
    /// A range that is negative, inverted or not 3 or 4 numbers.
    BadRange,
    /// An occurrence with no `range` (typed range fields are not read; see the design note).
    NoRange,
    /// A document path that is empty, absolute, leaves the repository or repeats.
    BadPath(String),
}

impl std::fmt::Display for ScipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(w) => write!(f, "not a valid SCIP index: {w}"),
            Self::TooLarge(w) => write!(f, "SCIP index over the cap: {w}"),
            Self::BadRange => f.write_str("SCIP index has an invalid range"),
            Self::NoRange => f.write_str("SCIP occurrence without a packed range is not supported"),
            Self::BadPath(p) => write!(f, "unsafe or repeated SCIP document path {p:?}"),
        }
    }
}
impl std::error::Error for ScipError {}

/// A zero-based position, ordered by line then column.
pub type Pos = (u32, u32);

/// A half-open range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Range {
    pub start: Pos,
    pub end: Pos,
}

impl Range {
    pub fn contains(&self, p: Pos) -> bool {
        self.start <= p && p < self.end
    }
}

pub const ROLE_DEFINITION: u32 = 0x1;
pub const ROLE_IMPORT: u32 = 0x2;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub symbol: String,
    pub roles: u32,
    pub range: Range,
    pub enclosing: Option<Range>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Document {
    /// Repository-relative path with `/` (backslashes are normalised).
    pub path: String,
    pub occurrences: Vec<Occurrence>,
    pub text: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Index {
    pub tool_name: String,
    pub tool_version: String,
    pub documents: Vec<Document>,
}

enum Val<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Other,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Result<u64, ScipError> {
        let mut out = 0u64;
        for shift in (0..70).step_by(7) {
            let b = *self
                .buf
                .get(self.pos)
                .ok_or(ScipError::Malformed("truncated varint"))?;
            self.pos += 1;
            if shift == 63 && b > 1 {
                return Err(ScipError::Malformed("varint overflow"));
            }
            out |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(out);
            }
        }
        Err(ScipError::Malformed("varint too long"))
    }

    fn take(&mut self, n: u64) -> Result<&'a [u8], ScipError> {
        let end = usize::try_from(n)
            .ok()
            .and_then(|n| self.pos.checked_add(n))
            .filter(|&e| e <= self.buf.len())
            .ok_or(ScipError::Malformed("length past the end"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    /// The next field number and value; `None` at the end. Unknown fields come back as `Other`.
    fn next(&mut self) -> Result<Option<(u32, Val<'a>)>, ScipError> {
        if self.pos == self.buf.len() {
            return Ok(None);
        }
        let tag = self.varint()?;
        let field = u32::try_from(tag >> 3).map_err(|_| ScipError::Malformed("field number"))?;
        let val = match tag & 7 {
            0 => Val::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Val::Other
            }
            2 => {
                let n = self.varint()?;
                Val::Bytes(self.take(n)?)
            }
            5 => {
                self.take(4)?;
                Val::Other
            }
            _ => return Err(ScipError::Malformed("unsupported wire type")),
        };
        Ok(Some((field, val)))
    }
}

fn text(b: &[u8], cap: usize) -> Result<String, ScipError> {
    if b.len() > cap {
        return Err(ScipError::TooLarge("string"));
    }
    String::from_utf8(b.to_vec()).map_err(|_| ScipError::Malformed("string is not UTF-8"))
}

/// Packed `int32` values; every one must be in `0..=i32::MAX`.
fn ints(b: &[u8]) -> Result<Vec<u32>, ScipError> {
    let mut r = Reader { buf: b, pos: 0 };
    let mut out = Vec::new();
    while r.pos < b.len() {
        out.push(
            i32::try_from(r.varint()?)
                .ok()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(ScipError::BadRange)?,
        );
        if out.len() > 4 {
            return Err(ScipError::BadRange);
        }
    }
    Ok(out)
}

fn range(v: &[u32]) -> Result<Range, ScipError> {
    let (start, end) = match *v {
        [l, c, e] => ((l, c), (l, e)),
        [l, c, el, e] => ((l, c), (el, e)),
        _ => return Err(ScipError::BadRange),
    };
    if end < start {
        return Err(ScipError::BadRange);
    }
    Ok(Range { start, end })
}

fn occurrence(b: &[u8]) -> Result<Occurrence, ScipError> {
    let mut r = Reader { buf: b, pos: 0 };
    let (mut symbol, mut roles, mut rng, mut enc) = (String::new(), 0, None, None);
    while let Some((f, v)) = r.next()? {
        match (f, v) {
            (1, Val::Bytes(x)) => rng = Some(range(&ints(x)?)?),
            (2, Val::Bytes(x)) => symbol = text(x, MAX_STRING)?,
            (3, Val::Varint(x)) => {
                roles = u32::try_from(x).map_err(|_| ScipError::Malformed("roles"))?
            }
            (7, Val::Bytes(x)) => enc = Some(range(&ints(x)?)?),
            _ => {}
        }
    }
    Ok(Occurrence {
        symbol,
        roles,
        range: rng.ok_or(ScipError::NoRange)?,
        enclosing: enc,
    })
}

/// A path as the index spells it, made `/`-separated. Empty, absolute, `.` or `..` segments are refused.
pub fn normalise_path(raw: &str) -> Result<String, ScipError> {
    let p = raw.replace('\\', "/");
    let bad = p.is_empty()
        || p.starts_with('/')
        || p.as_bytes().get(1) == Some(&b':')
        || p.split('/').any(|s| matches!(s, "" | "." | ".."));
    if bad {
        return Err(ScipError::BadPath(raw.into()));
    }
    Ok(p)
}

fn document(b: &[u8], total: &mut usize) -> Result<Document, ScipError> {
    let mut r = Reader { buf: b, pos: 0 };
    let mut d = Document::default();
    while let Some((f, v)) = r.next()? {
        match (f, v) {
            (1, Val::Bytes(x)) => d.path = normalise_path(&text(x, MAX_STRING)?)?,
            (2, Val::Bytes(x)) => {
                *total += 1;
                if *total > MAX_OCCURRENCES {
                    return Err(ScipError::TooLarge("occurrences"));
                }
                d.occurrences.push(occurrence(x)?);
            }
            (5, Val::Bytes(x)) => d.text = Some(text(x, MAX_INDEX_BYTES)?),
            _ => {}
        }
    }
    if d.path.is_empty() {
        return Err(ScipError::BadPath(String::new()));
    }
    Ok(d)
}

fn tool(b: &[u8]) -> Result<(String, String), ScipError> {
    let mut r = Reader { buf: b, pos: 0 };
    let (mut name, mut version) = (String::new(), String::new());
    while let Some((f, v)) = r.next()? {
        match (f, v) {
            (1, Val::Bytes(x)) => name = text(x, MAX_STRING)?,
            (2, Val::Bytes(x)) => version = text(x, MAX_STRING)?,
            _ => {}
        }
    }
    Ok((name, version))
}

fn metadata(b: &[u8]) -> Result<(String, String), ScipError> {
    let mut r = Reader { buf: b, pos: 0 };
    let mut out = (String::new(), String::new());
    while let Some((f, v)) = r.next()? {
        if let (2, Val::Bytes(x)) = (f, v) {
            out = tool(x)?;
        }
    }
    Ok(out)
}

/// Decode an index. Fails closed on malformed bytes, a cap, a bad range or a bad or repeated path.
pub fn decode(bytes: &[u8]) -> Result<Index, ScipError> {
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(ScipError::TooLarge("index bytes"));
    }
    let mut r = Reader { buf: bytes, pos: 0 };
    let (mut idx, mut seen, mut total) = (Index::default(), BTreeSet::new(), 0);
    while let Some((f, v)) = r.next()? {
        match (f, v) {
            (1, Val::Bytes(x)) => (idx.tool_name, idx.tool_version) = metadata(x)?,
            (2, Val::Bytes(x)) => {
                if idx.documents.len() == MAX_DOCUMENTS {
                    return Err(ScipError::TooLarge("documents"));
                }
                let d = document(x, &mut total)?;
                if !seen.insert(d.path.clone()) {
                    return Err(ScipError::BadPath(d.path));
                }
                idx.documents.push(d);
            }
            _ => {}
        }
    }
    Ok(idx)
}

/// Test and fixture helpers: build SCIP bytes by hand, no external tool.
pub mod wire {
    fn varint(mut n: u64, out: &mut Vec<u8>) {
        while n >= 0x80 {
            out.push((n as u8) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    pub fn bytes(field: u32, b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        varint(u64::from(field) << 3 | 2, &mut out);
        varint(b.len() as u64, &mut out);
        out.extend_from_slice(b);
        out
    }
    pub fn int(field: u32, n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        varint(u64::from(field) << 3, &mut out);
        varint(n, &mut out);
        out
    }
    pub fn packed(field: u32, v: &[u64]) -> Vec<u8> {
        let mut b = Vec::new();
        v.iter().for_each(|&n| varint(n, &mut b));
        bytes(field, &b)
    }
}

#[cfg(test)]
mod tests {
    use super::wire::*;
    use super::*;

    fn ints_of(v: &[u64]) -> Result<Vec<u32>, ScipError> {
        ints(&packed(1, v)[2..]) // strip the one-byte tag and one-byte length
    }
    fn occ(sym: &str, roles: u64, range: &[u64], enc: Option<&[u64]>) -> Vec<u8> {
        let mut o = [packed(1, range), bytes(2, sym.as_bytes()), int(3, roles)].concat();
        if let Some(e) = enc {
            o.extend(packed(7, e));
        }
        o
    }

    fn doc(path: &str, occs: &[Vec<u8>]) -> Vec<u8> {
        let mut d = bytes(1, path.as_bytes());
        occs.iter().for_each(|o| d.extend(bytes(2, o)));
        d
    }

    fn index(tool: &str, docs: &[Vec<u8>]) -> Vec<u8> {
        let meta = bytes(2, &[bytes(1, tool.as_bytes()), bytes(2, b"1.0")].concat());
        let mut i = bytes(1, &meta);
        docs.iter().for_each(|d| i.extend(bytes(2, d)));
        i
    }

    #[test]
    fn decodes_tool_documents_ranges_and_skips_unknown_fields() {
        let mut o = occ("s", 1, &[3, 4, 9], Some(&[3, 0, 6, 1]));
        o.extend(int(99, 7)); // unknown varint
        o.extend(bytes(98, b"zz")); // unknown bytes
        let mut d = doc("src\\a.rs", &[o]);
        d.extend(bytes(4, b"rust")); // language, unread
        let mut i = index("rust-analyzer", &[d]);
        i.extend(int(77, 1));
        let idx = decode(&i).unwrap();
        assert_eq!(
            (idx.tool_name.as_str(), idx.tool_version.as_str()),
            ("rust-analyzer", "1.0")
        );
        let d = &idx.documents[0];
        assert_eq!(d.path, "src/a.rs");
        let o = &d.occurrences[0];
        assert_eq!(
            o.range,
            Range {
                start: (3, 4),
                end: (3, 9)
            }
        );
        assert_eq!(
            o.enclosing,
            Some(Range {
                start: (3, 0),
                end: (6, 1)
            })
        );
        assert!(o.enclosing.unwrap().contains((4, 2)) && !o.enclosing.unwrap().contains((6, 1)));
        assert_eq!(o.roles, 1);
    }

    #[test]
    fn refuses_malformed_input() {
        let good = index("t", &[doc("a.rs", &[occ("s", 0, &[0, 0, 1], None)])]);
        assert!(decode(&good).is_ok());
        for n in [1, 5, good.len() - 1] {
            assert!(decode(&good[..n]).is_err(), "truncated at {n}");
        }
        assert!(matches!(decode(&[0x80; 11]), Err(ScipError::Malformed(_))));
        assert!(decode(&[0x0b]).is_err()); // group wire type
        let past = [bytes(2, b"x")[..2].to_vec(), vec![0xff]].concat();
        assert!(decode(&past).is_err());
        assert!(decode(&index("t", &[bytes(1, b"\xff\xfe")])).is_err()); // not UTF-8
    }

    #[test]
    fn refuses_bad_ranges() {
        let r = |range: &[u64]| decode(&index("t", &[doc("a.rs", &[occ("s", 0, range, None)])]));
        assert_eq!(r(&[2, 5, 3]), Err(ScipError::BadRange)); // end before start
        assert_eq!(r(&[2, 5, 1, 0]), Err(ScipError::BadRange));
        assert_eq!(r(&[1, 2]), Err(ScipError::BadRange));
        assert_eq!(ints_of(&[4_294_967_295, 0, 1]), Err(ScipError::BadRange));
        assert_eq!(ints_of(&[2_147_483_648]), Err(ScipError::BadRange));
        assert_eq!(ints_of(&[2_147_483_647]), Ok(vec![i32::MAX as u32]));
        assert_eq!(r(&[0, 0, 0, 0, 1]), Err(ScipError::BadRange));
        assert_eq!(
            r(&[u64::from(u32::MAX) + 1, 0, 1]),
            Err(ScipError::BadRange)
        );
        let none = [bytes(2, b"s"), int(3, 1)].concat();
        assert_eq!(
            decode(&index("t", &[doc("a.rs", &[none])])),
            Err(ScipError::NoRange)
        );
    }

    #[test]
    fn refuses_unsafe_and_repeated_paths() {
        for p in [
            "",
            "/a.rs",
            "../a.rs",
            "a/../b.rs",
            "C:\\a.rs",
            "a//b.rs",
            "./a.rs",
        ] {
            assert!(
                matches!(
                    decode(&index("t", &[doc(p, &[])])),
                    Err(ScipError::BadPath(_))
                ),
                "{p}"
            );
        }
        let twice = index(
            "t",
            &[doc("a.rs", &[]), doc("a\\.rs", &[]), doc("a.rs", &[])],
        );
        assert!(matches!(decode(&twice), Err(ScipError::BadPath(p)) if p == "a.rs"));
        let backslash_repeat = index("t", &[doc("src\\a.rs", &[]), doc("src/a.rs", &[])]);
        assert!(matches!(
            decode(&backslash_repeat),
            Err(ScipError::BadPath(_))
        ));
    }

    #[test]
    fn refuses_oversize_strings_and_counts() {
        let long = "x".repeat(MAX_STRING + 1);
        let o = occ(&long, 0, &[0, 0, 1], None);
        assert_eq!(
            decode(&index("t", &[doc("a.rs", &[o])])),
            Err(ScipError::TooLarge("string"))
        );
        let docs: Vec<Vec<u8>> = (0..=MAX_DOCUMENTS)
            .map(|i| doc(&format!("f{i}.rs"), &[]))
            .collect();
        assert_eq!(
            decode(&index("t", &docs)),
            Err(ScipError::TooLarge("documents"))
        );
    }
}
