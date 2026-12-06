//! The bytes of a file: the needles in every encoding a PDF writes text in, the search for them in
//! raw bytes, a reader of PDF objects on the tokenizer of the `metadata` module, the carving of
//! every object and stream out of the bytes (also those that no cross-reference entry names), and
//! the decoders of the stream filters (Flate, ASCIIHex, ASCII85, LZW, RunLength, and the PNG and
//! TIFF predictors). A filter that is not one of these is "could not check"; the image filters DCT
//! leaves the stored bytes as they are, because they hold no text, only pictures.
//!
//! Every copy of a needle made here is held in a [`Secret`] or a [`SecretText`], which overwrite
//! their bytes when they are dropped.

use std::collections::BTreeSet;

use partridge_protocol::{wipe_bytes, CheckSpec, NeedleKind, Unchecked};

use crate::metadata::{is_delimiter, is_space, name, skip_space, token};
use partridge_pdftext::fold::{bare_match, split_over, strip_norm, Segment};

/// Bytes that are overwritten with zeros when they are dropped.
pub(crate) struct Secret(pub Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        wipe_bytes(&mut self.0);
    }
}

/// Text that is overwritten with zeros when it is dropped.
pub(crate) struct SecretText(pub String);

impl Drop for SecretText {
    fn drop(&mut self) {
        // SAFETY: zeros are valid UTF-8, and the string is dropped right after.
        wipe_bytes(unsafe { self.0.as_bytes_mut() });
    }
}

/// Characters that are overwritten with zeros when they are dropped.
pub(crate) struct SecretChars(pub Vec<char>);

impl Drop for SecretChars {
    fn drop(&mut self) {
        partridge_pdftext::fold::wipe_chars(std::mem::take(&mut self.0));
    }
}

/// A text needle, ready to be looked for.
pub(crate) struct TextNeedle {
    pub kind: NeedleKind,
    /// The bytes of the text in each encoding a PDF may store it in.
    pub forms: Vec<Secret>,
    /// The text in the folded form of [`fold`]; never empty (such a needle refuses the spec).
    pub folded: SecretText,
    /// The same, as characters (for the search with gaps), made once.
    pub folded_chars: SecretChars,
    /// Where a line or a column break may cut the folded needle (see
    /// `partridge_pdftext::fold::cuts`): after each of its words, and anywhere inside a word with
    /// a digit or a punctuation mark.
    pub cuts: Vec<usize>,
    /// The folded needle with its diacritics taken out (`partridge_pdftext::fold::bare`): compared
    /// with text read through fonts that has an accent drawn as a glyph of its own in it (see
    /// [`Needles::find_read`]). Empty when nothing is left of it.
    pub bare_chars: SecretChars,
}

/// An image needle: the SHA-256 of the data or the samples of an image.
pub(crate) struct ImageNeedle {
    pub kind: NeedleKind,
    pub digest: Secret,
}

/// The needles of a check, prepared once.
pub(crate) struct Needles {
    pub texts: Vec<TextNeedle>,
    pub images: Vec<ImageNeedle>,
    /// For each first byte, the (needle, form) pairs whose form starts with it.
    first: Vec<Vec<(usize, usize)>>,
}

impl Needles {
    /// The needles of `spec`, ready to be looked for. A needle that is not one the protocol carries
    /// (empty, too long, text that is not UTF-8, a digest of another length) refuses the spec: a
    /// needle that is left out would make the check say clean of a file that holds it.
    pub fn prepare(spec: &CheckSpec) -> Result<Needles, Unchecked> {
        let mut texts = Vec::new();
        let mut images = Vec::new();
        for needle in &spec.needles {
            if !needle.is_valid() {
                return Err(Unchecked::BadStructure);
            }
            if needle.kind == NeedleKind::ImageSha256 {
                images.push(ImageNeedle {
                    kind: needle.kind,
                    digest: Secret(needle.bytes.clone()),
                });
                continue;
            }
            let Some(text) = needle.as_text() else {
                return Err(Unchecked::BadStructure);
            };
            let folded = SecretText(fold_secret(text));
            if folded.0.is_empty() {
                // Nothing of it is left to compare as text (hyphens, marks, invisible characters):
                // it would only be looked for as bytes.
                return Err(Unchecked::BadStructure);
            }
            let mut chars = Vec::with_capacity(folded.0.len());
            chars.extend(folded.0.chars());
            let cuts = partridge_pdftext::fold::cuts(text, chars.len(), &|word| {
                let w = SecretText(fold_secret(word));
                w.0.chars().count()
            });
            let bare_chars = SecretChars(partridge_pdftext::fold::bare(&chars));
            texts.push(TextNeedle {
                kind: needle.kind,
                forms: encodings(text),
                folded,
                folded_chars: SecretChars(chars),
                cuts,
                bare_chars,
            });
        }
        let mut first = vec![Vec::new(); 256];
        for (i, needle) in texts.iter().enumerate() {
            for (j, form) in needle.forms.iter().enumerate() {
                if let Some(b) = form.0.first() {
                    first[*b as usize].push((i, j));
                }
            }
        }
        Ok(Needles {
            texts,
            images,
            first,
        })
    }

    /// The text needles that occur in `hay` in one of their encodings, by index. The work is
    /// charged to `budget`.
    pub fn find_bytes(
        &self,
        hay: &[u8],
        budget: &mut Budget,
    ) -> Result<BTreeSet<usize>, Unchecked> {
        let mut found = BTreeSet::new();
        if self.texts.is_empty() {
            return Ok(found);
        }
        budget.spend(hay.len() as u64)?;
        for (at, b) in hay.iter().enumerate() {
            let candidates = &self.first[*b as usize];
            if candidates.is_empty() {
                continue;
            }
            budget.spend(candidates.len() as u64)?;
            for &(i, j) in candidates {
                if found.contains(&i) {
                    continue;
                }
                let form = &self.texts[i].forms[j].0;
                if hay[at..].starts_with(form) {
                    found.insert(i);
                }
            }
            if found.len() == self.texts.len() {
                break;
            }
        }
        Ok(found)
    }

