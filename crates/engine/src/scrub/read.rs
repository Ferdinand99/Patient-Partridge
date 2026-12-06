//! Reading the file a scrub starts from: the bytes PDFium wrote for the document, with an update
//! appended when a metadata stream was mended (see `metadata::repair`).
//!
//! The reader takes the classic shape only: cross-reference tables, a chain of them through
//! `/Prev` (the newest entry of an object counts), and objects in the open. A cross-reference
//! stream, a hybrid file (`/XRefStm`), objects packed in streams, and anything that does not add up
//! (an offset that does not hold the object it names, a stream that does not end where its
//! `/Length` says, a reference whose generation is not the object's) is refused: the scrub is all
//! or nothing, and what it cannot read it cannot vouch for. An encrypted file is refused (V7).

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use partridge_pdftext::pdfobj::{self, Obj};

use super::ScrubError;
use crate::author::syntax::{skip_ws, token_end};

/// The most objects a file may have for the scrub.
pub const MAX_OBJECTS: u32 = 4_000_000;

/// The most cross-reference sections followed through `/Prev`.
const MAX_SECTIONS: usize = 256;

/// One object as it is in the file: its value (the dictionary of a stream) and the place of the
/// data of a stream.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub value: Obj,
    pub data: Option<Range<usize>>,
}

/// The file: where each object in use is, and the newest trailer.
pub struct Source<'a> {
    pub bytes: &'a [u8],
    /// Object number to (offset of `N G obj`, generation).
    offsets: BTreeMap<u32, (usize, u16)>,
    /// The newest trailer.
    pub trailer: Obj,
    /// The version of the header (`1.4`, `2.0`), or `1.7` when it is not one of the known ones.
    pub version: String,
    /// How many cross-reference sections the file has (one for a file of one revision).
    pub sections: usize,
}

fn unreadable(why: &'static str) -> ScrubError {
    ScrubError::Unreadable(why)
}

/// Digits at `i` (after white space): the value and the place after them.
fn number(bytes: &[u8], i: &mut usize) -> Option<u64> {
    *i = skip_ws(bytes, *i);
    let e = token_end(bytes, *i);
    if e == *i || e - *i > 19 || !bytes[*i..e].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n = std::str::from_utf8(&bytes[*i..e]).ok()?.parse().ok()?;
    *i = e;
    Some(n)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&at| &hay[at..at + needle.len()] == needle)
}

/// Reads the cross-reference tables and the trailer.
pub fn read(bytes: &[u8]) -> Result<Source<'_>, ScrubError> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(unreadable("the file does not start with a PDF header"));
    }
    let version = match bytes.get(5..8) {
        Some(
            v @ (b"1.0" | b"1.1" | b"1.2" | b"1.3" | b"1.4" | b"1.5" | b"1.6" | b"1.7" | b"2.0"),
        ) => String::from_utf8_lossy(v).into_owned(),
        _ => "1.7".to_owned(),
    };
    let tail_from = bytes.len().saturating_sub(4096);
    let at = rfind(&bytes[tail_from..], b"startxref")
        .map(|p| p + tail_from)
        .ok_or(unreadable("no startxref"))?;
    let mut i = at + 9;
    let mut next =
        Some(number(bytes, &mut i).ok_or(unreadable("startxref names no offset"))? as usize);
    let mut offsets: BTreeMap<u32, (usize, u16)> = BTreeMap::new();
    // Object numbers that a newer section already named (in use or free).
    let mut named: HashSet<u32> = HashSet::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut trailer: Option<Obj> = None;
    let mut sections = 0usize;
    while let Some(pos) = next.take() {
        sections += 1;
        if sections > MAX_SECTIONS || !seen.insert(pos) {
            return Err(unreadable("the cross-reference sections run in a circle"));
        }
        if pos >= bytes.len() || !bytes[pos..].starts_with(b"xref") {
            return Err(unreadable(
                "the cross references are not a table (a stream, or a wrong offset)",
            ));
        }
        let mut i = pos + 4;
        let mut in_section: Vec<(u32, Option<(usize, u16)>)> = Vec::new();
        loop {
            i = skip_ws(bytes, i);
            if bytes[i.min(bytes.len())..].starts_with(b"trailer") {
                i += 7;
                break;
            }
            let first =
                number(bytes, &mut i).ok_or(unreadable("a damaged cross-reference table"))?;
            let count =
                number(bytes, &mut i).ok_or(unreadable("a damaged cross-reference table"))?;
            if count > ((bytes.len() - i.min(bytes.len())) / 18) as u64
                || first.saturating_add(count) > u64::from(MAX_OBJECTS)
            {
                return Err(unreadable("a cross-reference table longer than the file"));
            }
            for k in 0..count {
                let offset = number(bytes, &mut i).ok_or(unreadable("a damaged entry"))?;
                let generation = number(bytes, &mut i).ok_or(unreadable("a damaged entry"))?;
                i = skip_ws(bytes, i);
                let flag = *bytes.get(i).ok_or(unreadable("a damaged entry"))?;
                i += 1;
                let num = (first + k) as u32;
                match flag {
                    b'n' => {
                        if offset as usize >= bytes.len() || generation > u64::from(u16::MAX) {
                            return Err(unreadable("an entry that points outside the file"));
                        }
                        in_section.push((num, Some((offset as usize, generation as u16))));
                    }
                    b'f' => in_section.push((num, None)),
                    _ => return Err(unreadable("a damaged entry")),
                }
            }
        }
        for (num, entry) in in_section {
            if named.insert(num) {
                if let Some(e) = entry {
                    // Object 0 is the head of the list of free objects, never an object.
                    if num != 0 {
                        offsets.insert(num, e);
                    }
                }
            }
        }
        let (t, _, lint) =
            pdfobj::parse_lint(bytes, i).ok_or(unreadable("a trailer that cannot be read"))?;
        if !t.is_dict() || !lint.bad_escapes.is_empty() {
            return Err(unreadable("a trailer that cannot be read"));
        }
        if t.get("Encrypt").is_some_and(|e| *e != Obj::Null) {
            return Err(ScrubError::Encrypted);
        }
        if t.get("XRefStm").is_some() {
            return Err(unreadable("a hybrid file (/XRefStm)"));
        }
        next = match t.get("Prev") {
            None => None,
            Some(Obj::Int(p)) if *p >= 0 => Some(*p as usize),
            Some(_) => return Err(unreadable("a /Prev that is not an offset")),
        };
        trailer.get_or_insert(t);
    }
    let trailer = trailer.ok_or(unreadable("no trailer"))?;
    Ok(Source {
        bytes,
        offsets,
        trailer,
        version,
        sections,
    })
}

