//! Searching a buffer for a text in the encodings that PDF files use.

use std::fmt;

use unicode_normalization::UnicodeNormalization;

use crate::strings::{self, StringKind};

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

/// Offsets of every (also overlapping) occurrence of `pat` in `hay`.
pub fn find_all(hay: &[u8], pat: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if pat.is_empty() || hay.len() < pat.len() {
        return out;
    }
    let first = pat[0];
    let last_start = hay.len() - pat.len();
    let mut i = 0;
    while i <= last_start {
        match hay[i..=last_start].iter().position(|&b| b == first) {
            Some(p) => {
                i += p;
                if &hay[i..i + pat.len()] == pat {
                    out.push(i);
                }
                i += 1;
            }
            None => break,
        }
    }
    out
}

/// All white space folded to one space, and the ends trimmed.
pub fn fold_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text in NFKC form: ligatures and compatibility forms become plain letters, and a letter
/// with a combining mark becomes one character, so that NFC and NFD forms compare equal.
pub fn norm(text: &str) -> String {
    text.nfkc().collect()
}

/// White space: what separates words.
fn is_blank(c: char) -> bool {
    c.is_whitespace()
}

/// Characters that a reader does not show, which can sit inside a word without changing what is
/// seen: the format characters of Unicode (category Cf: the soft hyphen, zero-width space and
/// joiners, bidirectional marks, the word joiner, the byte order mark, invisible operators, tags),
/// variation selectors, the other default-ignorable code points, and the control characters other
/// than white space (C0 except tab, line feed, vertical tab, form feed and carriage return; DEL; C1
/// except next line), the escape character that opens and closes a language code of a PDF text
/// string among them. They are taken out of the needle and of every text before the two are
/// compared.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00..=0x08
            | 0x0E..=0x1F
            | 0x7F..=0x84
            | 0x86..=0x9F
            | 0xAD
            | 0x34F
            | 0x600..=0x605
            | 0x61C
            | 0x6DD
            | 0x70F
            | 0x890..=0x891
            | 0x8E2
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// Full case folding of one character, as far as it differs from lower case for text that has
/// been through NFKC: `ß` is `ss`, a final sigma is a sigma.
fn fold_case(c: char, out: &mut String) {
    match c {
        '\u{DF}' | '\u{1E9E}' => out.push_str("ss"),
        '\u{3C2}' => out.push('\u{3C3}'),
        _ => out.extend(c.to_lowercase()),
    }
}

/// The form in which texts are compared: invisible characters taken out, NFKC, case folded, and
/// then decomposed, so that a letter with a combining mark next to the phrase cannot hide it
/// (two texts that are equal under NFKC and case folding have equal keys). The same function is
/// applied to the needle and to every text that is searched.
pub fn key(text: &str) -> String {
    let visible: String = text.chars().filter(|c| !is_invisible(*c)).collect();
    let mut folded = String::with_capacity(visible.len());
    for c in visible.nfkc() {
        fold_case(c, &mut folded);
    }
    folded.nfkd().filter(|c| !is_invisible(*c)).collect()
}

/// The key, with all white space folded to one space.
pub fn fold_norm(text: &str) -> String {
    fold_space(&key(text))
}

/// The key, with all white space taken out, and the hyphens that join two letters or digits (a
/// word broken with a hyphen, a soft hyphen drawn as the hyphen glyph, as WinAnsiEncoding draws
/// its code 255 octal).
pub fn strip_norm(text: &str) -> String {
    strip_key(&key(text))
}

/// [`strip_norm`] of a text that is a key already.
fn strip_key(k: &str) -> String {
    let chars: Vec<char> = k.chars().filter(|c| !is_blank(*c)).collect();
    let mut out = String::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        let joins = matches!(c, '-' | '\u{2010}')
            && i > 0
            && chars[i - 1].is_alphanumeric()
            && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
        if !joins {
            out.push(*c);
        }
    }
    out
}

