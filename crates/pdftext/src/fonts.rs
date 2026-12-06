//! Fonts: how the bytes of a shown string become characters. This is what a reader does to show
//! text, and what the byte layers cannot do: a CID font with `/Identity-H` writes glyph codes,
//! and a simple font with `/Differences` or WinAnsi or MacRoman writes single bytes that are not
//! Latin-1. The decoders here read `ToUnicode` maps, the encodings of simple fonts, and glyph names.
//!
//! A byte that has no known character becomes U+FFFD, and so does a character that a font maps into
//! a private use area (such a map does not say what the glyph shows). The search treats it as a
//! gap that may stand for a few characters, and a phrase that a gap could hide is "could not check".
//! A font that cannot be decoded at all (`Mapper::Unknown`) is reported to the caller, who must say
//! that the text was not checked.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::OnceLock;

use crate::pdfobj::{Doc, Obj};

pub const GAP: char = '\u{FFFD}';

/// Whether a character is in a private use area (U+E000 to U+F8FF, planes 15 and 16). A font that
/// maps a glyph there says nothing about what the glyph shows: symbolic TrueType fonts do it for
/// every letter.
pub fn is_private_use(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}')
}

/// The character a font gave for a code, or [`GAP`] when it is in a private use area: such a
/// mapping is not trusted text.
pub fn trusted(c: char) -> char {
    if is_private_use(c) {
        GAP
    } else {
        c
    }
}

// ---------------------------------------------------------------------------------------------
// Glyph names and the single-byte encodings.

const ASCII_NAMES: [&str; 33] = [
    "space",
    "exclam",
    "quotedbl",
    "numbersign",
    "dollar",
    "percent",
    "ampersand",
    "quotesingle",
    "parenleft",
    "parenright",
    "asterisk",
    "plus",
    "comma",
    "hyphen",
    "period",
    "slash",
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "colon",
    "semicolon",
    "less",
    "equal",
    "greater",
    "question",
    "at",
];

const ASCII_AFTER_Z: [&str; 6] = [
    "bracketleft",
    "backslash",
    "bracketright",
    "asciicircum",
    "underscore",
    "grave",
];

const ASCII_AFTER_LOWER_Z: [&str; 4] = ["braceleft", "bar", "braceright", "asciitilde"];

/// Glyph names of 0xA1 to 0xFF in Latin-1 order.
const LATIN1_NAMES: [&str; 95] = [
    "exclamdown",
    "cent",
    "sterling",
    "currency",
    "yen",
    "brokenbar",
    "section",
    "dieresis",
    "copyright",
    "ordfeminine",
    "guillemotleft",
    "logicalnot",
    "sfthyphen",
    "registered",
    "macron",
    "degree",
    "plusminus",
    "twosuperior",
    "threesuperior",
    "acute",
    "mu",
    "paragraph",
    "periodcentered",
    "cedilla",
    "onesuperior",
    "ordmasculine",
    "guillemotright",
    "onequarter",
    "onehalf",
    "threequarters",
    "questiondown",
    "Agrave",
    "Aacute",
    "Acircumflex",
    "Atilde",
    "Adieresis",
    "Aring",
    "AE",
    "Ccedilla",
    "Egrave",
    "Eacute",
    "Ecircumflex",
    "Edieresis",
    "Igrave",
    "Iacute",
    "Icircumflex",
    "Idieresis",
    "Eth",
    "Ntilde",
    "Ograve",
    "Oacute",
    "Ocircumflex",
    "Otilde",
    "Odieresis",
    "multiply",
    "Oslash",
    "Ugrave",
    "Uacute",
    "Ucircumflex",
    "Udieresis",
    "Yacute",
    "Thorn",
    "germandbls",
    "agrave",
    "aacute",
    "acircumflex",
    "atilde",
    "adieresis",
    "aring",
    "ae",
    "ccedilla",
    "egrave",
    "eacute",
    "ecircumflex",
    "edieresis",
    "igrave",
    "iacute",
    "icircumflex",
    "idieresis",
    "eth",
    "ntilde",
    "ograve",
    "oacute",
    "ocircumflex",
    "otilde",
    "odieresis",
    "divide",
    "oslash",
    "ugrave",
    "uacute",
    "ucircumflex",
    "udieresis",
    "yacute",
    "thorn",
    "ydieresis",
];

/// Names outside ASCII and Latin-1, as `name:HEX`.
const EXTRA_NAMES: &str =
    "Euro:20AC quotesinglbase:201A florin:192 quotedblbase:201E ellipsis:2026 \
dagger:2020 daggerdbl:2021 circumflex:2C6 perthousand:2030 Scaron:160 guilsinglleft:2039 OE:152 \
Zcaron:17D quoteleft:2018 quoteright:2019 quotedblleft:201C quotedblright:201D bullet:2022 \
endash:2013 emdash:2014 tilde:2DC trademark:2122 scaron:161 guilsinglright:203A oe:153 zcaron:17E \
Ydieresis:178 fi:FB01 fl:FB02 ff:FB00 ffi:FB03 ffl:FB04 f_i:FB01 f_l:FB02 f_f:FB00 f_f_i:FB03 \
f_f_l:FB04 fraction:2044 dotlessi:131 Lslash:141 lslash:142 breve:2D8 dotaccent:2D9 ring:2DA \
hungarumlaut:2DD ogonek:2DB caron:2C7 nbspace:A0 nonbreakingspace:A0 Delta:2206 Omega:2126 \
notequal:2260 infinity:221E lessequal:2264 greaterequal:2265 partialdiff:2202 summation:2211 \
product:220F pi:3C0 integral:222B radical:221A approxequal:2248 lozenge:25CA apple:F8FF \
minus:2212 middot:B7 hyphenminus:2D uni00A0:A0 Abreve:102 abreve:103 Aogonek:104 aogonek:105 \
Cacute:106 cacute:107 Ccaron:10C ccaron:10D Dcaron:10E dcaron:10F Dcroat:110 dcroat:111 \
Eogonek:118 eogonek:119 Ecaron:11A ecaron:11B Gbreve:11E gbreve:11F Idotaccent:130 Nacute:143 \
nacute:144 Ncaron:147 ncaron:148 Odblacute:150 odblacute:151 Racute:154 racute:155 Rcaron:158 \
rcaron:159 Sacute:15A sacute:15B Scedilla:15E scedilla:15F Tcaron:164 tcaron:165 Uring:16E \
uring:16F Udblacute:170 udblacute:171 Zacute:179 zacute:17A Zdotaccent:17B zdotaccent:17C \
afii10017:410 afii61352:2116";

fn glyph_map() -> &'static HashMap<String, char> {
    static MAP: OnceLock<HashMap<String, char>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for (i, n) in ASCII_NAMES.iter().enumerate() {
            m.insert((*n).to_owned(), char::from(0x20 + i as u8));
        }
        for c in 'A'..='Z' {
            m.insert(c.to_string(), c);
        }
        for (i, n) in ASCII_AFTER_Z.iter().enumerate() {
            m.insert((*n).to_owned(), char::from(0x5B + i as u8));
        }
        for c in 'a'..='z' {
            m.insert(c.to_string(), c);
        }
        for (i, n) in ASCII_AFTER_LOWER_Z.iter().enumerate() {
            m.insert((*n).to_owned(), char::from(0x7B + i as u8));
        }
        for (i, n) in LATIN1_NAMES.iter().enumerate() {
            m.insert((*n).to_owned(), char::from(0xA1 + i as u8));
        }
        for item in EXTRA_NAMES.split_whitespace() {
            if let Some((n, h)) = item.split_once(':') {
                if let Some(c) = u32::from_str_radix(h, 16).ok().and_then(char::from_u32) {
                    m.insert(n.to_owned(), c);
                }
            }
        }
        m
    })
}

/// The characters of a glyph name, as the Adobe Glyph List specification maps a name (and as
/// Poppler and pdfminer read it): everything from the first period on is dropped (`a.alt` is `a`);
/// a name the list has is its character; a name with underscores is a ligature, each of its
/// components mapped in turn (`f_f_i`, `O_l_a`); a component `uniXXXX...` is every group of four
/// hexadecimal digits (`uni004F006C0061` is "Ola"), and `uXXXX` to `uXXXXXX` is one character.
/// A component that none of these rules maps is a [`GAP`] among the others; a name none of whose
/// components is mapped has no characters (`g12`, `cid34`): `None`.
pub fn glyph_chars(name: &str) -> Option<Vec<char>> {
    let base = name.split('.').next().unwrap_or(name);
    if base.is_empty() {
        return None;
    }
    if let Some(c) = glyph_map().get(base) {
        return Some(vec![*c]);
    }
    if !base.contains('_') {
        return glyph_component(base);
    }
    let mut out = Vec::new();
    for part in base.split('_') {
        match glyph_component(part) {
            Some(cs) => out.extend(cs),
            None => out.push(GAP),
        }
    }
    if out.iter().all(|c| *c == GAP) {
        None
    } else {
        Some(out)
    }
}

/// The characters of one component of a glyph name (see [`glyph_chars`]).
fn glyph_component(part: &str) -> Option<Vec<char>> {
    if let Some(c) = glyph_map().get(part) {
        return Some(vec![*c]);
    }
    let unicode = |h: &str| -> Option<char> {
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        if (0xD800..=0xDFFF).contains(&v) {
            return None;
        }
        char::from_u32(v)
    };
    if let Some(h) = part.strip_prefix("uni") {
        if !h.is_empty() && h.len() % 4 == 0 && h.is_ascii() {
            return (0..h.len())
                .step_by(4)
                .map(|i| unicode(&h[i..i + 4]))
                .collect();
        }
    }
    if let Some(h) = part.strip_prefix('u') {
        if (4..=6).contains(&h.len()) && h.is_ascii() {
            return unicode(h).map(|c| vec![c]);
        }
    }
    None
}

/// What a code of a simple font shows in the table of its encoding: the characters of its glyph
/// (one for the Latin encodings; a glyph name may stand for several), or `None` where nothing is
/// known (a gap).
pub type Slot = Option<Box<[char]>>;

/// The table of an encoding as [`Slot`]s.
pub fn slots(table: Vec<Option<char>>) -> Vec<Slot> {
    table
        .into_iter()
        .map(|c| c.map(|c| vec![c].into_boxed_slice()))
        .collect()
}

/// The slot of a glyph name: its characters, or `None`.
fn name_slot(name: &str) -> Slot {
    glyph_chars(name).map(Vec::into_boxed_slice)
}

/// Appends what a slot shows: its characters (each one [`trusted`]), or a [`GAP`].
fn push_slot(out: &mut Vec<char>, slot: &Slot) {
    match slot {
        Some(cs) => out.extend(cs.iter().map(|c| trusted(*c))),
        None => out.push(GAP),
    }
}

const WIN_80: [Option<char>; 32] = [
    Some('\u{20AC}'),
    Some('\u{2022}'),
    Some('\u{201A}'),
    Some('\u{0192}'),
    Some('\u{201E}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02C6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    Some('\u{2022}'),
    Some('\u{017D}'),
    Some('\u{2022}'),
    Some('\u{2022}'),
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02DC}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203A}'),
    Some('\u{0153}'),
    Some('\u{2022}'),
    Some('\u{017E}'),
    Some('\u{0178}'),
];

/// MacRomanEncoding, 0x80 to 0xFF (as the PDF reference defines it).
const MAC_HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄¤‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{F8FF}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";

/// StandardEncoding above ASCII, as (code, character).
const STANDARD_HIGH: &[(u8, char)] = &[
    (0xA1, '¡'),
    (0xA2, '¢'),
    (0xA3, '£'),
    (0xA4, '\u{2044}'),
    (0xA5, '¥'),
    (0xA6, 'ƒ'),
    (0xA7, '§'),
    (0xA8, '¤'),
    (0xA9, '\''),
    (0xAA, '“'),
    (0xAB, '«'),
    (0xAC, '‹'),
    (0xAD, '›'),
    (0xAE, 'ﬁ'),
    (0xAF, 'ﬂ'),
    (0xB1, '–'),
    (0xB2, '†'),
    (0xB3, '‡'),
    (0xB4, '·'),
    (0xB6, '¶'),
    (0xB7, '•'),
    (0xB8, '‚'),
    (0xB9, '„'),
    (0xBA, '”'),
    (0xBB, '»'),
    (0xBC, '…'),
    (0xBD, '‰'),
    (0xBF, '¿'),
    (0xC1, '`'),
    (0xC2, '´'),
    (0xC3, 'ˆ'),
    (0xC4, '˜'),
    (0xC5, '¯'),
    (0xC6, '˘'),
    (0xC7, '˙'),
    (0xC8, '¨'),
    (0xCA, '˚'),
    (0xCB, '¸'),
    (0xCD, '˝'),
    (0xCE, '˛'),
    (0xCF, 'ˇ'),
    (0xD0, '—'),
    (0xE1, 'Æ'),
    (0xE3, 'ª'),
    (0xE8, 'Ł'),
    (0xE9, 'Ø'),
    (0xEA, 'Œ'),
    (0xEB, 'º'),
    (0xF1, 'æ'),
    (0xF5, 'ı'),
    (0xF8, 'ł'),
    (0xF9, 'ø'),
    (0xFA, 'œ'),
    (0xFB, 'ß'),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    WinAnsi,
    MacRoman,
    Standard,
}