    /// The text needles whose folded form is in `folded` (a text already folded with [`fold`]).
    pub fn find_folded(&self, folded: &str) -> BTreeSet<usize> {
        self.texts
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.folded.0.is_empty() && folded.contains(n.folded.0.as_str()))
            .map(|(i, _)| i)
            .collect()
    }

    /// The text needles found in `read` (a text read through fonts, folded with [`fold_read`]) by
    /// the reading without diacritics: as whole words, with an accent drawn as a glyph of its own
    /// (a spacing accent, a stray combining mark) inside the match, and, `wild`, with each gap
    /// standing for none to a few characters or for such an accent. See
    /// `partridge_pdftext::fold::bare_match`.
    pub fn find_read(&self, read: &[char], wild: bool) -> BTreeSet<usize> {
        self.texts
            .iter()
            .enumerate()
            .filter(|(_, n)| bare_match(read, &n.bare_chars.0, wild))
            .map(|(i, _)| i)
            .collect()
    }

    /// The text needles that run over breaks between `segs` (cells, lines and pages of text read
    /// through fonts, folded as the needles are, each with the segments a reader reads after it),
    /// by index: (found, possible behind gaps). See `partridge_pdftext::fold::split_over`.
    pub fn find_split(&self, segs: &[Segment]) -> (BTreeSet<usize>, BTreeSet<usize>) {
        let (mut found, mut possible) = (BTreeSet::new(), BTreeSet::new());
        for (i, needle) in self.texts.iter().enumerate() {
            let r = split_over(segs, &needle.folded_chars.0, &needle.cuts);
            if r.0 {
                found.insert(i);
            } else if r.1 {
                possible.insert(i);
            }
        }
        (found, possible)
    }

    /// The longest needle, in folded characters.
    pub fn longest(&self) -> usize {
        self.texts
            .iter()
            .map(|n| n.folded_chars.0.len())
            .max()
            .unwrap_or(0)
    }

    /// The image needles whose digest is `digest`, by index.
    pub fn find_digest(&self, digest: &[u8]) -> BTreeSet<usize> {
        self.images
            .iter()
            .enumerate()
            .filter(|(_, n)| n.digest.0 == digest)
            .map(|(i, _)| i)
            .collect()
    }
}

/// How much work the check may still do, in rough steps (bytes looked at, values read). A file
/// that needs more is "could not check": the check never gives up in silence.
pub(crate) struct Budget {
    left: u64,
}

impl Budget {
    pub fn for_file(len: usize) -> Budget {
        Budget {
            left: (len as u64).saturating_mul(400).saturating_add(200_000_000),
        }
    }

    pub fn spend(&mut self, steps: u64) -> Result<(), Unchecked> {
        self.left = self.left.checked_sub(steps).ok_or(Unchecked::TooMuchWork)?;
        Ok(())
    }
}

// ---- the encodings of a needle ---------------------------------------------------------------

/// The bytes of a text in each encoding a PDF may hold it in: UTF-8, UTF-16 in both byte orders,
/// Latin-1 and PDFDocEncoding (where every character has a byte there), and each of these as hex
/// digits in either case (a hex string, or hex text in a stream). Duplicates are dropped.
fn encodings(text: &str) -> Vec<Secret> {
    // Every buffer is made with the room it needs, so that no growing buffer leaves a copy of the
    // needle behind in memory it let go of.
    let chars = text.chars().count();
    let units = text.encode_utf16().count();
    let mut utf8 = Vec::with_capacity(text.len());
    utf8.extend_from_slice(text.as_bytes());
    let mut be = Vec::with_capacity(units * 2);
    let mut le = Vec::with_capacity(units * 2);
    for u in text.encode_utf16() {
        be.extend_from_slice(&u.to_be_bytes());
        le.extend_from_slice(&u.to_le_bytes());
    }
    let mut plain: Vec<Secret> = Vec::with_capacity(5);
    plain.push(Secret(utf8));
    plain.push(Secret(be));
    plain.push(Secret(le));
    if let Some(l) = latin1(text, chars) {
        plain.push(Secret(l));
    }
    if let Some(p) = pdfdoc_encode(text, chars) {
        plain.push(Secret(p));
    }
    let mut out: Vec<Secret> = Vec::with_capacity(plain.len() * 3);
    for p in &plain {
        for upper in [false, true] {
            let form = hex(&p.0, upper);
            if !out.iter().any(|s| s.0 == form) {
                out.push(Secret(form));
            }
        }
    }
    for p in plain {
        if !p.0.is_empty() && !out.iter().any(|s| s.0 == p.0) {
            out.push(p);
        }
    }
    out
}

fn latin1(text: &str, chars: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(chars);
    for c in text.chars() {
        match u8::try_from(u32::from(c)) {
            Ok(b) => out.push(b),
            Err(_) => {
                wipe_bytes(&mut out);
                return None;
            }
        }
    }
    Some(out)
}

fn hex(bytes: &[u8], upper: bool) -> Vec<u8> {
    let digits: &[u8; 16] = if upper {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(digits[(b >> 4) as usize]);
        out.push(digits[(b & 15) as usize]);
    }
    out
}

/// The characters of PDFDocEncoding from 0x18 to 0x1F and from 0x80 to 0xAD that are not those
/// of Latin-1 (PDF 2.0, annex D.3). The other codes are Latin-1.
const PDFDOC_HIGH: [(u8, char); 46] = [
    (0x18, '\u{02D8}'),
    (0x19, '\u{02C7}'),
    (0x1A, '\u{02C6}'),
    (0x1B, '\u{02D9}'),
    (0x1C, '\u{02DD}'),
    (0x1D, '\u{02DB}'),
    (0x1E, '\u{02DA}'),
    (0x1F, '\u{02DC}'),
    (0x80, '\u{2022}'),
    (0x81, '\u{2020}'),
    (0x82, '\u{2021}'),
    (0x83, '\u{2026}'),
    (0x84, '\u{2014}'),
    (0x85, '\u{2013}'),
    (0x86, '\u{0192}'),
    (0x87, '\u{2044}'),
    (0x88, '\u{2039}'),
    (0x89, '\u{203A}'),
    (0x8A, '\u{2212}'),
    (0x8B, '\u{2030}'),
    (0x8C, '\u{201E}'),
    (0x8D, '\u{201C}'),
    (0x8E, '\u{201D}'),
    (0x8F, '\u{2018}'),
    (0x90, '\u{2019}'),
    (0x91, '\u{201A}'),
    (0x92, '\u{2122}'),
    (0x93, '\u{FB01}'),
    (0x94, '\u{FB02}'),
    (0x95, '\u{0141}'),
    (0x96, '\u{0152}'),
    (0x97, '\u{0160}'),
    (0x98, '\u{0178}'),
    (0x99, '\u{017D}'),
    (0x9A, '\u{0131}'),
    (0x9B, '\u{0142}'),
    (0x9C, '\u{0153}'),
    (0x9D, '\u{0161}'),
    (0x9E, '\u{017E}'),
    (0x9F, '\u{FFFD}'),
    (0xA0, '\u{20AC}'),
    (0xA1, '\u{00A1}'),
    (0xA2, '\u{00A2}'),
    (0xA3, '\u{00A3}'),
    (0xA4, '\u{00A4}'),
    (0xA5, '\u{00A5}'),
];

