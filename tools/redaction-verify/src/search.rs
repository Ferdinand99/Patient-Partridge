//! Searching a buffer for a text in the encodings that PDF files use.

use std::fmt;

use crate::strings::{self, StringKind};

pub use partridge_pdftext::find::find_all;
pub use partridge_pdftext::fold::{
    could_match, dehyphenate, find_wild, fold_norm, fold_space, is_invisible, key, lang_variants,
    markup_attributes, norm, strip_markup, strip_norm, GAP_SPAN,
};
use partridge_pdftext::fold::{is_blank, split_over, strip_key, Segment, Span};

/// Which switches of the search are on. A test turns one off to show that the hit disappears
/// with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Features {
    /// Search UTF-16 (big and little endian) forms of every text.
    pub utf16: bool,
    /// Decode hex strings and escaped literal strings before searching.
    pub decode_strings: bool,
    /// Join the strings of one text object (`[(SEC) -20 (RET)] TJ`, `(SEC) Tj (RET) Tj`).
    pub split_text: bool,
}

impl Default for Features {
    fn default() -> Self {
        Features {
            utf16: true,
            decode_strings: true,
            split_text: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Encoding {
    Utf8,
    Latin1,
    Utf16Be,
    Utf16Le,
}

/// How the text was stored around its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Via {
    /// The bytes are in the buffer as they are.
    Direct,
    /// Inside a hex string `<..>`.
    Hex,
    /// Inside a literal string that uses backslash escapes.
    Escaped,
    /// Spread over several strings of one text object.
    Split,
    /// In text read back by a tool, with line breaks and spaces folded.
    Folded,
    /// A decoded value in the document structure (string, name or key).
    Structure,
    /// Text decoded from a content stream through the fonts of the file.
    Decoded,
    /// Rich text or XML with the markup taken out and the entities decoded.
    Markup,
    /// A trace of the text in a font that stays in the file.
    Font,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Form {
    pub encoding: Encoding,
    pub via: Via,
}

impl fmt::Display for Form {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let enc = match self.encoding {
            Encoding::Utf8 => "plain",
            Encoding::Latin1 => "latin1",
            Encoding::Utf16Be => "utf16be",
            Encoding::Utf16Le => "utf16le",
        };
        let via = match self.via {
            Via::Direct => "direct",
            Via::Hex => "hex-string",
            Via::Escaped => "escaped-string",
            Via::Split => "split-text",
            Via::Folded => "folded-text",
            Via::Structure => "structure-value",
            Via::Decoded => "decoded-text",
            Via::Markup => "markup-stripped",
            Via::Font => "font-trace",
        };
        write!(f, "{enc}/{via}")
    }
}

/// One text in one encoding.
#[derive(Debug, Clone)]
pub struct Pattern {
    pub encoding: Encoding,
    pub bytes: Vec<u8>,
}

/// A hit in a buffer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BufHit {
    pub needle: usize,
    pub offset: usize,
    pub form: Form,
}

/// The result of reading decoded text.
#[derive(Debug, Clone, Default)]
pub struct DecodedSearch {
    /// The phrases that were found.
    pub hits: Vec<BufHit>,
    /// The needles that were not found but may be in the text behind characters that a font
    /// could not tell.
    pub possible: Vec<usize>,
}

/// The texts to look for, ready in every encoding.
#[derive(Debug, Clone)]
pub struct NeedleSet {
    entries: Vec<Entry>,
    features: Features,
}

#[derive(Debug, Clone)]
struct Entry {
    index: usize,
    text: String,
    patterns: Vec<Pattern>,
    /// The patterns of the text with all white space taken out (empty when that is the same).
    stripped: Vec<Pattern>,
    /// The key of the text (see [`key`]) with white space folded, and with it taken out.
    key_folded: String,
    key_stripped: String,
    folded_chars: Vec<char>,
    stripped_chars: Vec<char>,
    /// Where a line or a column break may cut the stripped text (see `fold::cuts`).
    cuts: Vec<usize>,
}

pub fn patterns(text: &str, features: &Features) -> Vec<Pattern> {
    let mut out = Vec::new();
    let utf8 = text.as_bytes().to_vec();
    out.push(Pattern {
        encoding: Encoding::Utf8,
        bytes: utf8.clone(),
    });
    if text.chars().all(|c| (c as u32) < 256) {
        let latin1: Vec<u8> = text.chars().map(|c| c as u8).collect();
        if latin1 != utf8 {
            out.push(Pattern {
                encoding: Encoding::Latin1,
                bytes: latin1,
            });
        }
    }
    if features.utf16 {
        let units: Vec<u16> = text.encode_utf16().collect();
        out.push(Pattern {
            encoding: Encoding::Utf16Be,
            bytes: units.iter().flat_map(|u| u.to_be_bytes()).collect(),
        });
        out.push(Pattern {
            encoding: Encoding::Utf16Le,
            bytes: units.iter().flat_map(|u| u.to_le_bytes()).collect(),
        });
    }
    out
}

/// The bytes of `%xx` escapes undone (a `%` that is not followed by two hex digits stays).
fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex
                .filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// The characters of PDFDocEncoding that are not those of Latin-1 (ISO 32000-1, Annex D):
/// 0x18 to 0x1F and 0x80 to 0xA0. Codes the encoding leaves undefined (0x7F, 0x9F, 0xAD) are read
/// as Latin-1.
const PDFDOC_18: [char; 8] = [
    '\u{2D8}', '\u{2C7}', '\u{2C6}', '\u{2D9}', '\u{2DD}', '\u{2DB}', '\u{2DA}', '\u{2DC}',
];
const PDFDOC_80: [char; 33] = [
    '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{192}', '\u{2044}',
    '\u{2039}', '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}', '\u{201D}', '\u{2018}',
    '\u{2019}', '\u{201A}', '\u{2122}', '\u{FB01}', '\u{FB02}', '\u{141}', '\u{152}', '\u{160}',
    '\u{178}', '\u{17D}', '\u{131}', '\u{142}', '\u{153}', '\u{161}', '\u{17E}', '\u{9F}',
    '\u{20AC}',
];

/// Bytes read as PDFDocEncoding, as PDFium reads a name as text.
pub fn pdfdoc(b: &[u8]) -> String {
    b.iter()
        .map(|&c| match c {
            0x18..=0x1F => PDFDOC_18[usize::from(c - 0x18)],
            0x80..=0xA0 => PDFDOC_80[usize::from(c - 0x80)],
            _ => char::from(c),
        })
        .collect()
}

/// The texts that bytes can be read as by a reader of PDF: Latin-1, PDFDocEncoding (as PDFium reads
/// a name as text), UTF-8 when they are valid, and UTF-16 (big endian with or without a byte order
/// mark, little endian with one) when there is an even number of them.
pub fn text_forms(b: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = vec![b.iter().map(|c| char::from(*c)).collect()];
    out.push(pdfdoc(b));
    if let Ok(s) = std::str::from_utf8(b) {
        out.push(s.trim_start_matches('\u{FEFF}').to_owned());
    }
    let utf16 = |bytes: &[u8], be: bool| -> String {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| {
                if be {
                    u16::from_be_bytes(*p)
                } else {
                    u16::from_le_bytes(*p)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        out.push(utf16(rest, false));
    } else if b.len() >= 2 && b.len().is_multiple_of(2) {
        out.push(utf16(b.strip_prefix(&[0xFE, 0xFF]).unwrap_or(b), true));
    }
    out.sort();
    out.dedup();
    out
}

/// Bytes as text: UTF-8 when they are; else every reading a reader may take: UTF-8 with the bytes
/// that are no UTF-8 replaced (what a browser makes of a parameter), Latin-1, Windows-1252 (the
/// quotes and dashes of a word processor) and PDFDocEncoding.
fn bytes_texts(b: &[u8]) -> Vec<String> {
    match std::str::from_utf8(b) {
        Ok(s) => vec![s.to_owned()],
        Err(_) => {
            let mut v = vec![
                String::from_utf8_lossy(b).into_owned(),
                b.iter().map(|c| char::from(*c)).collect(),
                cp1252(b),
                pdfdoc(b),
            ];
            v.dedup();
            v
        }
    }
}

/// The characters Windows-1252 gives the bytes 0x80 to 0x9F (the five it leaves undefined are read
/// as Latin-1).
const CP1252_80: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

/// Bytes read as Windows-1252.
pub fn cp1252(b: &[u8]) -> String {
    b.iter()
        .map(|&c| match c {
            0x80..=0x9F => CP1252_80[usize::from(c - 0x80)],
            _ => char::from(c),
        })
        .collect()
}

/// The bytes of a text that PDFDocEncoding gives (as qpdf reads a string that has no byte order
/// mark), when every character of it is one of PDFDocEncoding and one is not that of Latin-1:
/// such a string may have been written as Latin-1 or Windows-1252 (0xA0 a no-break space, not a
/// euro sign), so its bytes are read that way too.
fn pdfdoc_bytes(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut differs = false;
    for c in text.chars() {
        let byte = if let Some(i) = PDFDOC_80.iter().position(|x| *x == c) {
            0x80 + i as u8
        } else if let Some(i) = PDFDOC_18.iter().position(|x| *x == c) {
            0x18 + i as u8
        } else {
            match u8::try_from(u32::from(c)) {
                Ok(b) if pdfdoc(&[b]).starts_with(c) => b,
                _ => return None,
            }
        };
        differs |= byte >= 0x80 || (0x18..0x20).contains(&byte);
        out.push(byte);
    }
    differs.then_some(out)
}

/// The decoded forms of a value that may be a URI (a link, a file specification, the target of an
/// action, a resource of XMP): percent escapes undone, again until nothing changes (at most
/// six times, for escapes of escapes), each in every reading of its bytes (see
/// [`bytes_texts`]),
/// and `+` read as a space (as in the query of a URL and the headers of a `mailto:` address). Each
/// form is a superset reading; the value as it is is not among them.
pub fn uri_variants(value: &str) -> Vec<String> {
    const URI_ROUNDS: usize = 6;
    let mut out: Vec<String> = Vec::new();
    if !value.contains('%') && !value.contains('+') {
        return out;
    }
    let mut stages: Vec<String> = vec![value.to_owned()];
    let mut frontier: Vec<String> = vec![value.to_owned()];
    for _ in 0..URI_ROUNDS {
        let mut next: Vec<String> = Vec::new();
        for cur in &frontier {
            for t in bytes_texts(&percent_decode(cur)) {
                if !stages.contains(&t) && !next.contains(&t) {
                    next.push(t);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        stages.extend(next.iter().cloned());
        frontier = next;
    }
    for (i, s) in stages.iter().enumerate() {
        if i > 0 {
            out.push(s.clone());
        }
        if s.contains('+') {
            let spaced = s.replace('+', " ");
            out.push(spaced.clone());
            // `+` as a space, then the escapes undone (form encoding: `%2B` stays a plus).
            for decoded in bytes_texts(&percent_decode(&spaced)) {
                if decoded != spaced {
                    out.push(decoded);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out.retain(|s| s != value);
    out
}

/// A text ready to be compared: its key with white space folded, and with it taken out.
struct Keyed {
    folded: String,
    stripped: String,
}

impl Keyed {
    fn new(text: &str) -> Self {
        let k = key(text);
        Keyed {
            folded: fold_space(&k),
            stripped: strip_key(&k),
        }
    }

    /// The offset of the needle in this text (folded form first), if it is there.
    fn find(&self, e: &Entry) -> Option<usize> {
        let folded = if e.key_folded.is_empty() {
            None
        } else {
            self.folded.find(e.key_folded.as_str())
        };
        folded.or_else(|| {
            if e.key_stripped.is_empty() {
                None
            } else {
                self.stripped.find(e.key_stripped.as_str())
            }
        })
    }
}

/// The forms of a text to compare: each language-code reading, and (with `uri`) each decoded URI
/// reading of it.
fn keyed_forms(text: &str, uri: bool) -> Vec<Keyed> {
    let mut raws = vec![text.to_owned()];
    // A string read as PDFDocEncoding may have been written as Latin-1 or Windows-1252.
    if let Some(bytes) = pdfdoc_bytes(text) {
        raws.push(bytes.iter().map(|c| char::from(*c)).collect());
        raws.push(cp1252(&bytes));
    }
    if uri {
        raws.extend(uri_variants(text));
    }
    raws.iter()
        .flat_map(|r| lang_variants(r))
        .map(|r| Keyed::new(&r))
        .collect()
}

impl NeedleSet {
    /// `texts` is a list of (needle index, text). An empty text would match everywhere and is
    /// refused by the caller.
    pub fn new(texts: &[(usize, &str)], features: Features) -> Self {
        NeedleSet {
            entries: texts
                .iter()
                .map(|&(index, text)| {
                    let stripped_text: String =
                        text.chars().filter(|c| !c.is_whitespace()).collect();
                    Entry {
                        index,
                        text: text.to_owned(),
                        patterns: patterns(text, &features),
                        stripped: if stripped_text.is_empty() || stripped_text == text {
                            Vec::new()
                        } else {
                            patterns(&stripped_text, &features)
                        },
                        key_folded: fold_norm(text),
                        key_stripped: strip_norm(text),
                        folded_chars: fold_norm(text).chars().collect(),
                        stripped_chars: strip_norm(text).chars().collect(),
                        cuts: partridge_pdftext::fold::cuts(
                            text,
                            strip_norm(text).chars().count(),
                            &|w| strip_norm(w).chars().count(),
                        ),
                    }
                })
                .collect(),
            features,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn scan(&self, hay: &[u8], offset_base: usize, via: Via, fixed: bool, out: &mut Vec<BufHit>) {
        for e in &self.entries {
            for p in &e.patterns {
                for off in find_all(hay, &p.bytes) {
                    out.push(BufHit {
                        needle: e.index,
                        offset: if fixed {
                            offset_base
                        } else {
                            offset_base + off
                        },
                        form: Form {
                            encoding: p.encoding,
                            via,
                        },
                    });
                }
            }
        }
    }

    /// Searches a buffer: the bytes as they are, and (if on) the decoded bytes of every hex
    /// string and of every literal string that has escapes. `masked` ranges are not scanned for
    /// strings (compressed streams, which have their own layer). Splitting is separate:
    /// [`NeedleSet::search_split`].
    pub fn search(&self, buf: &[u8], masked: &[(usize, usize)]) -> Vec<BufHit> {
        let mut out = Vec::new();
        self.scan(buf, 0, Via::Direct, false, &mut out);
        if self.features.decode_strings {
            for s in strings::extract(buf, masked) {
                let via = match s.kind {
                    StringKind::Literal => continue,
                    StringKind::Escaped => Via::Escaped,
                    StringKind::Hex => Via::Hex,
                };
                self.scan(&s.bytes, s.start, via, true, &mut out);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Searches the strings of each text object joined into one, with nothing between them and
    /// with a space between them.
    pub fn search_split(&self, buf: &[u8]) -> Vec<BufHit> {
        let mut out = Vec::new();
        if !self.features.split_text {
            return out;
        }
        for obj in crate::content::text_chains(buf) {
            self.scan(&obj.joined, obj.offset, Via::Split, true, &mut out);
            self.scan(&obj.spaced, obj.offset, Via::Split, true, &mut out);
            // The same with the white space of the needle taken out: a text that is set letter by
            // letter or word by word without a space between.
            for e in &self.entries {
                for p in &e.stripped {
                    for _ in find_all(&obj.joined, &p.bytes) {
                        out.push(BufHit {
                            needle: e.index,
                            offset: obj.offset,
                            form: Form {
                                encoding: p.encoding,
                                via: Via::Split,
                            },
                        });
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Searches text that a tool printed (Poppler, qpdf): as it is, with white space folded on both
    /// sides (a phrase that the tool broke over two lines). Offsets are byte offsets in `text`;
    /// the folded form reports the offset in the folded text.
    pub fn search_text(&self, text: &str) -> Vec<BufHit> {
        let mut out = Vec::new();
        let folded = fold_space(text);
        // The keys of the text (invisible characters out, NFKC, case folded), of each reading of
        // its language codes and of the URIs in it.
        let keyed = keyed_forms(text, true);
        for e in &self.entries {
            for off in find_all(text.as_bytes(), e.text.as_bytes()) {
                out.push(BufHit {
                    needle: e.index,
                    offset: off,
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Direct,
                    },
                });
            }
            let want = fold_space(&e.text);
            let mut offsets: Vec<usize> = Vec::new();
            if !want.is_empty() {
                offsets.extend(find_all(folded.as_bytes(), want.as_bytes()));
            }
            offsets.extend(keyed.iter().filter_map(|k| k.find(e)));
            for off in offsets {
                out.push(BufHit {
                    needle: e.index,
                    offset: off,
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Folded,
                    },
                });
            }
        }
        // The folded form repeats the direct one, so only the most exact form of a needle is
        // reported.
        out.sort();
        out.dedup();
        let best: Vec<(usize, Via)> = out
            .iter()
            .map(|h| h.needle)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|n| {
                out.iter()
                    .filter(|h| h.needle == n)
                    .map(|h| h.form.via)
                    .min()
                    .map(|v| (n, v))
            })
            .collect();
        out.retain(|h| best.contains(&(h.needle, h.form.via)));
        // The folded forms find the same text: one hit for a needle is enough.
        let mut seen = std::collections::BTreeSet::new();
        out.retain(|h| h.form.via != Via::Folded || seen.insert(h.needle));
        out
    }

    /// Searches text that was read from a content stream through fonts. A [`crate::fonts::GAP`]
    /// is a character the font could not tell. Compared with white space folded and with it
    /// taken out, both sides normalised.
    pub fn search_decoded(&self, text: &[char]) -> Vec<BufHit> {
        self.search_decoded_wild(text).hits
    }

    /// Like [`NeedleSet::search_decoded`], and it also says which needles the text may hold
    /// behind characters that a font could not tell: no hit, but a phrase that would fit if the
    /// gaps were the right letters. The caller must not call such a text clean.
    pub fn search_decoded_wild(&self, text: &[char]) -> DecodedSearch {
        // A character outside every private use area stands for the gap while the text is
        // normalised: private use characters never come out of a font (they are gaps already), so
        // no character of the text can be taken for it.
        let marker = '\u{FDD0}';
        let joined: String = text
            .iter()
            .map(|c| if *c == crate::fonts::GAP { marker } else { *c })
            .collect();
        let back = |s: String| -> Vec<char> {
            s.chars()
                .map(|c| if c == marker { crate::fonts::GAP } else { c })
                .collect()
        };
        let folded = back(fold_norm(&joined));
        let stripped = back(strip_norm(&joined));
        // A word that was hyphenated at the end of a line: the hyphen and the break are gone.
        let dehyphenated = dehyphenate(&folded);
        let dehyphenated_stripped: Vec<char> = dehyphenated
            .iter()
            .copied()
            .filter(|c| !is_blank(*c))
            .collect();
        let mut out = Vec::new();
        let mut possible = Vec::new();
        for e in &self.entries {
            let hits = [
                find_wild(&folded, &e.folded_chars),
                find_wild(&stripped, &e.stripped_chars),
                find_wild(&dehyphenated, &e.folded_chars),
                find_wild(&dehyphenated_stripped, &e.stripped_chars),
            ];
            let mut found = false;
            for off in hits.into_iter().flatten() {
                found = true;
                out.push(BufHit {
                    needle: e.index,
                    offset: off,
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Decoded,
                    },
                });
            }
            if !found
                && (could_match(&folded, &e.folded_chars)
                    || could_match(&stripped, &e.stripped_chars)
                    || could_match(&dehyphenated, &e.folded_chars)
                    || could_match(&dehyphenated_stripped, &e.stripped_chars))
            {
                possible.push(e.index);
            }
        }
        out.sort();
        out.dedup_by_key(|h| h.needle);
        DecodedSearch {
            hits: out,
            possible,
        }
    }

    /// Searches the cells and lines of text read through fonts (see `textdec::Variant::segments`)
    /// for a phrase that runs from the end of one to the start of the next in reading order: a
    /// line or a column break between its words, a word broken with a hyphen at the end of a line,
    /// a word with digits or punctuation broken anywhere. Compared with white space taken out.
    /// `possible` as in [`NeedleSet::search_decoded_wild`].
    pub fn search_across_breaks(&self, segments: &[Span]) -> DecodedSearch {
        let marker = '\u{FDD0}';
        let fold = |raw: &[char]| -> Vec<char> {
            let joined: String = raw
                .iter()
                .map(|c| if *c == crate::fonts::GAP { marker } else { *c })
                .collect();
            strip_norm(&joined)
                .chars()
                .map(|c| if c == marker { crate::fonts::GAP } else { c })
                .collect()
        };
        let segs: Vec<Segment> = segments
            .iter()
            .enumerate()
            .map(|(at, s)| Segment::of(&s.chars, at, &s.next, &fold))
            .collect();
        let mut hits = Vec::new();
        let mut possible = Vec::new();
        for e in &self.entries {
            match split_over(&segs, &e.stripped_chars, &e.cuts) {
                (true, _) => hits.push(BufHit {
                    needle: e.index,
                    offset: 0,
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Decoded,
                    },
                }),
                (false, true) => possible.push(e.index),
                _ => {}
            }
        }
        DecodedSearch { hits, possible }
    }

    /// Searches rich text or XML (`/RC`, XMP): the text with the markup taken out and the
    /// entities decoded, with a tag read as nothing and as a space.
    pub fn search_markup(&self, text: &str) -> Vec<BufHit> {
        let mut out = Vec::new();
        for gap in ["", " "] {
            for h in self.search_text(&strip_markup(text, gap)) {
                out.push(BufHit {
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Markup,
                    },
                    ..h
                });
            }
        }
        // The values of attributes (`rdf:resource`, `href`, `alt`), which the text above leaves
        // out with the tags: entities decoded, and read as URIs too.
        for v in markup_attributes(text) {
            for h in self.search_value(&v) {
                out.push(BufHit {
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Markup,
                    },
                    ..h
                });
            }
        }
        out.sort();
        out.dedup_by_key(|h| h.needle);
        out
    }

    /// Searches a decoded value from the document structure (a string, a name or a key). Text
    /// values are compared as text: as they are, and by their keys (see [`key`]) in each reading
    /// of their language codes and, for a value that may be a URI (any value, since a link, a file
    /// specification, the target of an action or a form are all strings), with its escapes undone
    /// (see [`uri_variants`]); white space folded and taken out. Binary strings are compared as
    /// bytes ([`NeedleSet::search_value_bytes`]).
    pub fn search_value(&self, value: &str) -> Vec<BufHit> {
        let mut out = Vec::new();
        let mut keyed: Option<Vec<Keyed>> = None;
        for e in &self.entries {
            let at = value.find(e.text.as_str()).or_else(|| {
                keyed
                    .get_or_insert_with(|| keyed_forms(value, true))
                    .iter()
                    .find_map(|k| k.find(e))
            });
            if let Some(off) = at {
                out.push(BufHit {
                    needle: e.index,
                    offset: off,
                    form: Form {
                        encoding: Encoding::Utf8,
                        via: Via::Structure,
                    },
                });
            }
        }
        out
    }

    pub fn search_value_bytes(&self, value: &[u8]) -> Vec<BufHit> {
        let mut out = Vec::new();
        self.scan(value, 0, Via::Structure, false, &mut out);
        out.sort();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_overlapping_occurrences() {
        assert_eq!(find_all(b"aaaa", b"aa"), vec![0, 1, 2]);
        assert!(find_all(b"abc", b"abcd").is_empty());
    }

    #[test]
    fn utf16_forms_are_there_only_when_asked() {
        let on = patterns("Aé", &Features::default());
        assert!(on.iter().any(|p| p.encoding == Encoding::Utf16Be));
        assert!(on.iter().any(|p| p.encoding == Encoding::Latin1));
        let off = patterns(
            "Aé",
            &Features {
                utf16: false,
                ..Features::default()
            },
        );
        assert!(!off.iter().any(|p| p.encoding == Encoding::Utf16Be));
    }

    #[test]
    fn hex_and_escaped_strings_are_decoded() {
        let set = NeedleSet::new(&[(0, "SECRET")], Features::default());
        let hits = set.search(b"<< /T <53454352 4554> /U (SEC\\122ET) >>", &[]);
        let vias: Vec<Via> = hits.iter().map(|h| h.form.via).collect();
        assert!(vias.contains(&Via::Hex));
        assert!(vias.contains(&Via::Escaped));
        assert!(!vias.contains(&Via::Direct));
        let off = NeedleSet::new(
            &[(0, "SECRET")],
            Features {
                decode_strings: false,
                ..Features::default()
            },
        );
        assert!(off
            .search(b"<< /T <53454352 4554> /U (SEC\\122ET) >>", &[])
            .is_empty());
    }

    #[test]
    fn folded_text_finds_a_phrase_over_a_line_break() {
        let set = NeedleSet::new(&[(0, "John Smith")], Features::default());
        assert!(set.search_text("ask John\nSmith now").len() == 1);
        assert!(set.search_text("ask John Smyth now").is_empty());
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;
    use crate::fonts::GAP;

    #[test]
    fn a_hyphen_before_a_break_is_taken_out_with_the_break() {
        let t = |s: &str| s.chars().collect::<Vec<char>>();
        let back = |v: Vec<char>| v.into_iter().collect::<String>();
        assert_eq!(back(dehyphenate(&t("Ola Nord- mann"))), "Ola Nordmann");
        // A hyphen inside a word, and at the start of the text, stay.
        assert_eq!(back(dehyphenate(&t("well-known"))), "well-known");
        assert_eq!(back(dehyphenate(&t("- a"))), "- a");
    }

    #[test]
    fn markup_is_taken_out_and_entities_are_decoded() {
        let s = "<p>Smith &amp; <b>Sons</b> &#x45;&#82; &lt;x&gt;</p><![CDATA[<raw>]]>";
        assert_eq!(strip_markup(s, ""), "Smith & Sons ER <x><raw>");
        assert_eq!(strip_markup("a<br/>b", " "), "a b");
        assert_eq!(strip_markup("a & b &unknown; c", ""), "a & b &unknown; c");
    }

    #[test]
    fn a_marked_up_phrase_is_found() {
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        assert_eq!(
            set.search_markup("<p>Ola <span>Nordmann</span></p>").len(),
            1
        );
        assert_eq!(set.search_markup("<p>Ola</p><p>Nordmann</p>").len(), 1);
        assert!(set.search_markup("<p>Ola</p><p>Nils</p>").is_empty());
    }

    #[test]
    fn a_gap_matches_one_character_but_not_most_of_the_phrase() {
        let hay: Vec<char> = "xx Ola\u{FFFD}Nordmann xx".chars().collect();
        let pat: Vec<char> = "Ola Nordmann".chars().collect();
        assert_eq!(find_wild(&hay, &pat), vec![3]);
        let blind = vec![GAP; 12];
        assert!(find_wild(&blind, &pat).is_empty());
    }

    #[test]
    fn a_phrase_that_may_hide_behind_gaps_is_possible_not_found() {
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        let text = |s: &str| -> Vec<char> { s.chars().collect() };
        // All twelve letters unknown: it could be there.
        let blind = vec![GAP; 12];
        assert!(set.search_decoded_wild(&blind).hits.is_empty());
        assert_eq!(set.search_decoded_wild(&blind).possible, [0]);
        // One unknown code after text that does not agree: it cannot be there (a code stands for
        // at most GAP_SPAN characters; two codes could be the whole phrase).
        assert!(set
            .search_decoded_wild(&[text("Quarterly report "), vec![GAP]].concat())
            .possible
            .is_empty());
        // Letters that are known and agree, with gaps for the rest, fit the phrase. (Gaps for
        // most of it: with half the letters known it is a hit.)
        let mut some = text("xy");
        some.extend([GAP; 9]);
        some.extend(text("ann"));
        let r = set.search_decoded_wild(&some);
        assert!(r.hits.is_empty());
        assert_eq!(r.possible, [0]);
        let r = set.search_decoded_wild(&text("Ola N\u{FFFD}\u{FFFD}\u{FFFD}mann"));
        assert_eq!(r.hits.len(), 1);
        // The same without any gap is no match at all.
        assert!(set
            .search_decoded_wild(&text("Ola Nordman"))
            .possible
            .is_empty());
        // A found phrase is a hit, not a possibility.
        let r = set.search_decoded_wild(&text("x Ola Nordmann y"));
        assert_eq!(r.hits.len(), 1);
        assert!(r.possible.is_empty());
        // White space between letters does not matter, and gaps count in the stripped form too.
        let mut spaced = text("O l a ");
        spaced.extend([GAP; 9]);
        assert_eq!(set.search_decoded_wild(&spaced).possible, [0]);
    }

    #[test]
    fn a_gap_counts_in_the_text_with_the_white_space_taken_out() {
        // Letters set one by one, one of them unknown: only the form without spaces fits.
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        let hay: Vec<char> = "O l a N o r \u{FFFD} m a n n".chars().collect();
        assert_eq!(set.search_decoded(&hay).len(), 1);
    }

    #[test]
    fn a_gap_may_stand_for_a_ligature() {
        let set = NeedleSet::new(&[(0, "office")], Features::default());
        // "of" + one unknown code (ffi) + "ce".
        let r = set.search_decoded_wild(&"of\u{FFFD}ce".chars().collect::<Vec<_>>());
        assert_eq!(r.possible, [0]);
    }

    #[test]
    fn decomposed_and_ligature_forms_compare_equal() {
        let set = NeedleSet::new(&[(0, "\u{e5}fi")], Features::default());
        assert_eq!(set.search_decoded(&['a', '\u{30A}', '\u{FB01}']).len(), 1);
        // White space between letters does not hide a phrase.
        let set = NeedleSet::new(&[(0, "SECRET")], Features::default());
        assert_eq!(
            set.search_decoded(&"S E C R E T".chars().collect::<Vec<_>>())
                .len(),
            1
        );
    }
}

#[cfg(test)]
mod normal_form_tests {
    use super::*;

    fn found(value: &str) -> bool {
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        !set.search_value(value).is_empty()
    }

    #[test]
    fn invisible_characters_language_codes_and_case_do_not_hide_a_phrase() {
        for v in [
            "Ola Nord\u{AD}mann",
            "Ola Nord\u{200B}mann",
            "Ola\u{200E} Nord\u{2060}mann\u{FE0F}",
            "\u{FEFF}Ola Nordmann",
            "Ola \u{1B}no\u{1B}Nordmann",
            "Ola \u{1B}nb-NO\u{1B}Nord\u{1B}mann",
            "OLA NORDMANN",
            "ola nordmann",
            "\u{FF2F}la Nordmann",
            "Ola Nord-mann",
            "OlaNordmann",
            // A combining mark after the last letter: decomposed, it cannot take the letter.
            "Ola Nordmann\u{301}",
        ] {
            assert!(found(v), "{v:?}");
        }
        // The escaped span of a language code is taken out, and also read as it is.
        assert!(found("Ola \u{1B}Nordmann\u{1B}"));
        // Other names stay other names.
        for v in ["Ola Nordberg", "Kari Nordmann", "Ola Nord-berg mann"] {
            assert!(!found(v), "{v:?}");
        }
        // The needle is normalised the same way.
        let set = NeedleSet::new(&[(0, "STRASSE")], Features::default());
        assert!(!set.search_value("Hauptstra\u{DF}e").is_empty());
        let set = NeedleSet::new(&[(0, "Ola\u{AD} Nordmann")], Features::default());
        assert!(!set.search_value("ola nordmann").is_empty());
    }

    #[test]
    fn a_phrase_in_an_escaped_uri_is_found() {
        for v in [
            "https://example.invalid/?n=Ola%20Nordmann",
            "https://example.invalid/%4F%6C%61%20%4E%6F%72%64%6D%61%6E%6E",
            "https://example.invalid/Ola%4Eordmann",
            "https://example.invalid/search?q=Ola+Nordmann",
            "mailto:Ola%20Nordmann%20%3Cola@example.invalid%3E",
            "mailto:ola@example.invalid?subject=Ola%2BNordmann",
            "https://example.invalid/?n=Ola%2520Nordmann",
            "https://example.invalid/?n=Ola%252520Nordmann",
            // Five escapes deep.
            "https://example.invalid/?n=Ola%2525252520Nordmann",
        ] {
            assert!(found(v), "{v:?}");
        }
        let set = NeedleSet::new(&[(0, "Ola Nordm\u{e5}nn")], Features::default());
        assert!(!set
            .search_value("https://example.invalid/?n=Ola%20Nordm%E5nn")
            .is_empty());
        // Windows-1252 escaped: an apostrophe of a word processor.
        let set = NeedleSet::new(&[(0, "Ola O\u{2019}Brien")], Features::default());
        assert!(!set
            .search_value("https://example.invalid/?n=Ola%20O%92Brien")
            .is_empty());
        assert!(!found("https://example.invalid/?n=Ola%20Nordberg"));
        assert_eq!(uri_variants("plain"), Vec::<String>::new());
        assert_eq!(
            uri_variants("a%2541"),
            vec!["a%41".to_owned(), "aA".to_owned()]
        );
    }

    #[test]
    fn a_string_read_as_pdfdocencoding_is_also_read_as_latin1_and_windows_1252() {
        // `<4F6C61A04E6F72646D616E6E>`: qpdf reads 0xA0 as a euro sign; Latin-1 as a no-break
        // space.
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        assert!(!set.search_value("Ola\u{20AC}Nordmann").is_empty());
        // 0x92: PDFDocEncoding gives a trade mark sign, Windows-1252 an apostrophe.
        let set = NeedleSet::new(&[(0, "O\u{2019}Brien")], Features::default());
        assert!(!set.search_value("O\u{2122}Brien").is_empty());
        assert_eq!(pdfdoc_bytes("plain"), None);
        assert_eq!(pdfdoc_bytes("a\u{20AC}"), Some(vec![b'a', 0xA0]));
        assert_eq!(pdfdoc_bytes("\u{2020}"), Some(vec![0x81]));
        assert_eq!(pdfdoc_bytes("a\u{2C7}"), Some(vec![b'a', 0x19]));
        // A C1 control is no character of PDFDocEncoding.
        assert_eq!(pdfdoc_bytes("a\u{80}\u{20AC}"), None);
        assert_eq!(pdfdoc_bytes("\u{4E00}\u{20AC}"), None);
        assert_eq!(cp1252(&[0x80, 0x92, 0x41]), "\u{20AC}\u{2019}A");
    }

    #[test]
    fn attributes_of_markup_are_read() {
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        let xmp = "<rdf:li rdf:resource=\"https://example.invalid/Ola%20Nordmann\"/>";
        assert!(!set.search_markup(xmp).is_empty());
        let xmp = "<x a='Ola&#32;Nordmann'/>";
        assert!(!set.search_markup(xmp).is_empty());
        assert_eq!(
            markup_attributes("<a href=\"x&amp;y\" b='z'>t</a>"),
            ["x&y", "z"]
        );
    }

    #[test]
    fn bytes_are_read_in_each_encoding_of_text() {
        let forms = text_forms(b"\xFE\xFF\x00O\x00l\x00a");
        assert!(forms.iter().any(|f| f == "Ola"), "{forms:?}");
        let forms = text_forms(b"Nord\xADmann");
        assert!(forms.iter().any(|f| f == "Nord\u{AD}mann"), "{forms:?}");
        // PDFDocEncoding, as PDFium reads a name: 0x95 is Ł, 0x90 a right single quote.
        let forms = text_forms(b"\x95ukasz O\x90Brien");
        assert!(
            forms.iter().any(|f| f == "\u{141}ukasz O\u{2019}Brien"),
            "{forms:?}"
        );
        // A URI with one byte that is no UTF-8: the other bytes are still read as UTF-8.
        let v = uri_variants("https://example.invalid/?a=%FF&n=%C3%85se%20Nordmann");
        assert!(v.iter().any(|s| s.contains("\u{C5}se Nordmann")), "{v:?}");
        // Control characters inside a word are invisible.
        let set = NeedleSet::new(&[(0, "Ola Nordmann")], Features::default());
        for v in [
            "Ola Nord\u{7}mann",
            "Ola Nord\u{0}mann",
            "Ola\u{1F} Nordmann",
        ] {
            assert!(!set.search_value(v).is_empty(), "{v:?}");
        }
    }
}