fn ascii(code: u8) -> Option<char> {
    (0x20..=0x7E).contains(&code).then(|| char::from(code))
}

/// The codes of the Symbol font's built-in encoding that are not ASCII as they are (Adobe's
/// `symbol.txt`), as (code, Unicode). Codes of glyph parts map to the private use area, which reads
/// as a gap.
const SYMBOL_CODES: [(u8, u32); 156] = [
    (0x22, 0x2200),
    (0x24, 0x2203),
    (0x27, 0x220B),
    (0x2A, 0x2217),
    (0x2D, 0x2212),
    (0x40, 0x2245),
    (0x41, 0x391),
    (0x42, 0x392),
    (0x43, 0x3A7),
    (0x44, 0x394),
    (0x45, 0x395),
    (0x46, 0x3A6),
    (0x47, 0x393),
    (0x48, 0x397),
    (0x49, 0x399),
    (0x4A, 0x3D1),
    (0x4B, 0x39A),
    (0x4C, 0x39B),
    (0x4D, 0x39C),
    (0x4E, 0x39D),
    (0x4F, 0x39F),
    (0x50, 0x3A0),
    (0x51, 0x398),
    (0x52, 0x3A1),
    (0x53, 0x3A3),
    (0x54, 0x3A4),
    (0x55, 0x3A5),
    (0x56, 0x3C2),
    (0x57, 0x3A9),
    (0x58, 0x39E),
    (0x59, 0x3A8),
    (0x5A, 0x396),
    (0x5C, 0x2234),
    (0x5E, 0x22A5),
    (0x60, 0xF8E5),
    (0x61, 0x3B1),
    (0x62, 0x3B2),
    (0x63, 0x3C7),
    (0x64, 0x3B4),
    (0x65, 0x3B5),
    (0x66, 0x3C6),
    (0x67, 0x3B3),
    (0x68, 0x3B7),
    (0x69, 0x3B9),
    (0x6A, 0x3D5),
    (0x6B, 0x3BA),
    (0x6C, 0x3BB),
    (0x6D, 0x3BC),
    (0x6E, 0x3BD),
    (0x6F, 0x3BF),
    (0x70, 0x3C0),
    (0x71, 0x3B8),
    (0x72, 0x3C1),
    (0x73, 0x3C3),
    (0x74, 0x3C4),
    (0x75, 0x3C5),
    (0x76, 0x3D6),
    (0x77, 0x3C9),
    (0x78, 0x3BE),
    (0x79, 0x3C8),
    (0x7A, 0x3B6),
    (0x7E, 0x223C),
    (0xA0, 0x20AC),
    (0xA1, 0x3D2),
    (0xA2, 0x2032),
    (0xA3, 0x2264),
    (0xA4, 0x2044),
    (0xA5, 0x221E),
    (0xA6, 0x192),
    (0xA7, 0x2663),
    (0xA8, 0x2666),
    (0xA9, 0x2665),
    (0xAA, 0x2660),
    (0xAB, 0x2194),
    (0xAC, 0x2190),
    (0xAD, 0x2191),
    (0xAE, 0x2192),
    (0xAF, 0x2193),
    (0xB0, 0xB0),
    (0xB1, 0xB1),
    (0xB2, 0x2033),
    (0xB3, 0x2265),
    (0xB4, 0xD7),
    (0xB5, 0x221D),
    (0xB6, 0x2202),
    (0xB7, 0x2022),
    (0xB8, 0xF7),
    (0xB9, 0x2260),
    (0xBA, 0x2261),
    (0xBB, 0x2248),
    (0xBC, 0x2026),
    (0xBD, 0xF8E6),
    (0xBE, 0xF8E7),
    (0xBF, 0x21B5),
    (0xC0, 0x2135),
    (0xC1, 0x2111),
    (0xC2, 0x211C),
    (0xC3, 0x2118),
    (0xC4, 0x2297),
    (0xC5, 0x2295),
    (0xC6, 0x2205),
    (0xC7, 0x2229),
    (0xC8, 0x222A),
    (0xC9, 0x2283),
    (0xCA, 0x2287),
    (0xCB, 0x2284),
    (0xCC, 0x2282),
    (0xCD, 0x2286),
    (0xCE, 0x2208),
    (0xCF, 0x2209),
    (0xD0, 0x2220),
    (0xD1, 0x2207),
    (0xD2, 0xF6DA),
    (0xD3, 0xF6D9),
    (0xD4, 0xF6DB),
    (0xD5, 0x220F),
    (0xD6, 0x221A),
    (0xD7, 0x22C5),
    (0xD8, 0xAC),
    (0xD9, 0x2227),
    (0xDA, 0x2228),
    (0xDB, 0x21D4),
    (0xDC, 0x21D0),
    (0xDD, 0x21D1),
    (0xDE, 0x21D2),
    (0xDF, 0x21D3),
    (0xE0, 0x25CA),
    (0xE1, 0x2329),
    (0xE2, 0xF8E8),
    (0xE3, 0xF8E9),
    (0xE4, 0xF8EA),
    (0xE5, 0x2211),
    (0xE6, 0xF8EB),
    (0xE7, 0xF8EC),
    (0xE8, 0xF8ED),
    (0xE9, 0xF8EE),
    (0xEA, 0xF8EF),
    (0xEB, 0xF8F0),
    (0xEC, 0xF8F1),
    (0xED, 0xF8F2),
    (0xEE, 0xF8F3),
    (0xEF, 0xF8F4),
    (0xF1, 0x232A),
    (0xF2, 0x222B),
    (0xF3, 0x2320),
    (0xF4, 0xF8F5),
    (0xF5, 0x2321),
    (0xF6, 0xF8F6),
    (0xF7, 0xF8F7),
    (0xF8, 0xF8F8),
    (0xF9, 0xF8F9),
    (0xFA, 0xF8FA),
    (0xFB, 0xF8FB),
    (0xFC, 0xF8FC),
    (0xFD, 0xF8FD),
    (0xFE, 0xF8FE),
];

/// The built-in encoding of the Symbol font or of ZapfDingbats (Adobe's `symbol.txt` and
/// `zdingbat.txt`), for a font of that name (a subset prefix, a style after a comma or a hyphen,
/// and the `MT`/`ITC` endings aside). `None` for any other font.
pub fn symbol_encoding(base_font: &str) -> Option<Vec<Option<char>>> {
    let name =
        base_font.split_once('+').map_or(
            base_font,
            |(tag, rest)| if tag.len() == 6 { rest } else { base_font },
        );
    let family = name.split([',', '-']).next().unwrap_or(name);
    let mut t: Vec<Option<char>> = vec![None; 256];
    match family {
        "Symbol" | "SymbolMT" => {
            for code in 0x20..=0x7Eu8 {
                t[usize::from(code)] = Some(char::from(code));
            }
            for (code, u) in SYMBOL_CODES {
                t[usize::from(code)] = char::from_u32(u);
            }
        }
        "ZapfDingbats" | "ZapfDingbatsITC" | "Dingbats" => {
            t[0x20] = Some(' ');
            for code in 0x21..=0x7Eu32 {
                let u = match code {
                    0x25 => 0x260E,
                    0x2A => 0x261B,
                    0x2B => 0x261E,
                    0x48 => 0x2605,
                    0x6C => 0x25CF,
                    0x6E => 0x25A0,
                    0x73 => 0x25B2,
                    0x74 => 0x25BC,
                    0x75 => 0x25C6,
                    0x77 => 0x25D7,
                    c => 0x2700 + (c - 0x20),
                };
                t[code as usize] = char::from_u32(u);
            }
            for code in 0x80..=0x8Du32 {
                t[code as usize] = char::from_u32(0x2768 + (code - 0x80));
            }
            let high: [(u32, u32, u32); 7] = [
                (0xA1, 0xA7, 0x2761),
                (0xAC, 0xB5, 0x2460),
                (0xB6, 0xD3, 0x2776),
                (0xD8, 0xDA, 0x2798),
                (0xDB, 0xDF, 0x279B),
                (0xE0, 0xEF, 0x27A0),
                (0xF1, 0xFE, 0x27B1),
            ];
            for (lo, hi, base) in high {
                for code in lo..=hi {
                    t[code as usize] = char::from_u32(base + (code - lo));
                }
            }
            for (code, u) in [
                (0xA8u32, 0x2663u32),
                (0xA9, 0x2666),
                (0xAA, 0x2665),
                (0xAB, 0x2660),
                (0xD4, 0x2794),
                (0xD5, 0x2192),
                (0xD6, 0x2194),
                (0xD7, 0x2195),
                (0xD9, 0x2799),
                (0xDA, 0x279A),
            ] {
                t[code as usize] = char::from_u32(u);
            }
        }
        _ => return None,
    }
    Some(t)
}

pub fn table(base: Base) -> Vec<Option<char>> {
    let mut t: Vec<Option<char>> = (0..=255u8).map(ascii).collect();
    match base {
        Base::WinAnsi => {
            for (i, c) in WIN_80.iter().enumerate() {
                t[0x80 + i] = *c;
            }
            for code in 0xA0..=0xFFu32 {
                t[code as usize] = char::from_u32(code);
            }
            t[0xA0] = Some(' ');
            t[0xAD] = Some('-');
        }
        Base::MacRoman => {
            for (i, c) in MAC_HIGH.chars().enumerate() {
                if let Some(slot) = t.get_mut(0x80 + i) {
                    *slot = Some(if c == ' ' { '\u{A0}' } else { c });
                }
            }
        }
        Base::Standard => {
            t[0x27] = Some('\u{2019}');
            t[0x60] = Some('\u{2018}');
            for (code, c) in STANDARD_HIGH {
                t[usize::from(*code)] = Some(*c);
            }
        }
    }
    t
}

// ---------------------------------------------------------------------------------------------
// CMaps (ToUnicode).

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Hex(Vec<u8>),
    Open,
    Close,
    Word(String),
}

fn cmap_tokens(data: &[u8]) -> Vec<Tok> {
    let mut out = Vec::new();
    let n = data.len();
    let mut i = 0;
    while i < n {
        let c = data[i];
        match c {
            b'%' => {
                while i < n && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
            b'>' if data.get(i + 1) == Some(&b'>') => i += 2,
            b'<' => match crate::strings::parse_hex(data, i) {
                Some((b, e)) => {
                    out.push(Tok::Hex(b));
                    i = e;
                }
                None => i += 1,
            },
            b'[' => {
                out.push(Tok::Open);
                i += 1;
            }
            b']' => {
                out.push(Tok::Close);
                i += 1;
            }
            b'(' => match crate::strings::parse_literal(data, i) {
                Some((_, e, _)) => i = e,
                None => i += 1,
            },
            _ if crate::strings::is_space(c) => i += 1,
            _ => {
                let s = i;
                while i < n
                    && !crate::strings::is_space(data[i])
                    && !matches!(data[i], b'<' | b'>' | b'[' | b']' | b'(' | b'%')
                {
                    i += 1;
                }
                if i == s {
                    i += 1;
                } else {
                    out.push(Tok::Word(String::from_utf8_lossy(&data[s..i]).into_owned()));
                }
            }
        }
    }
    out
}

fn be(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .take(4)
        .fold(0u32, |a, b| a << 8 | u32::from(*b))
}

fn units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .chunks(2)
        .map(|p| u16::from(p[0]) << 8 | u16::from(*p.get(1).unwrap_or(&0)))
        .collect()
}

/// What a run of codes maps to: the codes `lo..` map to `base`, with the last UTF-16 unit of `base`
/// raised by the distance from `lo`. A run is cut when a later definition covers part of it, but
/// the distance is always counted from the code where the definition began.
#[derive(Debug, Clone)]
struct Run {
    end: u32,
    lo: u32,
    base: Vec<u16>,
}

/// A `ToUnicode` map: code space ranges and character mappings.
#[derive(Debug, Default)]
pub struct CMap {
    spaces: Vec<(usize, u32, u32)>,
    /// (code length, first code of the run) -> the run. The runs of one code length never
    /// overlap: a later `bfchar` or `bfrange` replaces the codes it covers, and only those.
    map: BTreeMap<(usize, u32), Run>,
}