/// A byte of PDFDocEncoding as a character.
pub(crate) fn pdfdoc_char(b: u8) -> char {
    PDFDOC_HIGH
        .iter()
        .find(|(code, _)| *code == b)
        .map_or(char::from(b), |(_, c)| *c)
}

/// Bytes read as PDFDocEncoding.
pub(crate) fn pdfdoc_decode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| pdfdoc_char(*b)).collect()
}

fn pdfdoc_encode(text: &str, chars: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(chars);
    for c in text.chars() {
        let byte = match PDFDOC_HIGH.iter().find(|(_, ch)| *ch == c) {
            Some((code, _)) => Some(*code),
            // A Latin-1 byte that PDFDocEncoding gives to another character is not this one.
            None => u8::try_from(u32::from(c))
                .ok()
                .filter(|b| pdfdoc_char(*b) == c),
        };
        match byte {
            Some(b) => out.push(b),
            None => {
                wipe_bytes(&mut out);
                return None;
            }
        }
    }
    Some(out)
}

// ---- the folded form of text -----------------------------------------------------------------

/// Text in the form in which the check compares it: the form of the shared folding
/// (`partridge_pdftext::fold::strip_norm`: invisible characters out, NFKC, case folded, white space
/// and the hyphens inside words out), the form in which the verifier compares texts too, with more
/// taken out of it: every hyphen, controls and replacement characters. Taking the same characters
/// out of the needle and of the text can only find more, never less: whatever the verifier finds in
/// the shared form is found here. The marks that combine with a letter are kept, as the verifier
/// keeps them: "Åse" is not "ase", and "René" is not in "Irene". (Text read through fonts is also
/// read without diacritics, where an accent is drawn as a glyph of its own: [`fold_read`].)
pub(crate) fn fold(text: &str) -> String {
    strip_norm(text)
        .chars()
        .filter(|c| !drops_out(*c))
        .collect()
}

/// [`fold`] of a needle: the same result, with every buffer on the way overwritten before it is let
/// go of (see `partridge_pdftext::fold::strip_norm_secret`).
fn fold_secret(text: &str) -> String {
    let stripped = partridge_pdftext::fold::strip_norm_secret(text);
    let mut out = String::with_capacity(stripped.len());
    out.extend(stripped.chars().filter(|c| !drops_out(*c)));
    partridge_pdftext::fold::wipe_string(stripped);
    out
}

/// [`fold`] of a text read through fonts for the reading without diacritics
/// (`partridge_pdftext::fold::bare_match`): its white space and its diacritics are kept, so that
/// words and the accents drawn as glyphs of their own can be told apart; a gap is kept as
/// `partridge_pdftext::fonts::GAP`.
pub(crate) fn fold_read(text: &[char]) -> Vec<char> {
    let joined: String = text
        .iter()
        .map(|c| {
            if *c == partridge_pdftext::fonts::GAP {
                GAP_MARK
            } else {
                *c
            }
        })
        .collect();
    let folded = SecretText(partridge_pdftext::fold::key(&joined));
    drop(SecretText(joined));
    folded
        .0
        .chars()
        .filter(|c| c.is_whitespace() || !drops_out(*c))
        .map(|c| {
            if c == GAP_MARK {
                partridge_pdftext::fonts::GAP
            } else {
                c
            }
        })
        .collect()
}

/// The marker that stands for a gap (a code a font cannot map) while a text is folded.
pub(crate) const GAP_MARK: char = '\u{FDD0}';

/// [`fold`] of a text read through fonts, whose gaps (`partridge_pdftext::fonts::GAP`) are kept as
/// [`GAP_MARK`].
pub(crate) fn fold_gaps(text: &[char]) -> Vec<char> {
    let joined: String = text
        .iter()
        .map(|c| {
            if *c == partridge_pdftext::fonts::GAP {
                GAP_MARK
            } else {
                *c
            }
        })
        .collect();
    strip_norm(&joined)
        .chars()
        .filter(|c| !drops_out(*c))
        .collect()
}

fn drops_out(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '-' | '\u{00AD}'
                | '\u{2010}'
                | '\u{2011}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFFD}'
        )
}

// ---- PDF objects ------------------------------------------------------------------------------

/// How deep arrays and dictionaries may nest before a value is not read.
const MAX_DEPTH: usize = 64;

/// A PDF value, read in full.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    Real,
    /// The bytes of a string, its escapes undone (a literal string) or its digits read (a hex
    /// string).
    Str(Vec<u8>),
    /// The bytes of a name, its `#xx` escapes undone.
    Name(Vec<u8>),
    Array(Vec<Obj>),
    Dict(Dict),
    Ref(u32, u32),
}

/// A dictionary, its keys in the order they were read. A key that is there twice keeps both (the
/// check looks at every value).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Dict(pub Vec<(Vec<u8>, Obj)>);