/// A text string of PDF may carry a language code between two escape characters (ISO 32000-1,
/// 7.9.2.2), which readers drop. The forms of `text` to search: as it is (the escape characters
/// are invisible to [`key`]) and, when it has escapes, with each escaped span taken out.
pub fn lang_variants(text: &str) -> Vec<String> {
    let mut out = vec![text.to_owned()];
    if text.contains('\u{1B}') {
        let mut dropped = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(p) = rest.find('\u{1B}') {
            dropped.push_str(&rest[..p]);
            let after = &rest[p + 1..];
            match after.find('\u{1B}') {
                Some(q) => rest = &after[q + 1..],
                None => rest = after,
            }
        }
        dropped.push_str(rest);
        out.push(dropped);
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
/// that are no UTF-8 replaced (what a browser makes of a parameter), Latin-1, and PDFDocEncoding.
fn bytes_texts(b: &[u8]) -> Vec<String> {
    match std::str::from_utf8(b) {
        Ok(s) => vec![s.to_owned()],
        Err(_) => {
            let mut v = vec![
                String::from_utf8_lossy(b).into_owned(),
                b.iter().map(|c| char::from(*c)).collect(),
                pdfdoc(b),
            ];
            v.dedup();
            v
        }
    }
}

/// The decoded forms of a value that may be a URI (a link, a file specification, the target of an
/// action, a resource of XMP): percent escapes undone, again until nothing changes (at most three
/// times, for an escape of an escape), each in every reading of its bytes (see [`bytes_texts`]),
/// and `+` read as a space (as in the query of a URL and the headers of a `mailto:` address). Each
/// form is a superset reading; the value as it is is not among them.
pub fn uri_variants(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if !value.contains('%') && !value.contains('+') {
        return out;
    }
    let mut stages: Vec<String> = vec![value.to_owned()];
    let mut frontier: Vec<String> = vec![value.to_owned()];
    for _ in 0..3 {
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
    if uri {
        raws.extend(uri_variants(text));
    }
    raws.iter()
        .flat_map(|r| lang_variants(r))
        .map(|r| Keyed::new(&r))
        .collect()
}

/// The text with every hyphen that is followed by a space (a line break) taken out together with
/// the space.
pub fn dehyphenate(text: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == '-' && text.get(i + 1) == Some(&' ') && !out.is_empty() {
            i += 2;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// Offsets where `pat` is in `hay`; a [`crate::fonts::GAP`] in `hay` stands for any one
/// character. At least half of the characters of `pat` must be matched by real characters, so
/// that text of which the font tells nothing is not a match for everything.
pub fn find_wild(hay: &[char], pat: &[char]) -> Vec<usize> {
    let mut out = Vec::new();
    if pat.is_empty() || hay.len() < pat.len() {
        return out;
    }
    for i in 0..=hay.len() - pat.len() {
        let mut real = 0usize;
        let mut ok = true;
        for (h, p) in hay[i..i + pat.len()].iter().zip(pat) {
            if h == p {
                real += 1;
            } else if *h != crate::fonts::GAP {
                ok = false;
                break;
            }
        }
        if ok && real * 2 >= pat.len() && real > 0 {
            out.push(i);
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

/// How many characters one code that a font cannot map may stand for, at most (a ligature such as
/// "ffi" is one code and three characters; a code that draws nothing is none).
pub const GAP_SPAN: usize = 3;

/// Whether `pat` could be in `hay`, if every [`crate::fonts::GAP`] stood for 0 to [`GAP_SPAN`]
/// characters of the pattern. It is false when there is no gap. This is what decides between
/// "the text does not hold the phrase" and "the text may hold it, but a font hides it".
pub fn could_match(hay: &[char], pat: &[char]) -> bool {
    if pat.is_empty() {
        return false;
    }
    let p = pat.len();
    // A match that uses a gap lies near it: look at the stretches around the gaps.
    let mut windows: Vec<(usize, usize)> = Vec::new();
    for (g, c) in hay.iter().enumerate() {
        if *c != crate::fonts::GAP {
            continue;
        }
        let (lo, hi) = (g.saturating_sub(p), (g + p + 1).min(hay.len()));
        match windows.last_mut() {
            Some(w) if lo <= w.1 => w.1 = w.1.max(hi),
            _ => windows.push((lo, hi)),
        }
    }
    let mut state = vec![false; p + 1];
    let mut next = vec![false; p + 1];
    for (lo, hi) in windows {
        state.iter_mut().for_each(|x| *x = false);
        for &h in &hay[lo..hi] {
            next.iter_mut().for_each(|x| *x = false);
            next[0] = true;
            for j in 0..p {
                if !(state[j] || j == 0) {
                    continue;
                }
                if h == crate::fonts::GAP {
                    for k in 0..=GAP_SPAN {
                        if j + k <= p {
                            next[j + k] = true;
                        }
                    }
                } else if pat[j] == h {
                    next[j + 1] = true;
                }
            }
            if next[p] {
                return true;
            }
            std::mem::swap(&mut state, &mut next);
        }
    }
    false
}

/// The text of rich text or XML: tags taken out (replaced by `gap`), entities decoded.
pub fn strip_markup(s: &str, gap: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").unwrap_or(body.len());
            out.push_str(&body[..end]);
            rest = body.get(end + 3..).unwrap_or("");
        } else if c == '<' {
            match rest.find('>') {
                Some(e) => {
                    out.push_str(gap);
                    rest = &rest[e + 1..];
                }
                None => {
                    out.push_str(rest);
                    break;
                }
            }
        } else if c == '&' {
            let semi = rest
                .char_indices()
                .take(12)
                .find(|(_, ch)| *ch == ';')
                .map(|(i, _)| i);
            match semi.and_then(|e| entity(&rest[1..e]).map(|d| (d, e))) {
                Some((d, e)) => {
                    out.push(d);
                    rest = &rest[e + 1..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The values of the attributes in the tags of rich text or XML, with entities decoded.
pub fn markup_attributes(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        let tag = &rest[lt + 1..];
        let end = tag.find('>').unwrap_or(tag.len());
        let mut body = &tag[..end];
        while let Some(eq) = body.find('=') {
            let after = body[eq + 1..].trim_start();
            let Some(q) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
                body = &body[eq + 1..];
                continue;
            };
            let inner = &after[1..];
            let close = inner.find(q).unwrap_or(inner.len());
            let v = strip_markup(&inner[..close], "");
            if !v.is_empty() {
                out.push(v);
            }
            body = inner.get(close + 1..).unwrap_or("");
        }
        rest = tag.get(end + 1..).unwrap_or("");
    }
    out
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{A0}'),
        _ => {
            let n = name.strip_prefix('#')?;
            let v = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(v)
        }
    }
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
        // Two unknown letters after text that does not agree: it cannot be there.
        assert!(set
            .search_decoded_wild(&[text("Quarterly report "), vec![GAP, GAP]].concat())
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
        ] {
            assert!(found(v), "{v:?}");
        }
        assert!(!found("https://example.invalid/?n=Ola%20Nordberg"));
        assert_eq!(uri_variants("plain"), Vec::<String>::new());
        assert_eq!(
            uri_variants("a%2541"),
            vec!["a%41".to_owned(), "aA".to_owned()]
        );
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