impl CMap {
    pub fn parse(data: &[u8]) -> CMap {
        let toks = cmap_tokens(data);
        let mut cm = CMap::default();
        let mut i = 0;
        while i < toks.len() {
            let Tok::Word(w) = &toks[i] else {
                i += 1;
                continue;
            };
            i += 1;
            match w.as_str() {
                "begincodespacerange" => {
                    while let (Some(Tok::Hex(lo)), Some(Tok::Hex(hi))) =
                        (toks.get(i), toks.get(i + 1))
                    {
                        cm.spaces.push((lo.len(), be(lo), be(hi)));
                        i += 2;
                    }
                }
                "beginbfchar" => {
                    while let (Some(Tok::Hex(src)), Some(Tok::Hex(dst))) =
                        (toks.get(i), toks.get(i + 1))
                    {
                        let code = be(src);
                        cm.put(src.len(), code, code, units(dst));
                        i += 2;
                    }
                }
                "beginbfrange" => {
                    while let (Some(Tok::Hex(lo)), Some(Tok::Hex(hi))) =
                        (toks.get(i), toks.get(i + 1))
                    {
                        let (l, a, b) = (lo.len(), be(lo), be(hi));
                        i += 2;
                        match toks.get(i) {
                            Some(Tok::Hex(dst)) => {
                                cm.put(l, a, b, units(dst));
                                i += 1;
                            }
                            Some(Tok::Open) => {
                                i += 1;
                                let mut code = a;
                                while let Some(Tok::Hex(dst)) = toks.get(i) {
                                    if code <= b {
                                        cm.put(l, code, code, units(dst));
                                    }
                                    code = code.wrapping_add(1);
                                    i += 1;
                                }
                                if toks.get(i) == Some(&Tok::Close) {
                                    i += 1;
                                }
                            }
                            _ => break,
                        }
                    }
                }
                _ => {}
            }
        }
        cm
    }

    /// Defines the codes `a..=b` of length `len`. Where they were defined before, the new
    /// definition wins, for those codes only.
    fn put(&mut self, len: usize, a: u32, b: u32, base: Vec<u16>) {
        if b < a {
            return;
        }
        let start = self
            .map
            .range(..(len, a))
            .next_back()
            .map_or((len, a), |(k, _)| *k);
        let start = if start.0 == len { start } else { (len, a) };
        let hit: Vec<(u32, Run)> = self
            .map
            .range(start..=(len, b))
            .filter(|(k, r)| k.0 == len && r.end >= a)
            .map(|(k, r)| (k.1, r.clone()))
            .collect();
        for (first, run) in hit {
            self.map.remove(&(len, first));
            if first < a {
                self.map.insert(
                    (len, first),
                    Run {
                        end: a - 1,
                        ..run.clone()
                    },
                );
            }
            if run.end > b {
                self.map.insert((len, b + 1), run);
            }
        }
        self.map.insert(
            (len, a),
            Run {
                end: b,
                lo: a,
                base,
            },
        );
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The code space ranges the map declares: (code length in bytes, first code, last code).
    pub fn code_space(&self) -> &[(usize, u32, u32)] {
        &self.spaces
    }

    /// The code lengths the map defines characters for.
    fn lengths(&self) -> Vec<usize> {
        let mut l: Vec<usize> = self.map.keys().map(|k| k.0).collect();
        l.dedup();
        l
    }

    /// The characters of a code by its value, as PDFium looks a code up in a ToUnicode map: the
    /// entries written with the length of the code first, then (or, with `other_first`, before
    /// them) the entries of the other lengths that have the same value.
    fn lookup_value(&self, len: usize, code: u32, other_first: bool) -> Option<Vec<u16>> {
        let mut order: Vec<usize> = self.lengths().into_iter().filter(|l| *l != len).collect();
        if other_first {
            order.push(len);
        } else {
            order.insert(0, len);
        }
        order.into_iter().find_map(|l| self.lookup(l, code))
    }

    fn lookup(&self, len: usize, code: u32) -> Option<Vec<u16>> {
        let (&(l, _), run) = self.map.range(..=(len, code)).next_back()?;
        if l != len || code > run.end {
            return None;
        }
        let mut u = run.base.clone();
        if let Some(last) = u.last_mut() {
            *last = last.wrapping_add((code - run.lo) as u16);
        }
        Some(u)
    }

    /// The characters of the bytes of a shown string. The bytes are cut into codes the way the
    /// font cuts them (`split`: one byte for a simple font, the code space of the encoding of a
    /// composite font), never by the code space of this map, and each code is looked up by its
    /// value (see [`CMap::lookup_value`]).
    pub fn decode(&self, bytes: &[u8], split: &CodeSplit, other_first: bool) -> Vec<char> {
        let (mut out, mut starts) = (Vec::new(), Vec::new());
        self.decode_into(bytes, split, other_first, &mut out, &mut starts);
        out
    }

    /// [`CMap::decode`] into `out`, with `starts` marking the first character of each code.
    fn decode_into(
        &self,
        bytes: &[u8],
        split: &CodeSplit,
        other_first: bool,
        out: &mut Vec<char>,
        starts: &mut Vec<bool>,
    ) {
        let mut pos = 0;
        while pos < bytes.len() {
            let (l, code) = split.next(bytes, pos);
            let at = out.len();
            match self.lookup_value(l, code, other_first) {
                Some(u) => out.extend(char::decode_utf16(u).map(|r| r.map_or(GAP, trusted))),
                None => out.push(GAP),
            }
            mark_glyph(starts, at, out.len());
            pos += l;
        }
    }

    /// Every (code, character) the map defines, one character per code (the first of a
    /// sequence). Ranges are cut at 70000 codes.
    pub fn entries(&self) -> Vec<(u32, char)> {
        let mut out = Vec::new();
        for (&(len, first), run) in &self.map {
            for code in first..=run.end.min(first.saturating_add(70_000)) {
                if let Some(u) = self.lookup(len, code) {
                    if let Some(Ok(c)) = char::decode_utf16(u).next() {
                        out.push((code, c));
                    }
                }
            }
        }
        out
    }
}

/// How a font cuts the bytes of a string into codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeSplit {
    /// Every code has this many bytes: one for a simple font, two for `Identity-H` and
    /// `Identity-V` and the UCS-2 CMaps.
    Fixed(usize),
    /// The code space of an embedded CMap: (length, first code, last code). A code is the shortest
    /// run of bytes that falls into a range of its length, as PDFium reads it.
    Ranges(Vec<(usize, u32, u32)>),
}