impl Source<'_> {
    /// Whether the table names object `n` as in use.
    pub fn has(&self, n: u32) -> bool {
        self.offsets.contains_key(&n)
    }

    /// The numbers of the objects in use.
    pub fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.offsets.keys().copied()
    }

    /// Reads object `n`. `Ok(None)` for an object the table does not name (a reference to it is
    /// null); an error for one it names and that cannot be read.
    pub fn load(&self, n: u32) -> Result<Option<Loaded>, ScrubError> {
        self.load_inner(n, true)
    }

    /// [`Source::load`]; with `streams` false, a stream is an error (the object a `/Length` names
    /// is a number, never a stream, and is not followed further).
    fn load_inner(&self, n: u32, streams: bool) -> Result<Option<Loaded>, ScrubError> {
        let Some(&(offset, generation)) = self.offsets.get(&n) else {
            return Ok(None);
        };
        let b = self.bytes;
        let bad = || unreadable("an object is not where the table says");
        let mut i = offset;
        let mut num_at = i;
        let num = number(b, &mut num_at).ok_or_else(bad)?;
        i = num_at;
        let gen = number(b, &mut i).ok_or_else(bad)?;
        i = skip_ws(b, i);
        if num != u64::from(n) || gen != u64::from(generation) || !b[i..].starts_with(b"obj") {
            return Err(bad());
        }
        let (value, end, lint) =
            pdfobj::parse_lint(b, i + 3).ok_or(unreadable("an object cannot be read"))?;
        // A name with a `#` that is not two hex digits: readers take it in their own ways.
        if !lint.bad_escapes.is_empty() {
            return Err(unreadable("a name with a bad escape"));
        }
        // A reference whose generation is not the object's: PDFium ignores the generation, qpdf
        // and Poppler take it for null.
        for (r, g) in &lint.ref_gens {
            if self.offsets.get(r).map(|(_, og)| u64::from(*og)) != Some(*g) {
                return Err(unreadable(
                    "a reference to a generation the object does not have",
                ));
            }
        }
        let k = skip_ws(b, end);
        if !value.is_dict() || !b[k.min(b.len())..].starts_with(b"stream") {
            return Ok(Some(Loaded { value, data: None }));
        }
        if !streams {
            return Err(unreadable("a stream whose /Length is not a number"));
        }
        let start = match (b.get(k + 6), b.get(k + 7)) {
            (Some(b'\r'), Some(b'\n')) => k + 8,
            (Some(b'\n' | b'\r'), _) => k + 7,
            _ => {
                return Err(unreadable(
                    "a stream without an end of line after its keyword",
                ))
            }
        };
        let len = match value.get("Length") {
            Some(Obj::Int(l)) if *l >= 0 => *l as usize,
            Some(Obj::Ref(r)) => match self.load_inner(*r, false)? {
                Some(Loaded {
                    value: Obj::Int(l),
                    data: None,
                }) if l >= 0 => l as usize,
                _ => return Err(unreadable("a stream whose /Length is not a number")),
            },
            _ => return Err(unreadable("a stream whose /Length is not a number")),
        };
        let end = start
            .checked_add(len)
            .filter(|e| *e <= b.len())
            .ok_or(unreadable("a stream that runs past the end of the file"))?;
        let after = skip_ws(b, end);
        if !b[after..].starts_with(b"endstream") {
            return Err(unreadable(
                "a stream that does not end where its /Length says",
            ));
        }
        Ok(Some(Loaded {
            value,
            data: Some(start..end),
        }))
    }
}