impl Dict {
    /// The last value of `key` (as PDFium and qpdf read a key that is there twice).
    pub fn get(&self, key: &[u8]) -> Option<&Obj> {
        self.0.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn is_name(&self, key: &[u8], value: &[u8]) -> bool {
        matches!(self.get(key), Some(Obj::Name(n)) if n == value)
    }

    pub fn int(&self, key: &[u8]) -> Option<i64> {
        match self.get(key) {
            Some(Obj::Int(v)) => Some(*v),
            _ => None,
        }
    }
}

/// Reads the value that starts at `pos` (white space and comments before it are skipped). `None`
/// when it is not a value that can be read in full.
pub(crate) fn parse_value(bytes: &[u8], pos: &mut usize, budget: &mut Budget) -> Option<Obj> {
    parse_at(bytes, pos, 0, budget)
}

fn skip_blank(bytes: &[u8], pos: &mut usize) {
    loop {
        skip_space(bytes, pos);
        if bytes.get(*pos) == Some(&b'%') {
            while bytes.get(*pos).is_some_and(|b| *b != b'\n' && *b != b'\r') {
                *pos += 1;
            }
        } else {
            return;
        }
    }
}

fn parse_at(bytes: &[u8], pos: &mut usize, depth: usize, budget: &mut Budget) -> Option<Obj> {
    if depth > MAX_DEPTH {
        return None;
    }
    budget.spend(1).ok()?;
    skip_blank(bytes, pos);
    match *bytes.get(*pos)? {
        b'<' if bytes.get(*pos + 1) == Some(&b'<') => {
            *pos += 2;
            let mut entries = Vec::new();
            loop {
                skip_blank(bytes, pos);
                if bytes.get(*pos..*pos + 2)? == b">>" {
                    *pos += 2;
                    return Some(Obj::Dict(Dict(entries)));
                }
                let key = name(bytes, pos)?.into_owned();
                let value = parse_at(bytes, pos, depth + 1, budget)?;
                entries.push((key, value));
            }
        }
        b'<' => {
            *pos += 1;
            let mut out = Vec::new();
            let mut high: Option<u8> = None;
            loop {
                let b = *bytes.get(*pos)?;
                *pos += 1;
                if b == b'>' {
                    if let Some(h) = high {
                        out.push(h << 4);
                    }
                    return Some(Obj::Str(out));
                }
                if is_space(b) {
                    continue;
                }
                let v = (b as char).to_digit(16)? as u8;
                match high.take() {
                    Some(h) => out.push((h << 4) | v),
                    None => high = Some(v),
                }
            }
        }
        b'(' => literal_string(bytes, pos).map(Obj::Str),
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                skip_blank(bytes, pos);
                if *bytes.get(*pos)? == b']' {
                    *pos += 1;
                    return Some(Obj::Array(items));
                }
                items.push(parse_at(bytes, pos, depth + 1, budget)?);
            }
        }
        b'/' => Some(Obj::Name(name(bytes, pos)?.into_owned())),
        b'0'..=b'9' | b'+' | b'-' | b'.' => {
            let word = token(bytes, pos)?;
            let text = std::str::from_utf8(word).ok()?;
            if let Ok(v) = text.parse::<i64>() {
                // `N G R` is a reference.
                let mut ahead = *pos;
                let generation = token(bytes, &mut ahead);
                let r = token(bytes, &mut ahead);
                if let (Some(g), Some(b"R")) = (generation, r) {
                    if let (Ok(n), Ok(g)) = (
                        u32::try_from(v),
                        std::str::from_utf8(g).unwrap_or("x").parse::<u32>(),
                    ) {
                        *pos = ahead;
                        return Some(Obj::Ref(n, g));
                    }
                }
                return Some(Obj::Int(v));
            }
            text.parse::<f64>()
                .ok()
                .map(|_| Obj::Real)
                .or(Some(Obj::Real))
        }
        _ => match token(bytes, pos)? {
            b"true" => Some(Obj::Bool(true)),
            b"false" => Some(Obj::Bool(false)),
            b"null" => Some(Obj::Null),
            _ => None,
        },
    }
}