impl CodeSplit {
    /// The length and the value of the code at `pos` (which is inside `bytes`).
    fn next(&self, bytes: &[u8], pos: usize) -> (usize, u32) {
        let left = bytes.len() - pos;
        match self {
            CodeSplit::Fixed(l) => {
                let l = (*l).clamp(1, 4).min(left);
                (l, be(&bytes[pos..pos + l]))
            }
            CodeSplit::Ranges(spaces) => {
                for l in 1..=4usize.min(left) {
                    let code = be(&bytes[pos..pos + l]);
                    if spaces
                        .iter()
                        .any(|(sl, lo, hi)| *sl == l && code >= *lo && code <= *hi)
                    {
                        return (l, code);
                    }
                }
                // No range holds it: one code of the shortest length.
                let l = spaces
                    .iter()
                    .map(|s| s.0)
                    .min()
                    .unwrap_or(1)
                    .clamp(1, 4)
                    .min(left);
                (l, be(&bytes[pos..pos + l]))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Mappers.

/// A way to read the bytes of shown strings.
#[derive(Clone)]
pub enum Mapper {
    /// A ToUnicode map, the way the font cuts codes, and whether entries of other code lengths
    /// with the same value come first (a second reading when the map has entries of more than one
    /// length).
    Cmap(Rc<CMap>, CodeSplit, bool),
    /// A simple font with a ToUnicode map, read code by code as PDFium and Poppler read it: the
    /// map's entry for a code, and the encoding (the table) where the map has no entry. A code
    /// that neither gives a character is a gap.
    Combined(Rc<CMap>, Rc<Vec<Slot>>, Combine),
    Table(Rc<Vec<Slot>>),
    /// Two-byte codes that are UTF-16BE (the `Uni*-UCS2-*` and `Uni*-UTF16-*` CMaps).
    Ucs2,
    /// The bytes cannot be turned into characters.
    Unknown(String),
}

/// How a [`Mapper::Combined`] reading takes the map and the encoding of a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combine {
    /// An entry whose destination is empty falls back to the encoding (as PDFium reads it); else
    /// it gives nothing (as Poppler reads it).
    pub empty_falls_back: bool,
    /// Entries of other code lengths with the same value come first (a second reading when the
    /// map has entries of more than one length).
    pub other_first: bool,
    /// The encoding comes first and the map gives the codes the encoding has no character for:
    /// what the glyphs show where the map says something else. (A reading of its own, so that a
    /// map cannot hide text the encoding shows; the codes the map covers are never gaps in it.)
    pub encoding_first: bool,
}

/// Marks `out[at..end]` as the characters of one glyph in `starts` (kept as long as `out`).
fn mark_glyph(starts: &mut Vec<bool>, at: usize, end: usize) {
    starts.resize(at, true);
    for i in at..end {
        starts.push(i == at);
    }
}

impl Mapper {
    pub fn decode(&self, bytes: &[u8]) -> Vec<char> {
        let (mut out, mut starts) = (Vec::with_capacity(bytes.len()), Vec::new());
        self.decode_into(bytes, &mut out, &mut starts);
        out
    }

    /// [`Mapper::decode`] into `out`, with `starts` (as long as `out` afterwards) marking the first
    /// character of each glyph: a glyph that stands for several characters (a ligature) is one
    /// unit when the order of the glyphs is turned around (right-to-left text drawn in visual
    /// order).
    pub fn decode_into(&self, bytes: &[u8], out: &mut Vec<char>, starts: &mut Vec<bool>) {
        match self {
            Mapper::Cmap(cm, split, other_first) => {
                cm.decode_into(bytes, split, *other_first, out, starts)
            }
            Mapper::Combined(cm, table, how) => {
                for b in bytes {
                    let at = out.len();
                    let slot = &table[usize::from(*b)];
                    if how.encoding_first && slot.is_some() {
                        push_slot(out, slot);
                    } else {
                        match cm.lookup_value(1, u32::from(*b), how.other_first) {
                            Some(u) if !u.is_empty() => {
                                out.extend(char::decode_utf16(u).map(|r| r.map_or(GAP, trusted)));
                            }
                            Some(_) if !how.empty_falls_back => {}
                            _ => push_slot(out, slot),
                        }
                    }
                    mark_glyph(starts, at, out.len());
                }
            }
            Mapper::Table(t) => {
                for b in bytes {
                    let at = out.len();
                    push_slot(out, &t[usize::from(*b)]);
                    mark_glyph(starts, at, out.len());
                }
            }
            Mapper::Ucs2 => {
                for r in char::decode_utf16(units(bytes)) {
                    let at = out.len();
                    out.push(r.map_or(GAP, trusted));
                    mark_glyph(starts, at, out.len());
                }
            }
            Mapper::Unknown(_) => {
                for _ in bytes {
                    let at = out.len();
                    out.push(GAP);
                    mark_glyph(starts, at, out.len());
                }
            }
        }
        starts.resize(out.len(), true);
    }

    pub fn unknown(&self) -> Option<&str> {
        match self {
            Mapper::Unknown(why) => Some(why),
            _ => None,
        }
    }
}

fn stream_bytes(doc: &Doc, o: &Obj) -> Option<Vec<u8>> {
    stream_copies(doc, o).pop()
}

/// The data of every copy of the stream `o` refers to (a file that has an object more than once
/// may be read with any copy, so each is a reading of its own).
fn stream_copies(doc: &Doc, o: &Obj) -> Vec<Vec<u8>> {
    let Obj::Ref(n) = o else { return Vec::new() };
    doc.all(*n)
        .iter()
        .filter_map(|e| doc.stream_data(e))
        .map(|d| d.data)
        .collect()
}

/// The maps of every copy of the ToUnicode stream of a font, as readings cut by `split`.
fn to_unicode(doc: &Doc, font: &Obj, split: &CodeSplit) -> Vec<Mapper> {
    let Some(tu) = font.get("ToUnicode") else {
        return Vec::new();
    };
    if matches!(tu, Obj::Name(n) if n == "Identity-H") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for data in stream_copies(doc, tu) {
        let cm = CMap::parse(&data);
        if cm.is_empty() {
            continue;
        }
        let cm = Rc::new(cm);
        let more = cm.lengths().len() > 1;
        out.push(Mapper::Cmap(cm.clone(), split.clone(), false));
        if more {
            out.push(Mapper::Cmap(cm, split.clone(), true));
        }
    }
    out
}

/// The maps of every copy of the ToUnicode stream of a simple font.
fn simple_maps(doc: &Doc, font: &Obj) -> Vec<Rc<CMap>> {
    let Some(tu) = font.get("ToUnicode") else {
        return Vec::new();
    };
    stream_copies(doc, tu)
        .iter()
        .map(|d| CMap::parse(d))
        .filter(|cm| !cm.is_empty())
        .map(Rc::new)
        .collect()
}

/// The built-in encoding of an embedded Type 1 or CFF font program, as a table of characters
/// (`None` where the program names no glyph, or a glyph with no character), or why it cannot be
/// read.
fn builtin_encoding(doc: &Doc, desc: &Obj) -> Result<Vec<Slot>, String> {
    if let Some(ff) = desc.get("FontFile") {
        let data = stream_copies(doc, ff)
            .pop()
            .ok_or("its Type 1 font program cannot be read")?;
        return type1_encoding(&data);
    }
    if let Some(ff) = desc.get("FontFile3") {
        let sub = match ff {
            Obj::Ref(n) => doc
                .latest(*n)
                .and_then(|e| e.value.get("Subtype"))
                .and_then(Obj::name),
            _ => None,
        };
        if sub != Some("Type1C") {
            return Err(format!(
                "its font program ({}) has a built-in encoding that is not read",
                sub.unwrap_or("of no subtype")
            ));
        }
        let data = stream_copies(doc, ff)
            .pop()
            .ok_or("its CFF font program cannot be read")?;
        return cff_encoding(&data);
    }
    Err("its font program has a built-in encoding that is not read".into())
}

/// A token of the clear text of a PostScript (Type 1) program.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PsTok {
    /// `/name`.
    Literal(String),
    /// A name to execute, a number or an operator.
    Word(String),
    /// `{`, `}`, `[`, `]`, `<<`, `>>`.
    Open(u8),
    Close(u8),
    /// A string (`(...)`, `<...>`, `<~...~>`): its content does not matter here.
    Str,
}

/// The tokens of the clear text of a Type 1 program, up to the `eexec` that starts its encrypted
/// part: comments (`%` to the end of the line) and strings are skipped as PostScript skips them,
/// so that no word inside them is read as code. `Err` when a string or a comment does not end
/// where PostScript would end it (the rest cannot be told apart from code).
fn ps_tokens(data: &[u8]) -> Result<Vec<PsTok>, String> {
    let bad = || "its Type 1 program cannot be read as PostScript".to_owned();
    let n = data.len();
    let mut out = Vec::new();
    let mut i = 0;
    let delimiter = |b: u8| {
        matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
    };
    let space = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0C' | b'\0');
    while i < n {
        let c = data[i];
        match c {
            _ if space(c) => i += 1,
            b'%' => {
                while i < n && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            b'(' => {
                // Balanced parentheses, a backslash escapes the next byte.
                let mut depth = 0usize;
                loop {
                    let b = *data.get(i).ok_or_else(bad)?;
                    i += 1;
                    match b {
                        b'\\' => i += 1,
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                out.push(PsTok::Str);
            }
            b'<' if data.get(i + 1) == Some(&b'<') => {
                out.push(PsTok::Open(b'<'));
                i += 2;
            }
            b'>' if data.get(i + 1) == Some(&b'>') => {
                out.push(PsTok::Close(b'>'));
                i += 2;
            }
            b'<' => {
                let end = if data.get(i + 1) == Some(&b'~') {
                    data[i..].windows(2).position(|w| w == b"~>").map(|p| p + 2)
                } else {
                    data[i..].iter().position(|b| *b == b'>').map(|p| p + 1)
                };
                i += end.ok_or_else(bad)?;
                out.push(PsTok::Str);
            }
            b'{' | b'[' => {
                out.push(PsTok::Open(c));
                i += 1;
            }
            b'}' | b']' => {
                out.push(PsTok::Close(c));
                i += 1;
            }
            b')' | b'>' => return Err(bad()),
            _ => {
                let literal = c == b'/';
                let s = if literal { i + 1 } else { i };
                i = s;
                while i < n && !space(data[i]) && !delimiter(data[i]) {
                    i += 1;
                }
                if i == s && !literal {
                    return Err(bad());
                }
                let word = String::from_utf8_lossy(&data[s..i]).into_owned();
                if !literal && word == "eexec" {
                    break;
                }
                out.push(if literal {
                    PsTok::Literal(word)
                } else {
                    PsTok::Word(word)
                });
            }
        }
    }
    Ok(out)
}

/// The `/Encoding` of the clear text of a Type 1 program, read as PostScript (comments and
/// strings skipped): the one definition at the top level (outside every procedure) of either
/// `/Encoding StandardEncoding def` or `/Encoding 256 array ... dup code /name put ... def`, with
/// the usual loop that fills the array with `/.notdef` first. Anything else (no definition, more
/// than one, another form) is `Err`: the encoding cannot be determined.
fn type1_encoding(data: &[u8]) -> Result<Vec<Slot>, String> {
    let toks = ps_tokens(data)?;
    let bad = || "its Type 1 /Encoding cannot be read".to_owned();
    let mut depth = 0usize;
    let mut defs = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        match t {
            PsTok::Open(b'{') => depth += 1,
            PsTok::Close(b'}') => depth = depth.saturating_sub(1),
            PsTok::Literal(n) if n == "Encoding" && depth == 0 => defs.push(i),
            _ => {}
        }
    }
    match defs.len() {
        0 => return Err("its Type 1 program has no /Encoding".into()),
        1 => {}
        n => return Err(format!("its Type 1 program defines /Encoding {n} times")),
    }
    let word = |t: Option<&PsTok>, w: &str| matches!(t, Some(PsTok::Word(x)) if x == w);
    let mut i = defs[0] + 1;
    let ends_at = |i: usize| -> bool {
        word(toks.get(i), "def") || word(toks.get(i), "readonly") && word(toks.get(i + 1), "def")
    };
    if word(toks.get(i), "StandardEncoding") {
        return if ends_at(i + 1) {
            Ok(slots(table(Base::Standard)))
        } else {
            Err(bad())
        };
    }
    if !(word(toks.get(i), "256") && word(toks.get(i + 1), "array")) {
        return Err(bad());
    }
    i += 2;
    // `0 1 255 {1 index exch /.notdef put} for`, which leaves every code at /.notdef.
    let fill = [
        PsTok::Word("0".into()),
        PsTok::Word("1".into()),
        PsTok::Word("255".into()),
        PsTok::Open(b'{'),
        PsTok::Word("1".into()),
        PsTok::Word("index".into()),
        PsTok::Word("exch".into()),
        PsTok::Literal(".notdef".into()),
        PsTok::Word("put".into()),
        PsTok::Close(b'}'),
        PsTok::Word("for".into()),
    ];
    if toks.get(i..i + fill.len()) == Some(fill.as_slice()) {
        i += fill.len();
    }
    let mut out: Vec<Slot> = vec![None; 256];
    loop {
        if ends_at(i) {
            return Ok(out);
        }
        match (
            toks.get(i),
            toks.get(i + 1),
            toks.get(i + 2),
            toks.get(i + 3),
        ) {
            (
                Some(PsTok::Word(d)),
                Some(PsTok::Word(code)),
                Some(PsTok::Literal(name)),
                Some(PsTok::Word(p)),
            ) if d == "dup" && p == "put" => {
                let code: usize = code.parse().map_err(|_| bad())?;
                let slot = out.get_mut(code).ok_or_else(bad)?;
                *slot = if name == ".notdef" {
                    None
                } else {
                    name_slot(name)
                };
                i += 4;
            }
            _ => return Err(bad()),
        }
    }
}

/// A real number of a CFF DICT (nibbles from `data[*i]` up to the end nibble 0xF), as FreeType and
/// Poppler read it; `None` when its nibbles are not a number.
fn cff_real(data: &[u8], i: &mut usize) -> Option<f64> {
    let mut text = String::new();
    loop {
        let b = *data.get(*i)?;
        *i += 1;
        for nib in [b >> 4, b & 0x0F] {
            match nib {
                0..=9 => text.push(char::from(b'0' + nib)),
                0xA => text.push('.'),
                0xB => text.push('E'),
                0xC => text.push_str("E-"),
                0xE => text.push('-'),
                0xF => return text.parse::<f64>().ok().filter(|v| v.is_finite()),
                _ => return None,
            }
            if text.len() > 64 {
                return None;
            }
        }
    }
}

/// The built-in encoding of a CFF (Type 1C) program: the predefined StandardEncoding is read; the
/// Expert encoding and an encoding of the program's own are not. An operand that cannot be read,
/// or an `Encoding` that is not a whole number, is `Err` (never taken as 0, StandardEncoding).
fn cff_encoding(data: &[u8]) -> Result<Vec<Slot>, String> {
    let bad = || "its CFF program cannot be read".to_owned();
    let hdr = usize::from(*data.get(2).ok_or_else(bad)?);
    // The Name INDEX, then the Top DICT INDEX.
    let (_, after_names) = cff_index(data, hdr).ok_or_else(bad)?;
    let (tops, _) = cff_index(data, after_names).ok_or_else(bad)?;
    let top = tops.first().ok_or_else(bad)?;
    let mut operands: Vec<f64> = Vec::new();
    let mut encoding: Option<f64> = None;
    let mut i = 0;
    while i < top.len() {
        let b0 = top[i];
        match b0 {
            0..=21 => {
                let op = if b0 == 12 {
                    i += 1;
                    1200 + i64::from(*top.get(i).ok_or_else(bad)?)
                } else {
                    i64::from(b0)
                };
                if op == 16 {
                    if encoding.is_some() || operands.len() != 1 {
                        return Err(bad());
                    }
                    encoding = Some(operands[0]);
                }
                if op == 1230 {
                    return Err("its CFF program is CID-keyed".into());
                }
                operands.clear();
                i += 1;
            }
            28 => {
                let v = i16::from_be_bytes([
                    *top.get(i + 1).ok_or_else(bad)?,
                    *top.get(i + 2).ok_or_else(bad)?,
                ]);
                operands.push(f64::from(v));
                i += 3;
            }
            29 => {
                let b = top.get(i + 1..i + 5).ok_or_else(bad)?;
                operands.push(f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])));
                i += 5;
            }
            30 => {
                i += 1;
                operands.push(cff_real(top, &mut i).ok_or_else(bad)?);
            }
            32..=246 => {
                operands.push(f64::from(b0) - 139.0);
                i += 1;
            }
            247..=250 => {
                let b1 = f64::from(*top.get(i + 1).ok_or_else(bad)?);
                operands.push((f64::from(b0) - 247.0) * 256.0 + b1 + 108.0);
                i += 2;
            }
            251..=254 => {
                let b1 = f64::from(*top.get(i + 1).ok_or_else(bad)?);
                operands.push(-(f64::from(b0) - 251.0) * 256.0 - b1 - 108.0);
                i += 2;
            }
            _ => return Err(bad()),
        }
    }
    match encoding.unwrap_or(0.0) {
        0.0 => Ok(slots(table(Base::Standard))),
        1.0 => Err("its CFF program uses the Expert encoding, which is not read".into()),
        e if e.fract() != 0.0 || e < 0.0 => Err(bad()),
        _ => Err("its CFF program has an encoding of its own, which is not read".into()),
    }
}

/// The items of a CFF INDEX at `at`, and where the data after it starts.
fn cff_index(data: &[u8], at: usize) -> Option<(Vec<&[u8]>, usize)> {
    let count = usize::from(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]));
    if count == 0 {
        return Some((Vec::new(), at + 2));
    }
    let size = usize::from(*data.get(at + 2)?);
    if !(1..=4).contains(&size) {
        return None;
    }
    let offset = |k: usize| -> Option<usize> {
        let start = at + 3 + k * size;
        let b = data.get(start..start + size)?;
        Some(b.iter().fold(0usize, |v, x| (v << 8) | usize::from(*x)))
    };
    let base = at + 3 + (count + 1) * size - 1;
    let mut items = Vec::with_capacity(count);
    for k in 0..count {
        let (a, b) = (offset(k)?, offset(k + 1)?);
        if b < a {
            return None;
        }
        items.push(data.get(base + a..base + b)?);
    }
    Some((items, base + offset(count)?))
}

/// The cmap subtable of an embedded TrueType (or OpenType) program that a reader looks codes up
/// in: a Unicode one ((3,1), else (3,10) or (0,x)), else the Mac Roman one ((1,0)).
struct TrueTypeCmap {
    /// The subtable is (1,0), keyed by Mac Roman codes; else it is keyed by Unicode.
    mac: bool,
    sub: Vec<u8>,
}

impl TrueTypeCmap {
    /// Whether the font draws a glyph (not glyph 0) for the character `ch`: the cmap is looked up
    /// by the character (Unicode), or by its Mac Roman code. `Err` when the subtable cannot be
    /// read.
    fn draws(&self, ch: char) -> Result<bool, String> {
        let key = if self.mac {
            let mac = table(Base::MacRoman);
            match mac.iter().position(|c| *c == Some(ch)) {
                Some(code) => code as u32,
                None => return Ok(false),
            }
        } else {
            u32::from(ch)
        };
        cmap_lookup(&self.sub, key).map(|g| g != 0)
    }
}

fn be16(d: &[u8], at: usize) -> Result<u16, String> {
    d.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| "its cmap cannot be read".to_owned())
}

fn be32(d: &[u8], at: usize) -> Result<u32, String> {
    d.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "its cmap cannot be read".to_owned())
}

/// The cmap subtable of the embedded TrueType program of a font descriptor that the PDF rules use
/// for a nonsymbolic font, or why it cannot be read.
fn truetype_cmap(doc: &Doc, desc: &Obj) -> Result<TrueTypeCmap, String> {
    let ff = desc
        .get("FontFile2")
        .or_else(|| desc.get("FontFile3"))
        .ok_or("its program is not a TrueType program")?;
    let mut copies = stream_copies(doc, ff);
    if copies.len() != 1 {
        return Err("its program cannot be read once".into());
    }
    let data = copies.pop().unwrap_or_default();
    let bad = || "its cmap cannot be read".to_owned();
    let tag = data.get(0..4).ok_or_else(bad)?;
    if tag != [0, 1, 0, 0] && tag != b"true" && tag != b"OTTO" {
        return Err("its program is not a TrueType program".into());
    }
    let tables = usize::from(be16(&data, 4)?);
    let mut cmap: Option<&[u8]> = None;
    for i in 0..tables {
        let rec = 12 + 16 * i;
        if data.get(rec..rec + 4) == Some(b"cmap".as_slice()) {
            let off = be32(&data, rec + 8)? as usize;
            let len = be32(&data, rec + 12)? as usize;
            cmap = Some(
                data.get(off..off.checked_add(len).ok_or_else(bad)?)
                    .ok_or_else(bad)?,
            );
            break;
        }
    }
    let cmap = cmap.ok_or("its program has no cmap")?;
    let n = usize::from(be16(cmap, 2)?);
    let mut found: [Option<usize>; 4] = [None; 4];
    for i in 0..n {
        let rec = 4 + 8 * i;
        let (platform, encoding) = (be16(cmap, rec)?, be16(cmap, rec + 2)?);
        let off = be32(cmap, rec + 4)? as usize;
        let rank = match (platform, encoding) {
            (3, 1) => 0,
            (3, 10) => 1,
            (0, _) => 2,
            (1, 0) => 3,
            _ => continue,
        };
        if found[rank].is_none() {
            found[rank] = Some(off);
        }
    }
    let (rank, off) = found
        .iter()
        .enumerate()
        .find_map(|(r, o)| o.map(|o| (r, o)))
        .ok_or("its cmap has neither a (3,1) nor a (1,0) subtable")?;
    let sub = cmap.get(off..).ok_or_else(bad)?.to_vec();
    // Read it once through, so that a subtable that cannot be read is known here.
    cmap_lookup(&sub, 0x20)?;
    Ok(TrueTypeCmap {
        mac: rank == 3,
        sub,
    })
}

/// The glyph a cmap subtable (formats 0, 4, 6 and 12) gives a code, 0 for none.
fn cmap_lookup(sub: &[u8], code: u32) -> Result<u16, String> {
    let bad = || "its cmap cannot be read".to_owned();
    match be16(sub, 0)? {
        0 => {
            if code > 0xFF {
                return Ok(0);
            }
            sub.get(6 + code as usize)
                .map(|g| u16::from(*g))
                .ok_or_else(bad)
        }
        4 => {
            let Ok(c) = u16::try_from(code) else {
                return Ok(0);
            };
            let segs = usize::from(be16(sub, 6)? / 2);
            let ends = 14;
            let starts = ends + 2 * segs + 2;
            let deltas = starts + 2 * segs;
            let ranges = deltas + 2 * segs;
            for i in 0..segs {
                if be16(sub, ends + 2 * i)? < c {
                    continue;
                }
                let start = be16(sub, starts + 2 * i)?;
                if start > c {
                    return Ok(0);
                }
                let delta = be16(sub, deltas + 2 * i)?;
                let range = usize::from(be16(sub, ranges + 2 * i)?);
                if range == 0 {
                    return Ok(c.wrapping_add(delta));
                }
                let at = ranges + 2 * i + range + 2 * usize::from(c - start);
                let g = be16(sub, at)?;
                return Ok(if g == 0 { 0 } else { g.wrapping_add(delta) });
            }
            Ok(0)
        }
        6 => {
            let first = u32::from(be16(sub, 6)?);
            let count = u32::from(be16(sub, 8)?);
            if code < first || code - first >= count {
                return Ok(0);
            }
            be16(sub, 10 + 2 * (code - first) as usize)
        }
        12 => {
            let groups = be32(sub, 12)? as usize;
            for i in 0..groups {
                let at = 16usize
                    .checked_add(i.checked_mul(12).ok_or_else(bad)?)
                    .ok_or_else(bad)?;
                let (lo, hi, g) = (be32(sub, at)?, be32(sub, at + 4)?, be32(sub, at + 8)?);
                if (lo..=hi).contains(&code) {
                    return u16::try_from(g.saturating_add(code - lo)).map_err(|_| bad());
                }
            }
            Ok(0)
        }
        f => Err(format!(
            "its cmap subtable has format {f}, which is not read"
        )),
    }
}

/// How the encoding of a composite font cuts codes, or why that is not known.
fn composite_split(doc: &Doc, font: &Obj) -> Result<CodeSplit, String> {
    let enc = font.get("Encoding").unwrap_or(&Obj::Null);
    if let Obj::Ref(n) = enc {
        if doc.all(*n).len() > 1 {
            return Err(format!(
                "its encoding (object {n}) is in the file more than once"
            ));
        }
    }
    match doc.resolve(enc) {
        Obj::Name(n) if n == "Identity-H" || n == "Identity-V" => Ok(CodeSplit::Fixed(2)),
        Obj::Name(n) if n.starts_with("Uni") && (n.contains("UCS2") || n.contains("UTF16")) => {
            Ok(CodeSplit::Fixed(2))
        }
        Obj::Name(n) => Err(format!(
            "the code lengths of its predefined CMap {n} are not known"
        )),
        _ => {
            let Some(data) = stream_copies(doc, enc).pop() else {
                return Err("its encoding is neither a CMap name nor a CMap stream".into());
            };
            let space = CMap::parse(&data).code_space().to_vec();
            if space.is_empty() {
                Err("its embedded CMap declares no code space of its own".into())
            } else {
                Ok(CodeSplit::Ranges(space))
            }
        }
    }
}

fn base_by_name(n: &str) -> Option<Base> {
    match n {
        "WinAnsiEncoding" => Some(Base::WinAnsi),
        "MacRomanEncoding" => Some(Base::MacRoman),
        "StandardEncoding" => Some(Base::Standard),
        _ => None,
    }
}