/// A literal string at `pos` (on its `(`): nested pairs, the escapes of the specification
/// (`\n`, `\r`, `\t`, `\b`, `\f`, `\(`, `\)`, `\\`, octal, a line end that continues the line).
pub(crate) fn literal_string(bytes: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    if bytes.get(*pos) != Some(&b'(') {
        return None;
    }
    *pos += 1;
    let mut depth = 1usize;
    let mut out = Vec::new();
    loop {
        let b = *bytes.get(*pos)?;
        *pos += 1;
        match b {
            b'\\' => {
                let e = *bytes.get(*pos)?;
                *pos += 1;
                match e {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'0'..=b'7' => {
                        let mut v = u32::from(e - b'0');
                        for _ in 0..2 {
                            match bytes.get(*pos) {
                                Some(d @ b'0'..=b'7') => {
                                    v = v * 8 + u32::from(d - b'0');
                                    *pos += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push((v & 0xFF) as u8);
                    }
                    b'\r' => {
                        if bytes.get(*pos) == Some(&b'\n') {
                            *pos += 1;
                        }
                    }
                    b'\n' => {}
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(out);
                }
                out.push(b);
            }
            _ => out.push(b),
        }
    }
}

// ---- carving ------------------------------------------------------------------------------------

/// An object found in the bytes: `N G obj` and the value after it, and the data of a stream.
pub(crate) struct Carved {
    pub num: u32,
    pub value: Obj,
    /// Where the data of a stream starts and ends, as places in the bytes that were carved.
    pub data: Option<(usize, usize)>,
}

/// What the carving of a run of bytes found.
pub(crate) struct Carving {
    pub objects: Vec<Carved>,
    /// The places of everything that belongs to an object or to the data of a stream, sorted:
    /// what lies outside them is the file's own syntax (cross-reference tables, trailers).
    pub spans: Vec<(usize, usize)>,
}

impl Carving {
    /// True when `at` lies inside the value or the stream data of an object.
    pub fn covers(&self, at: usize) -> bool {
        covered(&self.spans, at)
    }
}

/// True when `at` lies inside one of `spans` (sorted, not overlapping).
fn covered(spans: &[(usize, usize)], at: usize) -> bool {
    let i = spans.partition_point(|(start, _)| *start <= at);
    i > 0 && at < spans[i - 1].1
}

/// Finds every `N G obj` in `bytes` that is not inside an object or a stream found before it, and
/// reads it. An object that looks like one and cannot be read, a stream that does not end where its
/// length says (when `endstream` is not there either), and a `stream` keyword that belongs to no
/// object that was read are "could not check": each could hold what must be gone in a form the
/// search does not see.
pub(crate) fn carve(bytes: &[u8], budget: &mut Budget) -> Result<Carving, Unchecked> {
    let mut objects = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut keywords: Vec<usize> = Vec::new();
    let mut from = 0usize;
    while let Some(at) = find(bytes, b"obj", from) {
        budget.spend((at - from) as u64 + 1)?;
        from = at + 3;
        // `obj` as a word, not the end of `endobj` or a part of another word.
        if bytes
            .get(at + 3)
            .is_some_and(|b| !is_space(*b) && !is_delimiter(*b))
        {
            continue;
        }
        // The end of an object (`endobj`) is no header.
        if at >= 3 && &bytes[at - 3..at] == b"end" {
            continue;
        }
        let inside = spans.last().is_some_and(|(_, end)| at < *end);
        let Some((num, _generation, start)) = header_before(bytes, at) else {
            if inside {
                continue;
            }
            // An `obj` outside every object whose header cannot be read (glued to the `endobj`
            // before it, a number of too many digits): a reader that finds the object by the offset
            // of a table reads it, so it cannot be skipped.
            return Err(Unchecked::BadStructure);
        };
        if spans.last().is_some_and(|(_, end)| start < *end) {
            continue;
        }
        let mut pos = at + 3;
        let Some(value) = parse_value(bytes, &mut pos, budget) else {
            return Err(Unchecked::BadStructure);
        };
        let mut end = pos;
        let mut data = None;
        if let Obj::Dict(dict) = &value {
            let mut k = pos;
            skip_blank(bytes, &mut k);
            if bytes[k..].starts_with(b"stream") {
                keywords.push(k);
                let mut d = k + 6;
                if bytes.get(d) == Some(&b'\r') {
                    d += 1;
                }
                if bytes.get(d) == Some(&b'\n') {
                    d += 1;
                }
                let stop = stream_end(bytes, d, dict.int(b"Length"))?;
                // Data that holds the end of a stream and of an object runs over the object after
                // it (a length that swallows it): what the swallowed object holds would not be read
                // as an object of its own.
                if swallows_an_object(&bytes[d..stop]) {
                    return Err(Unchecked::BadStream);
                }
                data = Some((d, stop));
                end = stop;
            }
        }
        spans.push((start, end));
        from = from.max(end);
        objects.push(Carved { num, value, data });
    }
    // Every `stream` keyword outside an object must be one of the streams read.
    let mut from = 0usize;
    while let Some(at) = find(bytes, b"stream", from) {
        from = at + 6;
        let word_start = at == 0 || is_space(bytes[at - 1]) || is_delimiter(bytes[at - 1]);
        let line_after = matches!(bytes.get(at + 6), Some(b'\r' | b'\n'));
        if !word_start || !line_after {
            continue;
        }
        if keywords.binary_search(&at).is_ok() {
            continue;
        }
        if !covered(&spans, at) {
            return Err(Unchecked::BadStream);
        }
    }
    Ok(Carving { objects, spans })
}

/// True when `data` holds `endstream` followed by `endobj` (with white space between).
fn swallows_an_object(data: &[u8]) -> bool {
    let mut from = 0;
    while let Some(at) = find(data, b"endstream", from) {
        let mut k = at + 9;
        skip_space(data, &mut k);
        if data[k..].starts_with(b"endobj") {
            return true;
        }
        from = at + 9;
    }
    false
}

/// The `N G` before the `obj` at `at`, and where `N` starts.
fn header_before(bytes: &[u8], at: usize) -> Option<(u32, u32, usize)> {
    let mut i = at;
    let digits_back = |i: &mut usize| -> Option<(usize, usize)> {
        while *i > 0 && is_space(bytes[*i - 1]) {
            *i -= 1;
        }
        let end = *i;
        while *i > 0 && bytes[*i - 1].is_ascii_digit() {
            *i -= 1;
        }
        (*i < end && end - *i <= 10).then_some((*i, end))
    };
    if at == 0 || !is_space(bytes[at - 1]) {
        return None;
    }
    let (gs, ge) = digits_back(&mut i)?;
    if i == 0 || !is_space(bytes[i - 1]) {
        return None;
    }
    let (ns, ne) = digits_back(&mut i)?;
    if ns > 0 && !is_space(bytes[ns - 1]) && !is_delimiter(bytes[ns - 1]) {
        return None;
    }
    let num = std::str::from_utf8(&bytes[ns..ne]).ok()?.parse().ok()?;
    let gen = std::str::from_utf8(&bytes[gs..ge]).ok()?.parse().ok()?;
    Some((num, gen, ns))
}

/// Where the data of a stream that starts at `data` ends: after `length` bytes when `endstream`
/// follows there (after an optional line end), else at the first `endstream`. A stream with no
/// `endstream` after it cannot be cut out.
fn stream_end(bytes: &[u8], data: usize, length: Option<i64>) -> Result<usize, Unchecked> {
    if let Some(len) = length.and_then(|l| usize::try_from(l).ok()) {
        if let Some(stop) = data.checked_add(len).filter(|s| *s <= bytes.len()) {
            let mut k = stop;
            skip_space(bytes, &mut k);
            if bytes[k..].starts_with(b"endstream") {
                return Ok(stop);
            }
        }
    }
    let at = find(bytes, b"endstream", data).ok_or(Unchecked::BadStream)?;
    // The line end before `endstream` is not data.
    let mut stop = at;
    if stop > data && bytes[stop - 1] == b'\n' {
        stop -= 1;
    }
    if stop > data && bytes[stop - 1] == b'\r' {
        stop -= 1;
    }
    Ok(stop)
}

/// The first place of `needle` in `hay` at or after `from`.
pub(crate) fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let first = *needle.first()?;
    let mut at = from;
    while let Some(skip) = hay.get(at..)?.iter().position(|b| *b == first) {
        at += skip;
        if hay.get(at..at + needle.len())? == needle {
            return Some(at);
        }
        at += 1;
    }
    None
}

// ---- filters ------------------------------------------------------------------------------------

/// Most bytes one stream may decode to.
pub(crate) const MAX_DECODED: usize = 128 * 1024 * 1024;

/// What a stream holds once its filters are undone.
pub(crate) enum Decoded {
    /// The data with every filter undone.
    Data(Vec<u8>),
    /// The stream ends in an image filter (DCT): what is left is a picture, not text, and its
    /// samples are not decoded here. The bytes are those before the image filter.
    Picture(Vec<u8>),
}

/// The names of the filters, full and abbreviated (inline images use the short ones).
fn filter_of(name: &[u8]) -> Option<Filter> {
    Some(match name {
        b"FlateDecode" | b"Fl" => Filter::Flate,
        b"ASCIIHexDecode" | b"AHx" => Filter::AsciiHex,
        b"ASCII85Decode" | b"A85" => Filter::Ascii85,
        b"LZWDecode" | b"LZW" => Filter::Lzw,
        b"RunLengthDecode" | b"RL" => Filter::RunLength,
        b"DCTDecode" | b"DCT" => Filter::Dct,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    Flate,
    AsciiHex,
    Ascii85,
    Lzw,
    RunLength,
    Dct,
}

/// Undoes the filters that `dict` names (`/Filter`, `/DecodeParms`; `/F` and `/DP` in an inline
/// image) on `data`. An unknown filter is "could not check"; data that does not decode is too.
pub(crate) fn decode(dict: &Dict, data: &[u8], budget: &mut Budget) -> Result<Decoded, Unchecked> {
    let filters = dict.get(b"Filter").or_else(|| dict.get(b"F"));
    let parms = dict.get(b"DecodeParms").or_else(|| dict.get(b"DP"));
    let list: Vec<&Obj> = match filters {
        None | Some(Obj::Null) => Vec::new(),
        Some(Obj::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    };
    if list.len() > 8 {
        return Err(Unchecked::UnknownFilter);
    }
    // A filter or a parameter given by reference is resolved by the caller (see
    // `structure::Reader::resolved_filters`); one that is still a reference here is not known, and
    // is never replaced by a default.
    let parms: Vec<Option<&Dict>> = match parms {
        Some(Obj::Array(items)) => items
            .iter()
            .map(|p| match p {
                Obj::Dict(d) => Ok(Some(d)),
                Obj::Null => Ok(None),
                _ => Err(Unchecked::UnknownFilter),
            })
            .collect::<Result<_, _>>()?,
        Some(Obj::Dict(d)) => vec![Some(d)],
        None | Some(Obj::Null) => Vec::new(),
        Some(_) => return Err(Unchecked::UnknownFilter),
    };
    if list.is_empty() {
        // No filter, and data that starts like zlib data: PDFium writes a compressed XMP stream
        // without its `/Filter` (see `metadata`), and other writers leave such streams too. A
        // reader that tries it reads it, so it is read here as well (with the predictor of
        // `/DecodeParms`, when there is one). Parameters with no filter that do not decode so are
        // not known.
        let guessed = looks_like_zlib(data)
            .then(|| inflate(data).ok())
            .flatten()
            .map(|d| match parms.first().copied().flatten() {
                Some(p) => predicted(d, p),
                None => Ok(d),
            });
        return match guessed {
            Some(Ok(d)) => Ok(Decoded::Data(d)),
            _ if !parms.is_empty() => Err(Unchecked::UnknownFilter),
            _ => Ok(Decoded::Data(data.to_vec())),
        };
    }
    let mut current = data.to_vec();
    for (i, f) in list.iter().enumerate() {
        let Obj::Name(n) = f else {
            return Err(Unchecked::UnknownFilter);
        };
        let filter = filter_of(n).ok_or(Unchecked::UnknownFilter)?;
        budget.spend(current.len() as u64)?;
        let next = match filter {
            Filter::Dct => {
                // An image filter must be the last one: what follows it would be undone on
                // pictures, which this check does not decode.
                if i + 1 != list.len() {
                    return Err(Unchecked::UnknownFilter);
                }
                return Ok(Decoded::Picture(current));
            }
            Filter::Flate => inflate(&current)?,
            Filter::AsciiHex => ascii_hex(&current)?,
            Filter::Ascii85 => ascii_85(&current)?,
            Filter::Lzw => {
                let early = match parms.get(i).copied().flatten() {
                    Some(p) => int_or(p, b"EarlyChange", 1)?,
                    None => 1,
                };
                lzw(&current, early != 0)?
            }
            Filter::RunLength => run_length(&current)?,
        };
        let next = match (filter, parms.get(i).copied().flatten()) {
            (Filter::Flate | Filter::Lzw, Some(p)) => predicted(next, p)?,
            _ => next,
        };
        wipe_bytes(&mut current);
        current = next;
    }
    Ok(Decoded::Data(current))
}

/// True when `data` starts with a zlib header (deflate, a window the format allows, a check that
/// holds).
fn looks_like_zlib(data: &[u8]) -> bool {
    match data {
        [cmf, flg, ..] => {
            cmf & 0x0F == 8 && cmf >> 4 <= 7 && (u16::from(*cmf) * 256 + u16::from(*flg)) % 31 == 0
        }
        _ => false,
    }
}

/// The whole number of `key` in a dictionary of filter parameters, `default` when it is not
/// there; anything else (a reference that was not resolved, a number that is not whole) is a
/// parameter the check does not know.
fn int_or(dict: &Dict, key: &[u8], default: i64) -> Result<i64, Unchecked> {
    match dict.get(key) {
        None | Some(Obj::Null) => Ok(default),
        Some(Obj::Int(v)) => Ok(*v),
        Some(_) => Err(Unchecked::UnknownFilter),
    }
}

fn too_big(len: usize) -> Result<(), Unchecked> {
    if len > MAX_DECODED {
        Err(Unchecked::TooLarge)
    } else {
        Ok(())
    }
}

fn inflate(data: &[u8]) -> Result<Vec<u8>, Unchecked> {
    use std::io::Read;
    let mut out = Vec::new();
    let mut decoder = flate2::bufread::ZlibDecoder::new(data);
    let read = (&mut decoder)
        .take(MAX_DECODED as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| Unchecked::BadStream)?;
    too_big(read)?;
    // Data after the end of the compressed data is no part of what a reader decodes, and may hold
    // anything (another object a length swallowed): only white space may follow.
    if decoder.into_inner().iter().any(|b| !is_space(*b)) {
        return Err(Unchecked::BadStream);
    }
    Ok(out)
}

fn ascii_hex(data: &[u8]) -> Result<Vec<u8>, Unchecked> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        if is_space(b) {
            continue;
        }
        let v = (b as char).to_digit(16).ok_or(Unchecked::BadStream)? as u8;
        match high.take() {
            Some(h) => out.push((h << 4) | v),
            None => high = Some(v),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    Ok(out)
}

fn ascii_85(data: &[u8]) -> Result<Vec<u8>, Unchecked> {
    let mut out = Vec::with_capacity(data.len());
    let mut group = [0u32; 5];
    let mut n = 0usize;
    let mut i = 0usize;
    // An optional `<~` at the start.
    let mut k = 0;
    skip_space(data, &mut k);
    if data[k..].starts_with(b"<~") {
        i = k + 2;
    }
    while i < data.len() {
        let b = data[i];
        i += 1;
        if is_space(b) {
            continue;
        }
        if b == b'~' {
            break;
        }
        if b == b'z' && n == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return Err(Unchecked::BadStream);
        }
        group[n] = u32::from(b - b'!');
        n += 1;
        if n == 5 {
            let v = group
                .iter()
                .try_fold(0u32, |acc, d| acc.checked_mul(85)?.checked_add(*d))
                .ok_or(Unchecked::BadStream)?;
            out.extend_from_slice(&v.to_be_bytes());
            n = 0;
        }
        too_big(out.len())?;
    }
    if n == 1 {
        return Err(Unchecked::BadStream);
    }
    if n > 1 {
        for slot in group.iter_mut().skip(n) {
            *slot = 84;
        }
        let v = group
            .iter()
            .try_fold(0u32, |acc, d| acc.checked_mul(85)?.checked_add(*d))
            .ok_or(Unchecked::BadStream)?;
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    Ok(out)
}

fn lzw(data: &[u8], early: bool) -> Result<Vec<u8>, Unchecked> {
    let mut out: Vec<u8> = Vec::new();
    let mut table: Vec<(Option<u16>, u8)> = Vec::new();
    let reset = |table: &mut Vec<(Option<u16>, u8)>| {
        table.clear();
        for b in 0..=255u8 {
            table.push((None, b));
        }
        table.push((None, 0));
        table.push((None, 0));
    };
    reset(&mut table);
    let mut width = 9u32;
    let mut bits: u32 = 0;
    let mut have = 0u32;
    let mut prev: Option<u16> = None;
    let mut scratch: Vec<u8> = Vec::new();
    let mut bytes = data.iter();
    loop {
        while have < width {
            match bytes.next() {
                Some(b) => {
                    bits = (bits << 8) | u32::from(*b);
                    have += 8;
                }
                None => return Ok(out),
            }
        }
        let code = ((bits >> (have - width)) & ((1 << width) - 1)) as u16;
        have -= width;
        bits &= (1u32 << have) - 1;
        match code {
            256 => {
                reset(&mut table);
                width = 9;
                prev = None;
                continue;
            }
            257 => return Ok(out),
            _ => {}
        }
        let spell = |table: &Vec<(Option<u16>, u8)>, mut c: u16, into: &mut Vec<u8>| {
            into.clear();
            loop {
                let (p, b) = table[c as usize];
                into.push(b);
                match p {
                    Some(p) => c = p,
                    None => break,
                }
                if into.len() > 4096 {
                    break;
                }
            }
            into.reverse();
        };
        if (code as usize) < table.len() {
            spell(&table, code, &mut scratch);
            if let Some(p) = prev {
                table.push((Some(p), scratch[0]));
            }
        } else if code as usize == table.len() {
            let Some(p) = prev else {
                return Err(Unchecked::BadStream);
            };
            spell(&table, p, &mut scratch);
            let first = scratch[0];
            scratch.push(first);
            table.push((Some(p), first));
        } else {
            return Err(Unchecked::BadStream);
        }
        out.extend_from_slice(&scratch);
        too_big(out.len())?;
        prev = Some(code);
        let next = table.len() + usize::from(early);
        width = match next {
            0..=511 => 9,
            512..=1023 => 10,
            1024..=2047 => 11,
            _ => 12,
        };
        if table.len() >= 4096 {
            // A full table without a clear code: the encoder must have sent one.
            return Err(Unchecked::BadStream);
        }
    }
}

fn run_length(data: &[u8]) -> Result<Vec<u8>, Unchecked> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let n = data[i];
        i += 1;
        match n {
            128 => break,
            0..=127 => {
                let len = usize::from(n) + 1;
                let piece = data.get(i..i + len).ok_or(Unchecked::BadStream)?;
                out.extend_from_slice(piece);
                i += len;
            }
            _ => {
                let b = *data.get(i).ok_or(Unchecked::BadStream)?;
                i += 1;
                out.extend(std::iter::repeat_n(b, 257 - usize::from(n)));
            }
        }
        too_big(out.len())?;
    }
    Ok(out)
}

/// Undoes a predictor of `/DecodeParms`: none (1), TIFF 2 for 8 bits, and the PNG predictors
/// (10 to 15, one filter byte a row).
fn predicted(data: Vec<u8>, parms: &Dict) -> Result<Vec<u8>, Unchecked> {
    let predictor = int_or(parms, b"Predictor", 1)?;
    if predictor <= 1 {
        return Ok(data);
    }
    let colors = int_or(parms, b"Colors", 1)?;
    let bpc = int_or(parms, b"BitsPerComponent", 8)?;
    let columns = int_or(parms, b"Columns", 1)?;
    if !(1..=32).contains(&colors)
        || ![1, 2, 4, 8, 16].contains(&bpc)
        || !(1..=1 << 20).contains(&columns)
    {
        return Err(Unchecked::UnknownFilter);
    }
    let pixel_bits = (colors * bpc) as usize;
    let row = (pixel_bits * columns as usize).div_ceil(8);
    let bpp = pixel_bits.div_ceil(8).max(1);
    if predictor == 2 {
        if bpc != 8 {
            return Err(Unchecked::UnknownFilter);
        }
        let mut out = data;
        for line in out.chunks_mut(row) {
            for i in bpp..line.len() {
                line[i] = line[i].wrapping_add(line[i - bpp]);
            }
        }
        return Ok(out);
    }
    if !(10..=15).contains(&predictor) {
        return Err(Unchecked::UnknownFilter);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut prior = vec![0u8; row];
    for chunk in data.chunks(row + 1) {
        let kind = chunk[0];
        let mut line = chunk[1..].to_vec();
        line.resize(row, 0);
        for i in 0..row {
            let a = if i >= bpp { line[i - bpp] } else { 0 };
            let b = prior[i];
            let c = if i >= bpp { prior[i - bpp] } else { 0 };
            line[i] = match kind {
                0 => line[i],
                1 => line[i].wrapping_add(a),
                2 => line[i].wrapping_add(b),
                3 => line[i].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => line[i].wrapping_add(paeth(a, b, c)),
                _ => return Err(Unchecked::BadStream),
            };
        }
        out.extend_from_slice(&line);
        prior = line;
    }
    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_protocol::Needle;

    fn needles(texts: &[&str]) -> Needles {
        Needles::prepare(&CheckSpec {
            needles: texts
                .iter()
                .map(|t| Needle::text(NeedleKind::Text, t))
                .collect(),
            ..CheckSpec::default()
        })
        .unwrap()
    }

    fn found(n: &Needles, hay: &[u8]) -> bool {
        !n.find_bytes(hay, &mut Budget::for_file(hay.len()))
            .unwrap()
            .is_empty()
    }

    #[test]
    fn a_needle_is_found_in_each_encoding_and_only_there() {
        let n = needles(&["Ola Æøå"]);
        let utf16be: Vec<u8> = "Ola Æøå"
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect();
        let utf16le: Vec<u8> = "Ola Æøå"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let latin: Vec<u8> = "Ola Æøå".chars().map(|c| c as u8).collect();
        for (what, form) in [
            ("utf-8", "Ola Æøå".as_bytes().to_vec()),
            ("utf-16be", utf16be.clone()),
            ("utf-16le", utf16le),
            ("latin-1", latin.clone()),
            ("hex lower", hex(&latin, false)),
            ("hex upper", hex(&utf16be, true)),
        ] {
            let mut hay = b"xx ".to_vec();
            hay.extend_from_slice(&form);
            hay.extend_from_slice(b" yy");
            assert!(found(&n, &hay), "{what}");
        }
        assert!(!found(&n, b"Ola Aoa and nothing else"));
        // PDFDocEncoding: the bullet is 0x80 there, which Latin-1 would give to no character.
        let n = needles(&["\u{2022} Kari"]);
        assert!(found(&n, b"(\x80 Kari)"));
    }

    #[test]
    fn folding_drops_what_draws_nothing_and_keeps_letters() {
        assert_eq!(fold("Ola\u{00AD} Nord-\nmann"), "olanordmann");
        assert_eq!(fold("\u{FB01}ne \u{FF2F}la"), "fineola");
        assert_eq!(fold("Ola\u{200B}Nordmann\u{FEFF}"), "olanordmann");
        // Marks that combine with a letter are kept, after NFKC and decomposition, as the
        // verifier keeps them: "Åse" is not "ase" (a PDF key holds that), whichever form it has.
        assert_eq!(fold("ÅSE"), fold("A\u{30A}se"));
        assert_ne!(fold("ÅSE"), "ase");
        assert_eq!(fold(" - "), "");
    }

    #[test]
    fn values_are_read_in_full() {
        let mut b = Budget::for_file(0);
        let src = b"<< /A (x\\(y\\)\\101\\n) /B <4F 6C 6> /C [1 2 0 R /N#20a] /D << /E true >> /F null /G -1.5 >>";
        let mut pos = 0;
        let Some(Obj::Dict(d)) = parse_value(src, &mut pos, &mut b) else {
            panic!()
        };
        assert_eq!(d.get(b"A"), Some(&Obj::Str(b"x(y)A\n".to_vec())));
        assert_eq!(d.get(b"B"), Some(&Obj::Str(vec![0x4F, 0x6C, 0x60])));
        assert_eq!(
            d.get(b"C"),
            Some(&Obj::Array(vec![
                Obj::Int(1),
                Obj::Ref(2, 0),
                Obj::Name(b"N a".to_vec())
            ]))
        );
        assert_eq!(pos, src.len());
        // Too deep is not read.
        let deep = "[".repeat(MAX_DEPTH + 2) + &"]".repeat(MAX_DEPTH + 2);
        assert!(parse_value(deep.as_bytes(), &mut 0, &mut b).is_none());
    }

    #[test]
    fn the_filters_decode_what_they_encode() {
        let text = b"BT /F1 12 Tf (Ola Nordmann) Tj ET".to_vec();
        let flate = {
            use std::io::Write;
            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(&text).unwrap();
            e.finish().unwrap()
        };
        let dict = |f: &str| {
            let mut pos = 0;
            let Some(Obj::Dict(d)) = parse_value(f.as_bytes(), &mut pos, &mut Budget::for_file(0))
            else {
                panic!()
            };
            d
        };
        let run = |d: &Dict, data: &[u8]| match decode(d, data, &mut Budget::for_file(0)) {
            Ok(Decoded::Data(v)) => v,
            _ => panic!("not decoded"),
        };
        assert_eq!(run(&dict("<< /Filter /FlateDecode >>"), &flate), text);
        assert_eq!(
            run(&dict("<< /Filter /ASCIIHexDecode >>"), &hex(&text, true)),
            text
        );
        // "Man " in ASCII85 is 9jqo^ (the example of the specification), with a z group of zeros.
        assert_eq!(
            run(&dict("<< /Filter /ASCII85Decode >>"), b"9jqo^z~>"),
            b"Man \0\0\0\0"
        );
        // The LZW example of the specification: 45 45 45 45 45 65 45 45 45 66.
        let lzw_data = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(
            run(&dict("<< /Filter /LZWDecode >>"), &lzw_data),
            [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
        assert_eq!(
            run(
                &dict("<< /Filter /RunLengthDecode >>"),
                &[2, b'O', b'l', b'a', 254, b'!', 128]
            ),
            b"Ola!!!"
        );
        // A chain: hex of Flate.
        assert_eq!(
            run(
                &dict("<< /Filter [/ASCIIHexDecode /FlateDecode] >>"),
                &hex(&flate, false)
            ),
            text
        );
        // An unknown filter, a filter after a picture, and data that does not decode.
        for (d, data) in [
            ("<< /Filter /JBIG2Decode >>", &b"x"[..]),
            ("<< /Filter /Crypt >>", b"x"),
            ("<< /Filter [/DCTDecode /FlateDecode] >>", b"x"),
            ("<< /Filter 5 >>", b"x"),
        ] {
            assert!(
                matches!(
                    decode(&dict(d), data, &mut Budget::for_file(0)),
                    Err(Unchecked::UnknownFilter)
                ),
                "{d}"
            );
        }
        assert!(matches!(
            decode(
                &dict("<< /Filter /FlateDecode >>"),
                b"not zlib",
                &mut Budget::for_file(0)
            ),
            Err(Unchecked::BadStream)
        ));
        assert!(matches!(
            decode(
                &dict("<< /Filter /DCTDecode >>"),
                b"\xff\xd8",
                &mut Budget::for_file(0)
            ),
            Ok(Decoded::Picture(_))
        ));
    }

    #[test]
    fn the_png_predictor_is_undone() {
        // Two rows of three bytes: Sub and Up.
        let data = vec![1, 10, 5, 5, 2, 1, 1, 1];
        let mut pos = 0;
        let Some(Obj::Dict(p)) = parse_value(
            b"<< /Predictor 12 /Columns 3 >>",
            &mut pos,
            &mut Budget::for_file(0),
        ) else {
            panic!()
        };
        assert_eq!(predicted(data, &p).unwrap(), vec![10, 15, 20, 11, 16, 21]);
    }

    #[test]
    fn carving_finds_every_object_and_refuses_a_stream_it_cannot_place() {
        let file = b"%PDF-1.7\n1 0 obj << /Length 5 >> stream\nhello\nendstream endobj\n2 0 obj (a 3 0 obj b) endobj\ntrailer << /Root 1 0 R >>\n";
        let c = carve(file, &mut Budget::for_file(file.len())).unwrap();
        assert_eq!(c.objects.len(), 2);
        let (s, e) = c.objects[0].data.unwrap();
        assert_eq!(&file[s..e], b"hello");
        assert_eq!(c.objects[1].value, Obj::Str(b"a 3 0 obj b".to_vec()));
        // A stream keyword that belongs to no object read.
        let bad = b"%PDF-1.7\n1 0 obj << /Length 5 >> stream\nhello\nendstream endobj\n<< /X 1 >> stream\nsecret\nendstream\n";
        assert!(matches!(
            carve(bad, &mut Budget::for_file(bad.len())),
            Err(Unchecked::BadStream)
        ));
        // An object that cannot be read.
        let bad = b"%PDF-1.7\n1 0 obj << /A (unended >> endobj\n";
        assert!(matches!(
            carve(bad, &mut Budget::for_file(bad.len())),
            Err(Unchecked::BadStructure)
        ));
        // A length that is wrong: the stream ends at endstream.
        let lie = b"1 0 obj << /Length 2 >> stream\nhello\nendstream endobj\n";
        let c = carve(lie, &mut Budget::for_file(lie.len())).unwrap();
        let (s, e) = c.objects[0].data.unwrap();
        assert_eq!(&lie[s..e], b"hello");
    }

    #[test]
    fn work_has_a_limit() {
        let mut b = Budget { left: 10 };
        assert!(b.spend(10).is_ok());
        assert!(matches!(b.spend(1), Err(Unchecked::TooMuchWork)));
    }
}