/// The ways to read the strings shown with this font dictionary.
pub fn mappers(doc: &Doc, font: &Obj) -> Vec<Mapper> {
    let subtype = doc.dget(font, "Subtype").name().unwrap_or("");
    let mut out = Vec::new();
    if subtype == "Type0" {
        let split = match composite_split(doc, font) {
            Ok(s) => s,
            Err(why) => {
                out.push(Mapper::Unknown(format!("composite font: {why}")));
                return out;
            }
        };
        out.extend(to_unicode(doc, font, &split));
        if let Obj::Name(n) = doc.dget(font, "Encoding") {
            if n.starts_with("Uni") && (n.contains("UCS2") || n.contains("UTF16")) {
                out.push(Mapper::Ucs2);
            }
        }
        if out.is_empty() {
            let enc = match doc.dget(font, "Encoding") {
                Obj::Name(n) => n.clone(),
                Obj::Dict(_) => "an embedded CMap".to_owned(),
                _ => "none".to_owned(),
            };
            out.push(Mapper::Unknown(format!(
                "composite font (encoding {enc}) has no ToUnicode map: its codes are glyph numbers"
            )));
        }
        return out;
    }
    // An encoding or its differences given by a reference to an object the file has more than
    // once: any copy may be the one a reader takes.
    if let Some(Obj::Ref(n)) = font.get("Encoding") {
        if doc.all(*n).len() > 1 {
            out.push(Mapper::Unknown(format!(
                "its encoding (object {n}) is in the file more than once"
            )));
            return out;
        }
    }
    if let Some(Obj::Ref(n)) = doc.dget(font, "Encoding").get("Differences") {
        if doc.all(*n).len() > 1 {
            out.push(Mapper::Unknown(format!(
                "its differences (object {n}) are in the file more than once"
            )));
            return out;
        }
    }
    let maps = simple_maps(doc, font);
    let desc = doc.dget(font, "FontDescriptor");
    let flags = doc.dget(desc, "Flags").int().unwrap_or(0);
    let symbolic = flags & 4 != 0 && flags & 32 == 0;
    let type1_program = desc.get("FontFile").is_some() || desc.get("FontFile3").is_some();
    let embedded = type1_program || desc.get("FontFile2").is_some();
    let enc = doc.dget(font, "Encoding");
    let mut base: Option<Base> = None;
    let mut diffs: Vec<(u8, String)> = Vec::new();
    match enc {
        Obj::Name(n) => {
            base = base_by_name(n);
            if base.is_none() {
                out.push(Mapper::Unknown(format!(
                    "encoding {n} is not one of the Latin encodings"
                )));
                return out;
            }
        }
        Obj::Dict(_) => {
            if let Obj::Name(n) = doc.dget(enc, "BaseEncoding") {
                base = base_by_name(n);
            }
            if let Obj::Array(a) = doc.dget(enc, "Differences") {
                let mut code = 0i64;
                for x in a {
                    match doc.resolve(x) {
                        Obj::Int(i) => code = *i,
                        Obj::Name(n) => {
                            if let Ok(c) = u8::try_from(code) {
                                diffs.push((c, n.clone()));
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
    // The tables of the encoding the font may have: the base it names; else the built-in encoding
    // of an embedded Type 1 or CFF program (whatever its flags say), which must be read or the
    // font is not known; else, for a symbolic embedded TrueType font, no table (its codes are
    // glyph numbers); else, for a nonsymbolic embedded TrueType font, the assumed Latin encodings
    // as far as its cmap draws them (which must be read or the font is not known); else the
    // assumed Latin encodings, both ways.
    //
    // A font with a ToUnicode map is read through the map first, code by code, so an encoding
    // that cannot be read does not make it unknown: its table is then empty (every code the map
    // does not cover is a gap), and the map gives the text as every reader takes it from there.
    let unknown = |out: &mut Vec<Mapper>, why: String| -> bool {
        if maps.is_empty() {
            out.push(Mapper::Unknown(why));
            true
        } else {
            false
        }
    };
    let mut tables: Vec<Vec<Slot>> = Vec::new();
    let mut tt_cmap: Option<TrueTypeCmap> = None;
    if subtype == "Type3" {
        tables.push(vec![None; 256]);
    } else if let Some(b) = base {
        tables.push(slots(table(b)));
    } else if type1_program && matches!(subtype, "Type1" | "MMType1") {
        match builtin_encoding(doc, desc) {
            Ok(t) => tables.push(t),
            Err(why) => {
                if unknown(&mut out, format!(
                    "an embedded font without a base encoding uses the encoding of its program, and {why}"
                )) {
                    return out;
                }
                tables.push(vec![None; 256]);
            }
        }
    } else if symbolic && embedded {
        if diffs.is_empty() && maps.is_empty() {
            out.push(Mapper::Unknown(
                "an embedded symbolic font without an encoding uses the codes of its font program"
                    .into(),
            ));
            return out;
        }
        tables.push(vec![None; 256]);
    } else if subtype == "TrueType" && embedded {
        // A nonsymbolic embedded TrueType font without a base encoding: the codes are names of
        // StandardEncoding (PDFium) or WinAnsiEncoding (Poppler), each looked up in the font's
        // cmap as the PDF rules say, (3,1) first and else (1,0). A code whose character the cmap
        // does not draw is a gap (the reader falls back to a glyph that is not known), and a cmap
        // that cannot be read makes the font not known unless a ToUnicode map gives its text:
        // the assumed encodings alone are never trusted for such a font.
        match truetype_cmap(doc, desc) {
            Ok(cmap) => {
                tables.push(slots(table(Base::Standard)));
                tables.push(slots(table(Base::WinAnsi)));
                if cmap.mac {
                    // With (1,0) only, a reader may also take the code as a Mac Roman code.
                    tables.push(slots(table(Base::MacRoman)));
                }
                tt_cmap = Some(cmap);
            }
            Err(why) => {
                if unknown(&mut out, format!(
                    "an embedded TrueType font without a base encoding draws the glyphs its cmap gives, and {why}"
                )) {
                    return out;
                }
                tables.push(vec![None; 256]);
            }
        }
    } else if let Some(t) = doc.dget(font, "BaseFont").name().and_then(symbol_encoding) {
        // Symbol and ZapfDingbats have encodings of their own, which every reader uses for them
        // when the font names no base encoding: Greek letters and signs, dingbats.
        tables.push(slots(t));
    } else {
        let assumed = if subtype == "TrueType" {
            Base::WinAnsi
        } else {
            Base::Standard
        };
        tables.push(slots(table(assumed)));
        // The assumption can be wrong: also read it the other way.
        tables.push(slots(table(if assumed == Base::WinAnsi {
            Base::Standard
        } else {
            Base::WinAnsi
        })));
    }
    for t in &mut tables {
        // The differences over the base. The control codes of a Latin encoding stay unmapped:
        // a code with no character is a gap, never a silent space.
        for (code, name) in &diffs {
            t[usize::from(*code)] = if name == ".notdef" {
                Some(vec![' '].into_boxed_slice())
            } else {
                name_slot(name)
            };
        }
        if let Some(cmap) = &tt_cmap {
            let mut failed = None;
            for slot in t.iter_mut() {
                let one = match slot.as_deref() {
                    Some([ch]) => *ch,
                    // A glyph name of several characters is not one character of the cmap.
                    Some(_) => {
                        *slot = None;
                        continue;
                    }
                    None => continue,
                };
                match cmap.draws(one) {
                    Ok(true) => {}
                    Ok(false) => *slot = None,
                    Err(why) => {
                        failed = Some(why);
                        break;
                    }
                }
            }
            if let Some(why) = failed {
                if unknown(&mut out, format!(
                    "an embedded TrueType font without a base encoding draws the glyphs its cmap gives, and {why}"
                )) {
                    return out;
                }
                t.iter_mut().for_each(|s| *s = None);
            }
        }
    }
    let tables: Vec<Rc<Vec<Slot>>> = tables.into_iter().map(Rc::new).collect();
    // With a ToUnicode map: code by code, the map first and the encoding where it has no entry
    // (with an empty destination either way), and the encoding first with the map where the
    // encoding has no character. Without: the encoding. A code is a gap only where neither
    // gives a character: no reading reads the encoding alone and ignores the map.
    for cm in &maps {
        let more = cm.lengths().len() > 1;
        for t in &tables {
            for other_first in [false, true] {
                if other_first && !more {
                    continue;
                }
                for empty_falls_back in [true, false] {
                    out.push(Mapper::Combined(
                        cm.clone(),
                        t.clone(),
                        Combine {
                            empty_falls_back,
                            other_first,
                            encoding_first: false,
                        },
                    ));
                }
                out.push(Mapper::Combined(
                    cm.clone(),
                    t.clone(),
                    Combine {
                        empty_falls_back: true,
                        other_first,
                        encoding_first: true,
                    },
                ));
            }
        }
    }
    if maps.is_empty() {
        for t in tables {
            out.push(Mapper::Table(t));
        }
    }
    out
}

/// The advances of the glyphs of a font, in em (thousandths of text space for most fonts), as
/// readers place them: `/Widths` from `/FirstChar` and `/MissingWidth` for a simple font, `/W` and
/// `/DW` for a composite font with horizontal Identity codes, `/Widths` times the `/FontMatrix` for
/// a Type 3 font.
#[derive(Debug, Clone, PartialEq)]
pub struct Metrics {
    split: CodeSplit,
    /// A simple font: code 32 is the one `Tw` widens.
    pub simple: bool,
    widths: Widths,
}

#[derive(Debug, Clone, PartialEq)]
enum Widths {
    Simple {
        first: i64,
        widths: Vec<f64>,
        missing: f64,
    },
    Cid {
        default: f64,
        ranges: Vec<(u32, u32, f64)>,
    },
    /// A simple font whose widths are not known (a standard font without `/Widths`): every glyph
    /// is taken to be this wide.
    Estimated(f64),
}

/// One glyph of a string: its code, how many bytes the code has, and its advance in em.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub code: u32,
    pub len: usize,
    pub advance: f64,
}

impl Metrics {
    /// The widths are a lower bound only (a simple font without `/Widths`).
    pub fn estimated(&self) -> bool {
        matches!(self.widths, Widths::Estimated(_))
    }

    /// The glyphs of the bytes of a string.
    pub fn glyphs(&self, bytes: &[u8]) -> Vec<Glyph> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < bytes.len() {
            let (len, code) = self.split.next(bytes, pos);
            let advance = match &self.widths {
                Widths::Simple {
                    first,
                    widths,
                    missing,
                } => usize::try_from(i64::from(code) - first)
                    .ok()
                    .and_then(|i| widths.get(i).copied())
                    .unwrap_or(*missing),
                Widths::Cid { default, ranges } => ranges
                    .iter()
                    .rev()
                    .find(|(a, b, _)| code >= *a && code <= *b)
                    .map_or(*default, |r| r.2),
                Widths::Estimated(w) => *w,
            };
            out.push(Glyph { code, len, advance });
            pos += len;
        }
        out
    }
}

fn number(doc: &Doc, o: &Obj) -> Option<f64> {
    doc.resolve(o).num().filter(|v| v.is_finite())
}

/// What a glyph of a simple font whose widths are not known is taken to be wide, in em: less than
/// most glyphs of the standard fonts, so that a kern back past the glyphs before it starts a run of
/// its own (read in the order of the page as well as in the order of the stream).
pub const GLYPH_MIN: f64 = 0.25;

/// The metrics of a font dictionary, or `None` when they are not known (a vertical or non-Identity
/// composite font). A simple font without `/Widths` (a standard font) has estimated metrics: every
/// glyph [`GLYPH_MIN`] wide.
pub fn metrics(doc: &Doc, font: &Obj) -> Option<Metrics> {
    let subtype = doc.dget(font, "Subtype").name().unwrap_or("");
    if subtype == "Type0" {
        let split = composite_split(doc, font).ok()?;
        match doc.dget(font, "Encoding") {
            Obj::Name(n) if n == "Identity-H" => {}
            _ => return None,
        }
        let desc = match doc.dget(font, "DescendantFonts") {
            Obj::Array(a) if a.len() == 1 => doc.resolve(&a[0]),
            _ => return None,
        };
        let default = match desc.get("DW") {
            Some(v) => number(doc, v)?,
            None => 1000.0,
        } / 1000.0;
        let mut ranges = Vec::new();
        if let Some(w) = desc.get("W") {
            let Obj::Array(items) = doc.resolve(w) else {
                return None;
            };
            let mut i = 0;
            while i < items.len() {
                let first = u32::try_from(doc.resolve(&items[i]).int()?).ok()?;
                match doc.resolve(items.get(i + 1)?) {
                    Obj::Array(ws) => {
                        for (k, w) in ws.iter().enumerate() {
                            let c = first.checked_add(u32::try_from(k).ok()?)?;
                            ranges.push((c, c, number(doc, w)? / 1000.0));
                        }
                        i += 2;
                    }
                    last => {
                        let last = u32::try_from(last.int()?).ok()?;
                        let w = number(doc, items.get(i + 2)?)? / 1000.0;
                        ranges.push((first, last, w));
                        i += 3;
                    }
                }
            }
        }
        return Some(Metrics {
            split,
            simple: false,
            widths: Widths::Cid { default, ranges },
        });
    }
    let Obj::Array(ws) = doc.dget(font, "Widths") else {
        if subtype == "Type3" {
            return None;
        }
        return Some(Metrics {
            split: CodeSplit::Fixed(1),
            simple: true,
            widths: Widths::Estimated(GLYPH_MIN),
        });
    };
    let first = doc.dget(font, "FirstChar").int()?;
    let scale = if subtype == "Type3" {
        match doc.dget(font, "FontMatrix") {
            Obj::Array(m) if m.len() == 6 => number(doc, &m[0])?,
            _ => return None,
        }
    } else {
        0.001
    };
    let widths: Option<Vec<f64>> = ws
        .iter()
        .map(|w| number(doc, w).map(|v| v * scale))
        .collect();
    let desc = doc.dget(font, "FontDescriptor");
    let missing = desc
        .get("MissingWidth")
        .and_then(|v| number(doc, v))
        .unwrap_or(0.0)
        * scale;
    Some(Metrics {
        split: CodeSplit::Fixed(1),
        simple: true,
        widths: Widths::Simple {
            first,
            widths: widths?,
            missing,
        },
    })
}

/// What a font dictionary keeps: the characters its `ToUnicode` map and `/Differences` can show,
/// with the glyph numbers (codes) that show them.
pub struct FontTraces {
    pub subset: bool,
    pub chars: BTreeMap<char, Vec<u32>>,
    /// The `/CIDSet` bit string of a composite font, if there is one.
    pub cid_set: Option<Vec<u8>>,
}

pub fn traces(doc: &Doc, font: &Obj) -> FontTraces {
    let base = doc.dget(font, "BaseFont").name().unwrap_or("");
    let subset = base.len() > 7
        && base.as_bytes()[6] == b'+'
        && base[..6].bytes().all(|b| b.is_ascii_uppercase());
    let mut chars: BTreeMap<char, Vec<u32>> = BTreeMap::new();
    for m in to_unicode(doc, font, &CodeSplit::Fixed(1)) {
        if let Mapper::Cmap(cm, _, false) = m {
            for (code, c) in cm.entries() {
                chars.entry(c).or_default().push(code);
            }
        }
    }
    if let Obj::Dict(_) = doc.dget(font, "Encoding") {
        if let Obj::Array(a) = doc.dget(doc.dget(font, "Encoding"), "Differences") {
            let mut code = 0i64;
            for x in a {
                match doc.resolve(x) {
                    Obj::Int(i) => code = *i,
                    Obj::Name(n) => {
                        for c in glyph_chars(n).unwrap_or_default() {
                            if c != GAP {
                                chars.entry(c).or_default().push(code as u32);
                            }
                        }
                        code += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    // A composite font keeps its descriptor in the descendant font.
    let mut desc = doc.dget(font, "FontDescriptor");
    if let Obj::Array(d) = doc.dget(font, "DescendantFonts") {
        if let Some(first) = d.first() {
            desc = doc.dget(doc.resolve(first), "FontDescriptor");
        }
    }
    let cid_set = stream_bytes(doc, desc.get("CIDSet").unwrap_or(&Obj::Null));
    FontTraces {
        subset,
        chars,
        cid_set,
    }
}

/// All characters that can be told apart in a set of strings, for tests and reports.
pub fn char_set(text: &str) -> BTreeSet<char> {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_in_a_private_use_area_is_not_trusted() {
        for c in [
            '\u{E000}',
            '\u{F04F}',
            '\u{F8FF}',
            '\u{F0000}',
            '\u{10FFFD}',
        ] {
            assert!(is_private_use(c), "{c:?}");
            assert_eq!(trusted(c), GAP);
        }
        for c in ['O', '\u{D7FF}', '\u{F900}', '\u{FFFD}', '\u{1F600}'] {
            assert!(!is_private_use(c), "{c:?}");
            assert_eq!(trusted(c), c);
        }
        // A map that gives a letter and a private use character.
        let cm = CMap::parse(
            b"1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
              2 beginbfchar <0001> <004F> <0002> <F04F> endbfchar",
        );
        assert_eq!(
            cm.decode(&[0, 1, 0, 2], &CodeSplit::Fixed(2), false),
            ['O', GAP],
            "the private use character is a gap"
        );
        assert_eq!(Mapper::Ucs2.decode(&[0xE0, 0x00, 0, 0x41]), [GAP, 'A']);
    }

    #[test]
    fn winansi_and_macroman_differ_from_latin1() {
        let w = table(Base::WinAnsi);
        assert_eq!(w[0x92], Some('\u{2019}'));
        assert_eq!(w[0xE5], Some('å'));
        let m = table(Base::MacRoman);
        assert_eq!(m[0x8C], Some('å'));
        assert_eq!(m[0xBE], Some('æ'));
        assert_eq!(m[0xBF], Some('ø'));
        assert_eq!(table(Base::Standard)[0x27], Some('\u{2019}'));
        assert_eq!(table(Base::Standard)[0xFB], Some('ß'));
    }

    #[test]
    fn the_macroman_table_has_128_high_characters() {
        assert_eq!(MAC_HIGH.chars().count(), 128);
    }

    #[test]
    fn glyph_names_read() {
        let one = |n: &str| glyph_chars(n).map(|v| v.into_iter().collect::<String>());
        assert_eq!(one("A").as_deref(), Some("A"));
        assert_eq!(one("hyphen").as_deref(), Some("-"));
        assert_eq!(one("aring").as_deref(), Some("å"));
        assert_eq!(one("uni2019").as_deref(), Some("\u{2019}"));
        assert_eq!(one("Euro").as_deref(), Some("€"));
        assert_eq!(one("a.alt").as_deref(), Some("a"));
        assert_eq!(one("g23"), None);
    }

    #[test]
    fn glyph_names_of_several_characters_are_read_as_the_glyph_list_says() {
        let all = |n: &str| glyph_chars(n).map(|v| v.into_iter().collect::<String>());
        // `uni` with several groups of four digits: every group (the first one alone was read).
        assert_eq!(all("uni004F006C0061").as_deref(), Some("Ola"));
        assert_eq!(
            all("uni004E006F00720064006D0061006E006E").as_deref(),
            Some("Nordmann")
        );
        // Ligature names: each component mapped (one gap was read).
        assert_eq!(all("O_l_a").as_deref(), Some("Ola"));
        assert_eq!(all("N_o_r_d_m_a_n_n.sc").as_deref(), Some("Nordmann"));
        assert_eq!(all("f_f_i").as_deref(), Some("\u{FB03}"));
        assert_eq!(all("uni0041_B").as_deref(), Some("AB"));
        // `u` with four to six digits; a surrogate is no character.
        assert_eq!(all("u1D400").as_deref(), Some("\u{1D400}"));
        assert_eq!(all("uD800"), None);
        // A component that is not understood is a gap among the others.
        assert_eq!(all("O_g12_a").as_deref(), Some(format!("O{GAP}a").as_str()));
        // A `uni` name whose digits are not groups of four is not read as its first group.
        assert_eq!(all("uni004F00"), None);
    }

    fn at(cm: &CMap, code: u32) -> Option<String> {
        cm.lookup(2, code).map(|u| String::from_utf16_lossy(&u))
    }

    #[test]
    fn a_later_char_inside_a_range_changes_that_code_only() {
        // The range maps 0100.. to 0030.. (so 0130 is '`'); the char maps 0130 to 'Z'.
        let range = "1 beginbfrange <0100> <01FF> <0030> endbfrange";
        let single = "1 beginbfchar <0130> <005A> endbfchar";
        // The char comes later: it wins for its code, and the range still holds the codes around it.
        let cm = CMap::parse(format!("{range} {single}").as_bytes());
        assert_eq!(at(&cm, 0x0100).as_deref(), Some("0"));
        assert_eq!(at(&cm, 0x012F).as_deref(), Some("_"));
        assert_eq!(at(&cm, 0x0130).as_deref(), Some("Z"));
        assert_eq!(at(&cm, 0x0131).as_deref(), Some("a"));
        assert_eq!(at(&cm, 0x01FF).as_deref(), Some("\u{12F}"));
        assert_eq!(at(&cm, 0x0200), None);
        // The range comes later: it wins over the char.
        let cm = CMap::parse(format!("{single} {range}").as_bytes());
        assert_eq!(at(&cm, 0x0130).as_deref(), Some("`"));
        assert_eq!(at(&cm, 0x0131).as_deref(), Some("a"));
        assert_eq!(at(&cm, 0x0100).as_deref(), Some("0"));
    }

    #[test]
    fn a_range_cut_by_two_chars_keeps_its_three_parts() {
        let cm = CMap::parse(
            b"1 beginbfrange <0000> <00FF> <0100> endbfrange \
              2 beginbfchar <0010> <0041> <0020> <0042> endbfchar",
        );
        assert_eq!(at(&cm, 0x000F).as_deref(), Some("\u{10F}"));
        assert_eq!(at(&cm, 0x0010).as_deref(), Some("A"));
        assert_eq!(at(&cm, 0x0011).as_deref(), Some("\u{111}"));
        assert_eq!(at(&cm, 0x0020).as_deref(), Some("B"));
        assert_eq!(at(&cm, 0x0021).as_deref(), Some("\u{121}"));
        assert_eq!(at(&cm, 0x00FF).as_deref(), Some("\u{1FF}"));
        assert_eq!(cm.entries().len(), 256);
    }

    #[test]
    fn a_tounicode_map_with_chars_and_ranges() {
        let cm = CMap::parse(
            b"1 begincodespacerange <0000> <FFFF> endcodespacerange \
              2 beginbfchar <0101> <004F> <0102> <006C> endbfchar \
              1 beginbfrange <0110> <0112> <0061> endbfrange",
        );
        assert_eq!(
            cm.decode(&[1, 1, 1, 2, 1, 0x11, 9, 9], &CodeSplit::Fixed(2), false),
            ['O', 'l', 'b', GAP]
        );
    }

    /// A ToUnicode map with entries of two code lengths, as the probes of the re-review have it.
    fn two_length_map(one_byte: &[(u8, char)], two_byte: &[(u16, char)], space: &str) -> CMap {
        let mut text = format!(
            "1 begincodespacerange {space} endcodespacerange
"
        );
        text.push_str(&format!(
            "{} beginbfchar
",
            one_byte.len() + two_byte.len()
        ));
        for (code, c) in one_byte {
            text.push_str(&format!(
                "<{code:02X}> <{:04X}>
",
                u32::from(*c)
            ));
        }
        for (code, c) in two_byte {
            text.push_str(&format!(
                "<{code:04X}> <{:04X}>
",
                u32::from(*c)
            ));
        }
        text.push_str(
            "endbfchar
",
        );
        CMap::parse(text.as_bytes())
    }

    #[test]
    fn a_simple_font_cuts_one_byte_codes_whatever_the_code_space_of_its_map() {
        // The map declares two-byte codes; one-byte entries spell "Ola", two-byte entries for the
        // same bytes in pairs spell "x". The font is simple: its codes are one byte each.
        let cm = two_length_map(
            &[(1, 'O'), (2, 'l'), (3, 'a')],
            &[(0x0102, 'x'), (0x0301, 'x')],
            "<0000> <FFFF>",
        );
        assert_eq!(
            cm.decode(&[1, 2, 3], &CodeSplit::Fixed(1), false),
            ['O', 'l', 'a']
        );
    }

    #[test]
    fn a_two_byte_font_cuts_two_byte_codes_whatever_the_code_space_of_its_map() {
        // Identity-H codes; the map declares one-byte codes, its one-byte entries spell "x".
        let cm = two_length_map(
            &[(1, 'x'), (2, 'x')],
            &[(0x0101, 'O'), (0x0102, 'l')],
            "<00> <FF>",
        );
        assert_eq!(
            cm.decode(&[1, 1, 1, 2], &CodeSplit::Fixed(2), false),
            ['O', 'l']
        );
        // A code is looked up by its value: a one-byte entry serves a two-byte code of that value.
        let cm = two_length_map(&[(0x41, 'A')], &[], "<00> <FF>");
        assert_eq!(cm.decode(&[0, 0x41], &CodeSplit::Fixed(2), false), ['A']);
    }

    #[test]
    fn the_code_space_of_an_embedded_cmap_cuts_codes_of_mixed_lengths() {
        let split = CodeSplit::Ranges(vec![(1, 0x00, 0x80), (2, 0x8140, 0x9FFC)]);
        let cm = two_length_map(&[(0x41, 'A')], &[(0x8140, '\u{3000}')], "<00> <FF>");
        assert_eq!(
            cm.decode(&[0x41, 0x81, 0x40, 0x41], &split, false),
            ['A', '\u{3000}', 'A']
        );
    }
    #[test]
    fn every_copy_of_a_tounicode_map_is_a_reading() {
        // Object 9 twice: one copy spells "Ola", the other "xxx". Each is a reading of its own.
        let map = |a: &str, b: &str, c: &str| {
            let text = format!(
                "1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
                 3 beginbfchar <0001> <{a}> <0002> <{b}> <0003> <{c}> endbfchar"
            );
            format!(
                "9 0 obj\n<< /Length {} >>\nstream\n{text}\nendstream\nendobj\n",
                text.len()
            )
        };
        let buf = format!(
            "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /ToUnicode 9 0 R >>\nendobj\n{}{}",
            map("004F", "006C", "0061"),
            map("0078", "0078", "0078"),
        );
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        let readings: Vec<String> = mappers(&doc, &font)
            .iter()
            .map(|m| m.decode(&[0, 1, 0, 2, 0, 3]).into_iter().collect())
            .collect();
        assert!(readings.contains(&"Ola".to_owned()), "{readings:?}");
        assert!(readings.contains(&"xxx".to_owned()), "{readings:?}");
    }

    #[test]
    fn a_predefined_cmap_whose_code_lengths_are_not_known_is_not_read() {
        let buf = b"%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type0 /Encoding /90ms-RKSJ-H >>\nendobj\n";
        let doc = Doc::scan(buf);
        let font = doc.latest(7).expect("the font").value.clone();
        let m = mappers(&doc, &font);
        assert_eq!(m.len(), 1);
        assert!(m[0].unknown().is_some());
    }
    /// The readings of font object 7 of a small buffer that holds `objects` (bodies by number).
    fn readings(objects: &[(u32, &str)], shown: &[u8]) -> Vec<String> {
        let mut buf = String::from("%PDF-1.7\n");
        for (n, body) in objects {
            buf.push_str(&format!("{n} 0 obj\n{body}\nendobj\n"));
        }
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        mappers(&doc, &font)
            .iter()
            .map(|m| m.decode(shown).into_iter().collect())
            .collect()
    }

    #[test]
    fn symbol_and_zapf_dingbats_without_an_encoding_are_read_with_their_own() {
        // "abg" in Symbol is alpha, beta, gamma; "4" in ZapfDingbats is a check mark (U+2714).
        let r = readings(
            &[(7, "<< /Type /Font /Subtype /Type1 /BaseFont /Symbol >>")],
            b"abg D",
        );
        assert_eq!(r, ["\u{3B1}\u{3B2}\u{3B3} \u{394}"]);
        let r = readings(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Symbol,Bold >>",
            )],
            b"p",
        );
        assert_eq!(r, ["\u{3C0}"]);
        let r = readings(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>",
            )],
            b"4\xAC\xD5",
        );
        assert_eq!(r, ["\u{2714}\u{2460}\u{2192}"]);
        // A named base encoding is used as it is.
        let r = readings(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Symbol /Encoding /WinAnsiEncoding >>",
            )],
            b"abg",
        );
        assert_eq!(r, ["abg"]);
        assert!(symbol_encoding("Helvetica").is_none());
    }

    fn map_stream(entries: &str) -> String {
        let text = format!("1 begincodespacerange <00> <FF> endcodespacerange\n{entries}");
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len())
    }

    #[test]
    fn a_partial_tounicode_map_falls_back_to_the_encoding_code_by_code() {
        // The map has code 01 only ("O"); the other codes are WinAnsi letters.
        let map = map_stream("1 beginbfchar <01> <004F> endbfchar");
        let r = readings(
            &[
                (7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>"),
                (8, &map),
            ],
            b"\x01la",
        );
        assert!(r.contains(&"Ola".to_owned()), "{r:?}");
    }

    #[test]
    fn an_empty_destination_falls_back_to_the_encoding_as_pdfium_reads_it() {
        let map = map_stream("3 beginbfchar <01> <004F> <6C> <> <61> <> endbfchar");
        let r = readings(
            &[
                (7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>"),
                (8, &map),
            ],
            b"\x01la",
        );
        // PDFium's reading, and Poppler's (an empty destination gives nothing).
        assert!(r.contains(&"Ola".to_owned()), "{r:?}");
        assert!(r.contains(&"O".to_owned()), "{r:?}");
    }

    #[test]
    fn an_embedded_type1_font_without_a_base_encoding_uses_the_encoding_of_its_program() {
        let program = "%!PS-AdobeFont-1.0: P\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\ndup 1 /O put\ndup 2 /l put\ndup 3 /a put\nreadonly def\ncurrentfile eexec\n0000";
        let font_file = format!(
            "<< /Length {} >>\nstream\n{program}\nendstream",
            program.len()
        );
        for flags in [32, 4] {
            let r = readings(
                &[
                    (
                        7,
                        "<< /Type /Font /Subtype /Type1 /BaseFont /P /FontDescriptor 8 0 R >>",
                    ),
                    (
                        8,
                        &format!("<< /Type /FontDescriptor /Flags {flags} /FontFile 9 0 R >>"),
                    ),
                    (9, &font_file),
                ],
                b"\x01\x02\x03",
            );
            assert_eq!(r, ["Ola"], "flags {flags}");
        }
        // A program whose encoding cannot be read: the font is not known.
        let bad = "<< /Length 4 >>\nstream\nxxxx\nendstream";
        let buf = format!(
            "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /P /FontDescriptor 8 0 R >>\nendobj\n8 0 obj\n<< /Flags 32 /FontFile 9 0 R >>\nendobj\n9 0 obj\n{bad}\nendobj\n"
        );
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        let m = mappers(&doc, &font);
        assert!(m.iter().any(|m| m.unknown().is_some()), "{}", m.len());
    }

    #[test]
    fn a_control_code_of_a_latin_encoding_is_a_gap() {
        let r = readings(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            )],
            b"a\x01b",
        );
        assert_eq!(r, [format!("a{GAP}b")]);
    }

    #[test]
    fn the_widths_of_a_font_give_its_advances() {
        let buf = "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 65 /Widths [200 300] /FontDescriptor 8 0 R >>\nendobj\n8 0 obj\n<< /MissingWidth 100 >>\nendobj\n";
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        let m = metrics(&doc, &font).expect("known widths");
        let a: Vec<f64> = m.glyphs(b"ABC").iter().map(|g| g.advance).collect();
        assert_eq!(a, [0.2, 0.3, 0.1]);
        // A standard font without widths: every glyph is estimated at the minimum width.
        let buf =
            "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n";
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        let m = metrics(&doc, &font).expect("estimated widths");
        let a: Vec<f64> = m.glyphs(b"AB").iter().map(|g| g.advance).collect();
        assert_eq!(a, [GLYPH_MIN, GLYPH_MIN]);
        // A vertical composite font: not known.
        let buf = "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-V /DescendantFonts [8 0 R] >>\nendobj\n8 0 obj\n<< /Type /Font /Subtype /CIDFontType2 >>\nendobj\n";
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        assert!(metrics(&doc, &font).is_none());
    }

    /// An sfnt program with one cmap subtable of `platform`/`encoding`, as an ASCIIHex stream.
    fn truetype_program(platform: u16, encoding: u16, sub: &[u8]) -> String {
        let mut cmap = Vec::new();
        cmap.extend(0u16.to_be_bytes());
        cmap.extend(1u16.to_be_bytes());
        cmap.extend(platform.to_be_bytes());
        cmap.extend(encoding.to_be_bytes());
        cmap.extend(12u32.to_be_bytes());
        cmap.extend_from_slice(sub);
        let mut f = Vec::new();
        f.extend(0x0001_0000u32.to_be_bytes());
        f.extend(1u16.to_be_bytes());
        f.extend([0u8; 6]);
        f.extend(b"cmap");
        f.extend(0u32.to_be_bytes());
        f.extend(28u32.to_be_bytes());
        f.extend(u32::try_from(cmap.len()).unwrap().to_be_bytes());
        f.extend(cmap);
        let hex: String = f.iter().map(|b| format!("{b:02X}")).collect::<String>() + ">";
        format!(
            "<< /Length {} /Filter /ASCIIHexDecode >>\nstream\n{hex}\nendstream",
            hex.len()
        )
    }

    /// A format 4 subtable that gives the codes `lo..=hi` glyphs 1 and up.
    fn format4(lo: u16, hi: u16) -> Vec<u8> {
        let mut s = Vec::new();
        for v in [4u16, 32, 0, 4, 0, 0, 0, hi, 0xFFFF, 0, lo, 0xFFFF] {
            s.extend(v.to_be_bytes());
        }
        s.extend(1u16.wrapping_sub(lo).to_be_bytes());
        s.extend(1u16.to_be_bytes());
        s.extend([0u8; 4]);
        s
    }

    fn truetype_readings(program: &str, shown: &[u8]) -> Vec<String> {
        readings(
            &[
                (
                    7,
                    "<< /Type /Font /Subtype /TrueType /BaseFont /T /FontDescriptor 8 0 R >>",
                ),
                (8, "<< /Type /FontDescriptor /Flags 32 /FontFile2 9 0 R >>"),
                (9, program),
            ],
            shown,
        )
    }

    #[test]
    fn a_truetype_font_without_an_encoding_is_read_as_far_as_its_cmap_draws() {
        // A (3,1) cmap that draws the small letters only: "O" is drawn with a glyph that is not
        // known, so it is a gap in every reading, never a trusted "O".
        let program = truetype_program(3, 1, &format4(u16::from(b'a'), u16::from(b'z')));
        let r = truetype_readings(&program, b"Ola");
        assert!(!r.is_empty());
        for reading in &r {
            assert_eq!(reading, &format!("{GAP}la"), "{r:?}");
        }
        // Every letter drawn: read as the encodings say.
        let program = truetype_program(3, 1, &format4(0x20, 0x7E));
        let r = truetype_readings(&program, b"Ola");
        assert!(r.iter().all(|x| x == "Ola"), "{r:?}");
        // Only a (1,0) cmap (format 0): the codes are also read as Mac Roman codes.
        let mut f0 = Vec::new();
        f0.extend(0u16.to_be_bytes());
        f0.extend(262u16.to_be_bytes());
        f0.extend(0u16.to_be_bytes());
        f0.extend((0..=255u8).map(|c| if c >= 0x20 { 1 } else { 0 }));
        let program = truetype_program(1, 0, &f0);
        let r = truetype_readings(&program, b"\x8E");
        assert!(r.contains(&"\u{E9}".to_owned()), "{r:?}");
    }

    #[test]
    fn a_truetype_font_without_an_encoding_whose_cmap_cannot_be_read_is_not_known() {
        for program in [
            "<< /Length 4 >>\nstream\nxxxx\nendstream".to_owned(),
            // A (3,0) symbol cmap only.
            truetype_program(3, 0, &format4(0xF020, 0xF07E)),
            // A subtable format that is not read.
            truetype_program(3, 1, &[0, 2, 0, 0]),
        ] {
            let buf = format!(
                "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /TrueType /BaseFont /T /FontDescriptor 8 0 R >>\nendobj\n8 0 obj\n<< /Flags 32 /FontFile2 9 0 R >>\nendobj\n9 0 obj\n{program}\nendobj\n"
            );
            let doc = Doc::scan(buf.as_bytes());
            let font = doc.latest(7).expect("the font").value.clone();
            let m = mappers(&doc, &font);
            assert!(m.iter().any(|m| m.unknown().is_some()), "{program}");
        }
        // With a base encoding named, the cmap is not needed.
        let r = readings(
            &[
                (
                    7,
                    "<< /Type /Font /Subtype /TrueType /BaseFont /T /Encoding /WinAnsiEncoding /FontDescriptor 8 0 R >>",
                ),
                (8, "<< /Flags 32 /FontFile2 9 0 R >>"),
                (9, "<< /Length 4 >>\nstream\nxxxx\nendstream"),
            ],
            b"Ola",
        );
        assert_eq!(r, ["Ola"]);
    }

    #[test]
    fn a_map_with_codes_of_two_lengths_is_also_read_with_the_other_length_first() {
        // Code 01 is "O" as a one-byte entry and "Q" as a two-byte entry of the same value.
        let map = map_stream("2 beginbfchar <01> <004F> <0001> <0051> endbfchar");
        let r = readings(
            &[
                (7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>"),
                (8, &map),
            ],
            b"\x01la",
        );
        assert!(r.contains(&"Ola".to_owned()), "{r:?}");
        assert!(r.contains(&"Qla".to_owned()), "{r:?}");
    }

    #[test]
    fn differences_with_names_of_several_characters_are_read_whole() {
        for (d1, d2) in [
            ("uni004F006C0061", "uni004E006F00720064006D0061006E006E"),
            ("O_l_a", "N_o_r_d_m_a_n_n"),
        ] {
            let r = readings(
                &[(7, &format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [1 /{d1} /{d2} /space] >> >>"))],
                b"\x01\x03\x02",
            );
            assert!(r.iter().all(|x| x == "Ola Nordmann"), "{d1}: {r:?}");
        }
    }

    /// The readings of an embedded Type 1 font without an encoding whose program is `program`.
    fn type1_readings(program: &str) -> Vec<Mapper> {
        let font_file = format!(
            "<< /Length {} >>\nstream\n{program}\nendstream",
            program.len()
        );
        let buf = format!(
            "%PDF-1.7\n7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /P /FontDescriptor 8 0 R >>\nendobj\n8 0 obj\n<< /Flags 32 /FontFile 9 0 R >>\nendobj\n9 0 obj\n{font_file}\nendobj\n"
        );
        let doc = Doc::scan(buf.as_bytes());
        let font = doc.latest(7).expect("the font").value.clone();
        mappers(&doc, &font)
    }

    #[test]
    fn the_encoding_of_a_type1_program_is_read_as_postscript() {
        let real = "/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\ndup 65 /O put\ndup 66 /l put\ndup 67 /a put\nreadonly def\n";
        let read = |program: &str| -> Vec<String> {
            type1_readings(program)
                .iter()
                .map(|m| m.decode(b"ABC").into_iter().collect())
                .collect()
        };
        // A decoy in a comment, in a string, and a key that only starts with the name: the real
        // encoding is read.
        for decoy in [
            "% /Encoding StandardEncoding def\n",
            "/Notice (/Encoding StandardEncoding def) readonly def\n",
            "/EncodingX StandardEncoding def\n",
        ] {
            let program = format!("%!PS-AdobeFont-1.0: P\n{decoy}11 dict begin\n{real}currentdict end\ncurrentfile eexec\n0000");
            assert_eq!(read(&program), ["Ola"], "{decoy}");
        }
        // `/Encoding StandardEncoding def` read as such.
        let standard = "%!PS-AdobeFont-1.0: P\n/Encoding StandardEncoding def\ncurrentfile eexec\n";
        assert_eq!(read(standard), ["ABC"]);
        // Two definitions, a form that is not read, a string that does not end: not known.
        for program in [
            format!("{real}/Encoding StandardEncoding def\ncurrentfile eexec\n"),
            "/Encoding MyEncoding def\ncurrentfile eexec\n".to_owned(),
            "/Encoding 256 array dup 65 /O put 3 index def\ncurrentfile eexec\n".to_owned(),
            format!("/Notice (unended {real}"),
        ] {
            let m = type1_readings(&program);
            assert!(m.iter().any(|m| m.unknown().is_some()), "{program}");
        }
        // A definition inside a procedure is not the font's.
        let program =
            format!("/x {{ /Encoding StandardEncoding def }} def\n{real}currentfile eexec\n");
        assert_eq!(read(&program), ["Ola"]);
    }

    /// A CFF program with one font whose Top DICT is `top`.
    fn cff(top: &[u8]) -> Vec<u8> {
        let mut d = vec![1, 0, 4, 1];
        // Name INDEX: one name "A".
        d.extend([0, 1, 1, 1, 2, b'A']);
        // Top DICT INDEX.
        d.extend([0, 1, 1, 1, u8::try_from(top.len() + 1).unwrap()]);
        d.extend_from_slice(top);
        d
    }

    #[test]
    fn a_real_number_in_a_cff_top_dict_is_read_and_never_taken_as_zero() {
        // `0 Encoding`: StandardEncoding.
        assert!(cff_encoding(&cff(&[139, 16])).is_ok());
        // `1e3 Encoding` (a real: nibbles 1 E 3 end): an encoding of the program's own at offset
        // 1000, which is not read (it was read as 0, StandardEncoding).
        assert!(cff_encoding(&cff(&[30, 0x1B, 0x3F, 16])).is_err());
        // `0.0 Encoding` is StandardEncoding.
        assert!(cff_encoding(&cff(&[30, 0x0A, 0x0F, 16])).is_ok());
        // `0.5 Encoding`: not a whole number.
        assert!(cff_encoding(&cff(&[30, 0x0A, 0x5F, 16])).is_err());
        // A real with a nibble that is no part of a number, or with no end.
        assert!(cff_encoding(&cff(&[30, 0x1D, 0xFF, 16])).is_err());
        assert!(cff_encoding(&cff(&[30, 0x11, 0x11])).is_err());
        // A real operand of another key before the encoding is skipped correctly.
        assert!(cff_encoding(&cff(&[30, 0x1A, 0x5F, 12, 8, 139, 16])).is_ok());
        assert_eq!(cff_real(&[0x1B, 0x3F], &mut 0), Some(1000.0));
        assert_eq!(cff_real(&[0xE2, 0xA5, 0xC1, 0xFF], &mut 0), Some(-2.5e-1));
    }

    #[test]
    fn a_symbolic_font_with_a_full_tounicode_map_has_no_gap_in_any_reading() {
        // A TrueType subset as LibreOffice and Ghostscript write it: /Flags 4, no /Encoding, a
        // ToUnicode map for every code it shows.
        let map = map_stream("3 beginbfchar <01> <004F> <02> <006C> <03> <0061> endbfchar");
        let r = readings(
            &[
                (7, "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+T /FontDescriptor 8 0 R /ToUnicode 9 0 R >>"),
                (8, "<< /Type /FontDescriptor /Flags 4 /FontFile2 10 0 R >>"),
                (9, &map),
                (10, "<< /Length 4 >>\nstream\n\x00\x01\x00\x00\nendstream"),
            ],
            b"\x01\x02\x03",
        );
        assert!(!r.is_empty());
        assert!(r.iter().all(|x| x == "Ola"), "{r:?}");
    }

    #[test]
    fn a_font_whose_encoding_cannot_be_read_is_read_through_its_tounicode_map() {
        // A nonsymbolic TrueType font with a (3,0) cmap only, and a Type 1 font whose program has
        // no readable encoding: with a map for every code shown they are read through the map;
        // a code the map does not cover is a gap.
        let map = map_stream("3 beginbfchar <01> <004F> <02> <006C> <03> <0061> endbfchar");
        let tt = truetype_program(3, 0, &format4(0xF000, 0xF0FF));
        for (font, program) in [
            ("<< /Type /Font /Subtype /TrueType /BaseFont /T /FontDescriptor 8 0 R /ToUnicode 9 0 R >>", tt.as_str()),
            ("<< /Type /Font /Subtype /Type1 /BaseFont /P /FontDescriptor 8 0 R /ToUnicode 9 0 R >>", "<< /Length 4 >>\nstream\nxxxx\nendstream"),
        ] {
            let ff = if font.contains("TrueType") { "FontFile2" } else { "FontFile" };
            let desc = format!("<< /Type /FontDescriptor /Flags 32 /{ff} 10 0 R >>");
            let r = readings(&[(7, font), (8, &desc), (9, &map), (10, program)], b"\x01\x02\x03\x04");
            assert!(!r.is_empty(), "{font}");
            assert!(r.iter().all(|x| *x == format!("Ola{GAP}")), "{font}: {r:?}");
        }
    }

    #[test]
    fn the_encoding_is_also_read_first_so_a_map_cannot_hide_what_the_glyphs_show() {
        // The map says code 4F ("O" in WinAnsi) is "x": the glyph still shows "O".
        let map = map_stream("1 beginbfchar <4F> <0078> endbfchar");
        let r = readings(
            &[
                (7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>"),
                (8, &map),
            ],
            b"Ola",
        );
        assert!(r.contains(&"xla".to_owned()), "{r:?}");
        assert!(r.contains(&"Ola".to_owned()), "{r:?}");
    }
}
