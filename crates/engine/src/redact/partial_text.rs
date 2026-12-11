//! Partial redaction of text: only the characters a region meets go, and what stays of their run
//! of text is written again where it was.
//!
//! A mark of kind [`MarkKind::Partial`](partridge_protocol::MarkKind::Partial) takes, of a run of
//! text (a text object of the page), only the glyphs whose characters it meets: a character goes
//! when its tight box (`FPDFText_GetCharBox`) or its loose box (`FPDFText_GetLooseCharBox`) meets
//! the region grown by a point (V5). A glyph that stands for several characters (a ligature) goes
//! whole when one of them is met. What stays of the run is made again as new text objects, each at
//! the exact origin of its first glyph (`FPDFText_GetCharOrigin`), with the font, the size, the
//! matrix, the render mode and the colours of the run, the original codes of its glyphs
//! (`FPDFText_SetCharcodes`) and the place of every glyph after the first (`FPDFText_SetPositions`):
//! PDFium writes them as one `TJ` with the offsets that put each glyph where it was, so the kerning,
//! the spacing of characters and words and the horizontal scaling of the run are kept without
//! being written. The new objects carry no marked content (no `/ActualText`, no `/Alt`).
//!
//! The codes are not something PDFium gives for a text object. They are read from the content
//! PDFium itself writes for it ([`read_codes`]): on a scratch copy of the document every text
//! object of the marked pages is changed (moved by nothing), PDFium writes each as one `BT` ..
//! `ET` with one string, and those strings are read with the code width of their font
//! ([`crate::scrub::facts::shown_codes`]). The glyphs of a run are the characters PDFium reads in
//! it grouped by their origin (the characters of one ligature share theirs); their number must be
//! the number of codes, else the run is not split.
//!
//! What is split ([`decide`]): a run of text of the page itself (not inside a form object), drawn
//! horizontally (its matrix turns and skews nothing and mirrors nothing, every character's angle is
//! 0), in a render mode that is not a clip (0 to 3), whose font is simple and not Type 3, or
//! composite with `Identity-H`, with no character of a script whose glyphs a reader shapes or
//! orders (Arabic, Hebrew and the other right-to-left scripts, Thai, Lao, the Indic scripts,
//! Tibetan, Myanmar, Khmer, and more), whose glyphs lie on one baseline. Every other run that a
//! region meets goes whole (as with a mark of kind `Objects`), and so does a run a region of kind
//! `Objects` meets.
//!
//! The damage check ([`read_back`] and the drawings of the plan): every part made again is read
//! back from the page as PDFium wrote it (the characters and the origin of each glyph), and the page
//! is drawn: outside the regions and the glyphs that go nothing may look different. A run whose
//! parts fail is split again by words, then glyph by glyph ([`Level`]); if that fails too, the run
//! goes whole. Nothing that fails the check is written.

use std::collections::{BTreeMap, HashMap};
use std::os::raw::{c_double, c_float, c_int, c_uint};

use pdfium_render::prelude::*;

use super::marks::{meets, ordered};
use crate::edit::image::RawPage;

const OBJ_TEXT: c_int = 1;
/// The most characters of a page that are read.
const MAX_CHARS: c_int = 4_000_000;
/// How far (in points) a glyph read back may lie from where it was, and how far from its baseline
/// a glyph of a run may lie (along the run's own up) and still be on it.
pub(crate) const POSITION_TOLERANCE: f64 = 0.02;
/// Two characters whose origins are closer than this (in points) are one glyph.
const SAME_ORIGIN: f64 = 1e-3;
/// How far (in radians) the angle of a character may be from 0.
const FLAT_ANGLE: f32 = 1e-3;
/// How large the turning and skewing parts of a run's matrix may be, as a share of its scale.
const FLAT_MATRIX: f32 = 1e-5;

/// How finely a run of text is split, from the first try to the last (see the module).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    /// One new object for each stretch of glyphs that stay.
    Runs,
    /// One for each word that stays.
    Words,
    /// One for each glyph that stays.
    Glyphs,
    /// The run goes whole.
    Whole,
}

impl Level {
    pub(crate) fn next(self) -> Level {
        match self {
            Level::Runs => Level::Words,
            Level::Words => Level::Glyphs,
            Level::Glyphs | Level::Whole => Level::Whole,
        }
    }
}

/// How finely each run of text was asked to be split: by page (from 0) and place of the run among
/// the objects of the page. Runs not named are split as [`Level::Runs`].
pub(crate) type Levels = BTreeMap<(u32, u32), Level>;

/// The codes of the text objects of a page, by their place among the objects of the page, each
/// with the characters PDFium reads for it.
pub(crate) type PageCodes = BTreeMap<u32, Vec<(u32, String)>>;

/// The codes of the text objects of the pages `pages` (from 0) of the document in `bytes` (see the
/// module). A page whose codes cannot be read is missing; a run whose codes cannot be read is
/// missing from its page. Either way such runs go whole.
pub(crate) fn read_codes(pdfium: &Pdfium, bytes: &[u8], pages: &[u32]) -> BTreeMap<u32, PageCodes> {
    let mut out = BTreeMap::new();
    if pages.is_empty() {
        return out;
    }
    let Ok(scratch) = pdfium.load_pdf_from_byte_slice(bytes, None) else {
        return out;
    };
    let mut texts: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &p in pages {
        let Ok(raw) = RawPage::load(&scratch, p) else {
            continue;
        };
        let mut list = Vec::new();
        let mut whole = true;
        for i in 0..raw.count() {
            let Some(o) = raw.object(i as u32) else {
                whole = false;
                break;
            };
            // SAFETY: the object belongs to the loaded page; a move by nothing only marks it changed.
            unsafe {
                if raw.b.FPDFPageObj_GetType(o) == OBJ_TEXT {
                    raw.b.FPDFPageObj_Transform(o, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
                    list.push(i as u32);
                }
            }
        }
        if whole && !list.is_empty() && raw.regenerate().is_ok() {
            texts.insert(p, list);
        }
    }
    let Ok(saved) = scratch.save_to_bytes() else {
        return out;
    };
    let read: Vec<u32> = texts.keys().copied().collect();
    let Ok(shown) = crate::scrub::facts::shown_codes(&saved, &read) else {
        return out;
    };
    drop(saved);
    // A page whose graphics states set overprint: its runs are not split (the new objects would
    // not overprint, and PDFium does not say which runs do).
    let Ok(overprint) = crate::scrub::facts::overprint_pages(bytes, &read) else {
        return out;
    };
    // The objects as the document draws them (PDFium does not write a soft mask again, so the
    // scratch copy no longer has it).
    let Ok(original) = pdfium.load_pdf_from_byte_slice(bytes, None) else {
        return out;
    };
    for (p, list) in texts {
        let Some(objects) = shown.get(&p) else {
            continue;
        };
        if objects.len() != list.len() || overprint.contains(&p) {
            continue;
        }
        let Some(blended) = blended(&original, p, &list) else {
            continue;
        };
        let codes: BTreeMap<u32, Vec<u32>> = list
            .iter()
            .zip(objects)
            .filter(|(i, _)| !blended.contains(i))
            .filter_map(|(i, c)| c.clone().map(|c| (*i, c)))
            .collect();
        if let Some(read) = read_characters(&scratch, p, &codes) {
            out.insert(p, read);
        }
    }
    out
}

/// The runs of text of `list` (places on page `p` of `original`, a copy of the document as it was
/// read, thrown away after) drawn with a blend mode other than Normal or a soft mask in their
/// graphics state: the new objects of a split run would draw without them, so such a run goes
/// whole. PDFium tells it by `FPDFPageObj_HasTransparency`, which also counts a fill alpha below one
/// (which the new objects keep): that alpha is set to one on the copy first. `None` when the page
/// cannot be read.
fn blended(original: &PdfDocument<'_>, p: u32, list: &[u32]) -> Option<Vec<u32>> {
    let raw = RawPage::load(original, p).ok()?;
    let b = raw.b;
    let mut out = Vec::new();
    for &i in list {
        let o = raw.object(i)?;
        let (mut r, mut g, mut bl, mut a) = (0 as c_uint, 0 as c_uint, 0 as c_uint, 0 as c_uint);
        // SAFETY: the object belongs to the loaded page of the copy, which is thrown away; the
        // out-parameters are written by the call.
        unsafe {
            if !b.is_true(b.FPDFPageObj_GetFillColor(o, &mut r, &mut g, &mut bl, &mut a)) {
                out.push(i);
                continue;
            }
            if a != 255 && !b.is_true(b.FPDFPageObj_SetFillColor(o, r, g, bl, 255)) {
                out.push(i);
                continue;
            }
            if b.is_true(b.FPDFPageObj_HasTransparency(o)) {
                out.push(i);
            }
        }
    }
    Some(out)
}

/// The most codes of one page whose characters are read.
const MAX_PROBES: usize = 20_000;

/// The characters PDFium reads for each of the codes `codes` (by the place of their text object on
/// page `p` of the scratch copy, whose content PDFium wrote again): each distinct code of each run
/// is drawn alone, in a new text object with the run's font, on the page emptied of everything
/// else, and its characters are read from the text page. A code PDFium reads as nothing (a space
/// it leaves out) reads as an empty text. `None` when that cannot be done.
fn read_characters(
    scratch: &PdfDocument<'_>,
    p: u32,
    codes: &BTreeMap<u32, Vec<u32>>,
) -> Option<PageCodes> {
    let document = crate::annots::raw_document(scratch)?;
    let raw = RawPage::load(scratch, p).ok()?;
    let b = raw.b;
    // The font of each run, before the page is emptied (the probes hold the fonts).
    let mut fonts: Vec<(u32, FPDF_FONT)> = Vec::new();
    for &i in codes.keys() {
        let o = raw.object(i)?;
        // SAFETY: the object belongs to the loaded page.
        unsafe {
            if b.FPDFPageObj_GetType(o) != OBJ_TEXT {
                return None;
            }
            let font = b.FPDFTextObj_GetFont(o);
            if font.is_null() {
                return None;
            }
            fonts.push((i, font));
        }
    }
    // One probe for each distinct code of each run.
    let mut probes: Vec<FPDF_PAGEOBJECT> = Vec::new();
    let mut seen: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    let mut fine = true;
    'runs: for (i, font) in &fonts {
        for &c in &codes[i] {
            if seen.contains_key(&(*i, c)) {
                continue;
            }
            if probes.len() >= MAX_PROBES {
                fine = false;
                break 'runs;
            }
            // SAFETY: a new object with a font of this document, destroyed below unless it is put
            // on the page; one code is written.
            unsafe {
                let t = b.FPDFPageObj_CreateTextObj(document, *font, 10.0);
                if t.is_null() {
                    fine = false;
                    break 'runs;
                }
                probes.push(t);
                if !b.is_true(b.FPDFText_SetCharcodes(t, &c, 1)) {
                    fine = false;
                    break 'runs;
                }
            }
            seen.insert((*i, c), probes.len() - 1);
        }
    }
    if !fine {
        for t in probes {
            // SAFETY: made above and on no page.
            unsafe { b.FPDFPageObj_Destroy(t) };
        }
        return None;
    }
    // The page emptied, and each probe put on it at a place of its own.
    // SAFETY (each call): the objects belong to the loaded page and are taken off and destroyed
    // once; a probe is ours until it is put on the page, and the page's after.
    unsafe {
        for i in (0..raw.count()).rev() {
            let Some(o) = raw.object(i as u32) else {
                for t in probes {
                    b.FPDFPageObj_Destroy(t);
                }
                return None;
            };
            if b.is_true(b.FPDFPage_RemoveObject(raw.page, o)) {
                b.FPDFPageObj_Destroy(o);
            }
        }
        for (n, t) in probes.iter().enumerate() {
            let at = FS_MATRIX {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e: 20.0 + 40.0 * (n % 20) as f32,
                f: 20.0 + 30.0 * (n / 20) as f32,
            };
            b.FPDFPageObj_SetMatrix(*t, &at);
            b.FPDFPage_InsertObject(raw.page, *t);
        }
    }
    let read = chars_by_object(&raw)?;
    let text_of = |t: FPDF_PAGEOBJECT| -> String {
        read.get(&(t as usize))
            .map(|cs| cs.iter().map(|c| c.c).collect())
            .unwrap_or_default()
    };
    let mut out = PageCodes::new();
    for (i, _) in &fonts {
        let list = codes[i]
            .iter()
            .map(|c| (*c, text_of(probes[seen[&(*i, *c)]])))
            .collect();
        out.insert(*i, list);
    }
    Some(out)
}

/// One glyph of a run of text: the characters PDFium reads for it, its origin, its box (tight and
/// loose together, in user space), whether a region of kind partial meets it, and whether it is
/// only white space.
#[derive(Debug, Clone)]
pub(crate) struct Glyph {
    pub text: String,
    pub origin: (f64, f64),
    pub rect: [f32; 4],
    pub met: bool,
    pub blank: bool,
}

/// One part of a run that is made again: the codes of its glyphs, the place of each glyph after
/// the first along the run (in the run's text space, as `FPDFText_SetPositions` takes it), and the
/// glyphs (what is read back).
#[derive(Debug, Clone)]
pub(crate) struct Part {
    pub codes: Vec<u32>,
    pub positions: Vec<f32>,
    pub glyphs: Vec<Glyph>,
}

/// A run of text that is split: its place among the objects of the page, its bounds before (user
/// space), the parts made again, and the boxes (user space) of the stretches of glyphs that go.
#[derive(Debug, Clone)]
pub(crate) struct Rebuild {
    pub index: u32,
    /// How finely it is split.
    pub level: Level,
    pub bounds: [f32; 4],
    pub parts: Vec<Part>,
    pub gone: Vec<[f32; 4]>,
}

/// What becomes of a run of text that a region meets (by its bounds or its characters).
#[derive(Debug, Clone)]
pub(crate) enum Decision {
    /// No glyph of it is met (only its bounds, which may be larger than its glyphs): it stays as
    /// it is.
    Untouched,
    /// It goes whole.
    Whole,
    /// It is split.
    Rebuild(Rebuild),
}

/// One character of a text page, as the split reads it.
struct Char {
    c: char,
    origin: Option<(f64, f64)>,
    tight: Option<[f32; 4]>,
    loose: Option<[f32; 4]>,
    angle: f32,
}

/// Whether `c` belongs to a script whose glyphs a reader shapes or puts in order (see the module):
/// such text is never split.
pub(crate) fn complex(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x08FF // Hebrew, Arabic, Syriac, Thaana, NKo, Samaritan, Mandaic, Arabic Extended
        | 0x0900..=0x0DFF // the Indic scripts and Sinhala
        | 0x0E00..=0x0FFF // Thai, Lao, Tibetan
        | 0x1000..=0x109F // Myanmar
        | 0x1100..=0x11FF // Hangul Jamo (joined into syllables by the reader)
        | 0x1700..=0x177F // Tagalog, Hanunoo, Buhid, Tagbanwa
        | 0x1780..=0x17FF // Khmer
        | 0x1800..=0x18AF // Mongolian
        | 0x1900..=0x19FF // Limbu, Tai Le, New Tai Lue, Khmer symbols
        | 0x1A00..=0x1AAF // Buginese, Tai Tham
        | 0x1B00..=0x1BFF // Balinese, Sundanese, Batak
        | 0x1C00..=0x1C4F // Lepcha
        | 0x1CC0..=0x1CFF // Sundanese supplement, Vedic extensions
        | 0x200C..=0x200F // joiners and direction marks
        | 0x202A..=0x202E // direction embeddings
        | 0x2066..=0x2069 // direction isolates
        | 0xA800..=0xABFF // more Indic and South-East Asian scripts, Hangul Jamo extended A
        | 0xD7B0..=0xD7FF // Hangul Jamo extended B
        | 0xFB1D..=0xFDFF // Hebrew and Arabic presentation forms
        | 0xFE70..=0xFEFF // Arabic presentation forms B
        | 0x10800..=0x10FFF // historic right-to-left scripts
        | 0x11000..=0x11FFF // historic Indic scripts
        | 0x16100..=0x16FFF // Gurung Khema, Kirat Rai, Pahawh Hmong, Miao and more
        | 0x1E100..=0x1E5FF // Nyiakeng Puachue Hmong, Toto, Wancho, Nag Mundari, Ol Onal
        | 0x1E800..=0x1EFFF // more right-to-left scripts
    )
}

fn bounds(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<[f32; 4]> {
    let (mut l, mut b, mut r, mut t) = (0f32, 0f32, 0f32, 0f32);
    // SAFETY: the object belongs to the loaded page; four floats receive the answer.
    let ok = unsafe {
        raw.b
            .FPDFPageObj_GetBounds(o, &mut l, &mut b, &mut r, &mut t)
    };
    if !raw.b.is_true(ok) {
        return None;
    }
    ordered([l, b, r, t])
}

/// The matrix of a text object (`[a, b, c, d, e, f]`).
fn matrix(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<[f32; 6]> {
    let mut m = FS_MATRIX {
        a: 0.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        e: 0.0,
        f: 0.0,
    };
    // SAFETY: the object belongs to the loaded page; the matrix is written by the call.
    let ok = unsafe { raw.b.FPDFPageObj_GetMatrix(o, &mut m) };
    let v = [m.a, m.b, m.c, m.d, m.e, m.f];
    (raw.b.is_true(ok) && v.iter().all(|x| x.is_finite())).then_some(v)
}

/// Whether a run drawn with matrix `m` is drawn horizontally: no turn, no skew, no mirror.
fn flat(m: &[f32; 6]) -> bool {
    let scale = m[0].abs().max(m[3].abs());
    m[0] > 0.0
        && m[3] > 0.0
        && m[1].abs() <= FLAT_MATRIX * scale
        && m[2].abs() <= FLAT_MATRIX * scale
}

/// The characters of every text object of the page (not those PDFium makes up between words and
/// lines), by object, in the order of the text page. `None` when the text page cannot be read.
fn chars_by_object(raw: &RawPage<'_>) -> Option<HashMap<usize, Vec<Char>>> {
    // SAFETY: the page is loaded; the text page is closed below.
    let text = unsafe { raw.b.FPDFText_LoadPage(raw.page) };
    if text.is_null() {
        return None;
    }
    // SAFETY: the text page is loaded.
    let n = unsafe { raw.b.FPDFText_CountChars(text) };
    let mut out: HashMap<usize, Vec<Char>> = HashMap::new();
    let ok = (0..=MAX_CHARS).contains(&n);
    for i in 0..if ok { n } else { 0 } {
        // SAFETY (each call): the index is below the count of the loaded text page.
        unsafe {
            if raw.b.FPDFText_IsGenerated(text, i) == 1 {
                continue;
            }
            let o = raw.b.FPDFText_GetTextObject(text, i);
            if o.is_null() {
                continue;
            }
            let c = char::from_u32(raw.b.FPDFText_GetUnicode(text, i)).unwrap_or('\u{FFFD}');
            let (mut x, mut y) = (0 as c_double, 0 as c_double);
            let origin = raw
                .b
                .is_true(raw.b.FPDFText_GetCharOrigin(text, i, &mut x, &mut y))
                .then_some((x, y))
                .filter(|(x, y)| x.is_finite() && y.is_finite());
            let (mut l, mut r, mut b, mut t) = (0 as c_double, 0 as c_double, 0 as c_double, 0.0);
            let tight = raw
                .b
                .is_true(
                    raw.b
                        .FPDFText_GetCharBox(text, i, &mut l, &mut r, &mut b, &mut t),
                )
                .then(|| ordered([l as f32, b as f32, r as f32, t as f32]))
                .flatten();
            let mut rect = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            };
            let loose = raw
                .b
                .is_true(raw.b.FPDFText_GetLooseCharBox(text, i, &mut rect))
                .then(|| ordered([rect.left, rect.bottom, rect.right, rect.top]))
                .flatten();
            let angle = raw.b.FPDFText_GetCharAngle(text, i);
            out.entry(o as usize).or_default().push(Char {
                c,
                origin,
                tight,
                loose,
                angle,
            });
        }
    }
    // SAFETY: loaded above, closed once.
    unsafe { raw.b.FPDFText_ClosePage(text) };
    ok.then_some(out)
}

/// The characters of one run grouped into its glyphs (one for each run of characters at one
/// origin). `None` when a character cannot be placed.
fn glyphs_of(chars: &[Char], hit: &dyn Fn([f32; 4]) -> bool) -> Option<Vec<Glyph>> {
    let mut out: Vec<Glyph> = Vec::new();
    for ch in chars {
        let origin = ch.origin?;
        let tight = ch.tight?;
        let loose = ch.loose?;
        let rect = [
            tight[0].min(loose[0]),
            tight[1].min(loose[1]),
            tight[2].max(loose[2]),
            tight[3].max(loose[3]),
        ];
        let met = hit(tight) || hit(loose);
        let same = out.last().is_some_and(|g| {
            (g.origin.0 - origin.0).abs() < SAME_ORIGIN
                && (g.origin.1 - origin.1).abs() < SAME_ORIGIN
        });
        match out.last_mut() {
            Some(g) if same => {
                g.text.push(ch.c);
                g.rect = [
                    g.rect[0].min(rect[0]),
                    g.rect[1].min(rect[1]),
                    g.rect[2].max(rect[2]),
                    g.rect[3].max(rect[3]),
                ];
                g.met |= met;
                g.blank &= ch.c.is_whitespace();
            }
            _ => out.push(Glyph {
                text: ch.c.to_string(),
                origin,
                rect,
                met,
                blank: ch.c.is_whitespace(),
            }),
        }
    }
    Some(out)
}

/// The code of each glyph of a run (by its place in `glyphs`): the codes of the run (each with the
/// characters PDFium reads for it drawn alone) are paired with its glyphs in order.
///
/// - A code read as characters that are not white space pairs with the next glyph, which must
///   read the same.
/// - A code read as white space pairs with the next glyph when that is white space too, or else is
///   one PDFium left out of the text page (it may put a space of its own there).
/// - A code read as nothing (PDFium reads some glyphs only next to others: a lone space, a lone
///   ligature) pairs with the next glyph, or is left out when that glyph is the one the next code
///   read as characters stands for.
///
/// A code left out draws nothing that is read, and is not written again: what is written is read
/// back and drawn again before it is kept (see the module), so a wrong pairing never stands.
/// `None` when the two do not pair (then the run is not split).
fn paired(codes: &[(u32, String)], glyphs: &[Glyph]) -> Option<Vec<u32>> {
    let blank = |t: &str| t.chars().all(char::is_whitespace);
    let mut out = Vec::with_capacity(glyphs.len());
    let mut j = 0;
    for (k, (code, text)) in codes.iter().enumerate() {
        let next = glyphs.get(j);
        if !blank(text) {
            if next.is_some_and(|g| g.text == *text) {
                out.push(*code);
                j += 1;
                continue;
            }
            return None;
        }
        // The glyph the next code that reads as characters stands for: this one is left out when
        // the next glyph is that one.
        let ahead = codes[k + 1..].iter().find(|(_, t)| !blank(t));
        let left_out = match (next, ahead) {
            (None, _) => true,
            (Some(g), Some((_, t))) => g.text == *t,
            (Some(_), None) => false,
        };
        if left_out {
            continue;
        }
        match next {
            Some(g) if text.is_empty() || g.blank => {
                out.push(*code);
                j += 1;
            }
            _ => continue,
        }
    }
    (j == glyphs.len() && !glyphs.is_empty()).then_some(out)
}

/// The stretches of glyphs (places in `glyphs`) that are made again at `level`: never starting or
/// ending with white space (whose place PDFium may not give where its code is).
fn stretches(glyphs: &[Glyph], level: Level) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let cut = |cur: &mut Vec<usize>, out: &mut Vec<Vec<usize>>| {
        while cur.last().is_some_and(|&i| glyphs[i].blank) {
            cur.pop();
        }
        let start = cur.iter().position(|&i| !glyphs[i].blank);
        if let Some(s) = start {
            out.push(cur.split_off(s));
        }
        cur.clear();
    };
    for (i, g) in glyphs.iter().enumerate() {
        let ends = g.met || (level >= Level::Words && g.blank);
        if ends {
            cut(&mut cur, &mut out);
            continue;
        }
        cur.push(i);
        if level == Level::Glyphs {
            cut(&mut cur, &mut out);
        }
    }
    cut(&mut cur, &mut out);
    out
}

/// What becomes of each run of text of the page that the regions meet (see the module): `zones`
/// are the regions grown by a point, `partial` says for each whether it is of kind partial.
/// Runs the regions do not meet are not named.
pub(crate) fn decide(
    raw: &RawPage<'_>,
    page: u32,
    zones: &[[f32; 4]],
    partial: &[bool],
    codes: Option<&PageCodes>,
    levels: &Levels,
) -> BTreeMap<u32, Decision> {
    let mut out = BTreeMap::new();
    if !partial.iter().any(|p| *p) {
        return out;
    }
    let chars = chars_by_object(raw);
    let kinds = |want: bool| -> Vec<[f32; 4]> {
        zones
            .iter()
            .zip(partial)
            .filter(|(_, p)| **p == want)
            .map(|(z, _)| *z)
            .collect()
    };
    let (soft, hard) = (kinds(true), kinds(false));
    let hit = |zs: &[[f32; 4]], b: [f32; 4]| zs.iter().any(|z| meets(b, *z));
    for i in 0..raw.count() as u32 {
        let Some(o) = raw.object(i) else {
            continue;
        };
        // SAFETY: the object belongs to the loaded page.
        if unsafe { raw.b.FPDFPageObj_GetType(o) } != OBJ_TEXT {
            continue;
        }
        let own = chars.as_ref().and_then(|c| c.get(&(o as usize)));
        let b = bounds(raw, o);
        let met_by = |zs: &[[f32; 4]]| {
            b.is_some_and(|b| hit(zs, b))
                || own.is_some_and(|cs| {
                    cs.iter().any(|c| {
                        c.tight.is_some_and(|t| hit(zs, t)) || c.loose.is_some_and(|l| hit(zs, l))
                    })
                })
        };
        let (by_soft, by_hard) = (met_by(&soft), met_by(&hard));
        if !by_soft && !by_hard {
            continue;
        }
        let level = levels.get(&(page, i)).copied().unwrap_or(Level::Runs);
        let decision = if by_hard || level == Level::Whole {
            Decision::Whole
        } else {
            split(raw, o, i, b, own.map(Vec::as_slice), codes, level, &soft)
        };
        out.insert(i, decision);
    }
    out
}

/// The decision for one run met only by regions of kind partial (`soft`).
#[allow(clippy::too_many_arguments)]
fn split(
    raw: &RawPage<'_>,
    o: FPDF_PAGEOBJECT,
    index: u32,
    bounds: Option<[f32; 4]>,
    chars: Option<&[Char]>,
    codes: Option<&PageCodes>,
    level: Level,
    soft: &[[f32; 4]],
) -> Decision {
    let (Some(bounds), Some(chars), Some(codes)) =
        (bounds, chars, codes.and_then(|c| c.get(&index)))
    else {
        return Decision::Whole;
    };
    // SAFETY: the object belongs to the loaded page.
    let mode = unsafe { raw.b.FPDFTextObj_GetTextRenderMode(o) };
    let Some(m) = matrix(raw, o) else {
        return Decision::Whole;
    };
    let in_scope = (0..=3).contains(&mode)
        && flat(&m)
        && chars.iter().all(|c| {
            !complex(c.c)
                && (c.angle.abs() < FLAT_ANGLE
                    || (c.angle - std::f32::consts::TAU).abs() < FLAT_ANGLE)
        });
    if !in_scope {
        return Decision::Whole;
    }
    let hit = |b: [f32; 4]| soft.iter().any(|z| meets(b, *z));
    let Some(glyphs) = glyphs_of(chars, &hit) else {
        return Decision::Whole;
    };
    let Some(code_of) = paired(codes, &glyphs) else {
        return Decision::Whole;
    };
    if !glyphs.iter().any(|g| g.met) {
        return Decision::Untouched;
    }
    // The place of a glyph along the run, in its text space (the matrix less its move), and how
    // far it lies off the baseline of the first.
    let det = f64::from(m[0]) * f64::from(m[3]) - f64::from(m[1]) * f64::from(m[2]);
    if !(det.is_finite() && det.abs() > f64::EPSILON) {
        return Decision::Whole;
    }
    let along = |from: (f64, f64), to: (f64, f64)| -> (f64, f64) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        (
            (f64::from(m[3]) * dx - f64::from(m[2]) * dy) / det,
            (-f64::from(m[1]) * dx + f64::from(m[0]) * dy) / det,
        )
    };
    let base = glyphs[0].origin;
    // Off the baseline by more than the tolerance on the page: not one line.
    if glyphs.iter().any(|g| {
        let (_, up) = along(base, g.origin);
        (up * f64::from(m[3])).abs() > POSITION_TOLERANCE
    }) {
        return Decision::Whole;
    }
    let mut parts = Vec::new();
    for s in stretches(&glyphs, level) {
        let first = glyphs[s[0]].origin;
        let mut positions = Vec::with_capacity(s.len().saturating_sub(1));
        for &k in &s[1..] {
            let (x, _) = along(first, glyphs[k].origin);
            let x = x as f32;
            if !x.is_finite() {
                return Decision::Whole;
            }
            positions.push(x);
        }
        parts.push(Part {
            codes: s.iter().map(|&k| code_of[k]).collect(),
            positions,
            glyphs: s.iter().map(|&k| glyphs[k].clone()).collect(),
        });
    }
    if parts.is_empty() {
        return Decision::Whole;
    }
    // The stretches of glyphs that go, one box each.
    let mut gone: Vec<[f32; 4]> = Vec::new();
    let mut open = false;
    for g in &glyphs {
        if !g.met {
            open = false;
            continue;
        }
        match gone.last_mut() {
            Some(r) if open => {
                *r = [
                    r[0].min(g.rect[0]),
                    r[1].min(g.rect[1]),
                    r[2].max(g.rect[2]),
                    r[3].max(g.rect[3]),
                ];
            }
            _ => gone.push(g.rect),
        }
        open = true;
    }
    Decision::Rebuild(Rebuild {
        index,
        level,
        bounds,
        parts,
        gone,
    })
}

/// New text objects made for the parts of runs that are split, not yet on the page. Those that
/// were not put on the page are destroyed when this is dropped.
pub(crate) struct Made<'b> {
    b: &'b dyn PdfiumLibraryBindings,
    /// For each run (by its place): its new objects, in the order of its parts.
    pub(crate) runs: Vec<(u32, Vec<FPDF_PAGEOBJECT>)>,
}

impl Drop for Made<'_> {
    fn drop(&mut self) {
        for (_, objects) in &self.runs {
            for o in objects {
                // SAFETY: each object was made by `make` and is not on a page (those put on one were
                // taken out of the list by `insert`).
                unsafe { self.b.FPDFPageObj_Destroy(*o) };
            }
        }
    }
}

/// Makes the new text objects of the runs `rebuilds` of the page (while the runs are still on it:
/// a new object holds the font of its run). `Err` names the runs whose parts could not be made.
pub(crate) fn make<'b>(
    raw: &RawPage<'b>,
    document: FPDF_DOCUMENT,
    rebuilds: &[Rebuild],
) -> Result<Made<'b>, Vec<u32>> {
    let b = raw.b;
    let mut made = Made {
        b,
        runs: Vec::new(),
    };
    let mut failed = Vec::new();
    for r in rebuilds {
        let mut objects = Vec::new();
        let ok = make_run(raw, document, r, &mut objects);
        if ok {
            made.runs.push((r.index, objects));
        } else {
            for o in objects {
                // SAFETY: made just now and on no page.
                unsafe { b.FPDFPageObj_Destroy(o) };
            }
            failed.push(r.index);
        }
    }
    if failed.is_empty() {
        Ok(made)
    } else {
        Err(failed)
    }
}

fn make_run(
    raw: &RawPage<'_>,
    document: FPDF_DOCUMENT,
    r: &Rebuild,
    objects: &mut Vec<FPDF_PAGEOBJECT>,
) -> bool {
    let b = raw.b;
    let Some(o) = raw.object(r.index) else {
        return false;
    };
    let Some(m) = matrix(raw, o) else {
        return false;
    };
    // SAFETY (every call below): `o` belongs to the loaded page; each new object is ours until it
    // is put on the page; the out-parameters are written by the calls.
    unsafe {
        let font = b.FPDFTextObj_GetFont(o);
        let mut size: c_float = 0.0;
        if font.is_null() || !b.is_true(b.FPDFTextObj_GetFontSize(o, &mut size)) {
            return false;
        }
        let mode = b.FPDFTextObj_GetTextRenderMode(o);
        let (mut fr, mut fg, mut fb, mut fa) = (0 as c_uint, 0 as c_uint, 0 as c_uint, 0 as c_uint);
        let (mut sr, mut sg, mut sb, mut sa) = (0 as c_uint, 0 as c_uint, 0 as c_uint, 0 as c_uint);
        if !b.is_true(b.FPDFPageObj_GetFillColor(o, &mut fr, &mut fg, &mut fb, &mut fa))
            || !b.is_true(b.FPDFPageObj_GetStrokeColor(o, &mut sr, &mut sg, &mut sb, &mut sa))
        {
            return false;
        }
        let mut width: c_float = 1.0;
        let has_width = b.is_true(b.FPDFPageObj_GetStrokeWidth(o, &mut width));
        let join = b.FPDFPageObj_GetLineJoin(o);
        let cap = b.FPDFPageObj_GetLineCap(o);
        for part in &r.parts {
            let t = b.FPDFPageObj_CreateTextObj(document, font, size);
            if t.is_null() {
                return false;
            }
            objects.push(t);
            let origin = part.glyphs[0].origin;
            let placed = FS_MATRIX {
                a: m[0],
                b: m[1],
                c: m[2],
                d: m[3],
                e: origin.0 as f32,
                f: origin.1 as f32,
            };
            let ok = b.is_true(b.FPDFText_SetCharcodes(t, part.codes.as_ptr(), part.codes.len()))
                && (part.positions.is_empty()
                    || b.is_true(b.FPDFText_SetPositions(
                        t,
                        part.positions.as_ptr(),
                        part.positions.len(),
                    )))
                && b.is_true(b.FPDFPageObj_SetMatrix(t, &placed))
                && b.is_true(b.FPDFTextObj_SetTextRenderMode(t, mode))
                && b.is_true(b.FPDFPageObj_SetFillColor(t, fr, fg, fb, fa))
                && b.is_true(b.FPDFPageObj_SetStrokeColor(t, sr, sg, sb, sa))
                && (!has_width || b.is_true(b.FPDFPageObj_SetStrokeWidth(t, width)))
                && (join < 0 || b.is_true(b.FPDFPageObj_SetLineJoin(t, join)))
                && (cap < 0 || b.is_true(b.FPDFPageObj_SetLineCap(t, cap)));
            if !ok {
                return false;
            }
        }
    }
    true
}

/// Puts the new objects of `made` on the page where their runs were (each run's parts in its place,
/// in order), after the change `moved` (places before it, each with how many objects stand there
/// after it: none for an object that went, the runs among them; see [`super::pixels::place_after`])
/// was made, and writes the page again. Answers the places of the new objects, by run.
pub(crate) fn insert(
    raw: &RawPage<'_>,
    made: &mut Made<'_>,
    moved: &[(u32, usize)],
) -> Result<Vec<(u32, Vec<u32>)>, crate::Failure> {
    let mut runs = std::mem::take(&mut made.runs);
    runs.sort_by_key(|(i, _)| *i);
    let mut placed = Vec::new();
    let mut added = 0usize;
    let mut failure = None;
    for (k, (index, objects)) in runs.iter_mut().enumerate() {
        let at = super::pixels::place_after(*index, moved) as usize + added;
        let mut places = Vec::new();
        for (j, o) in std::mem::take(objects).into_iter().enumerate() {
            // SAFETY: the object is ours and on no page; once inserted it belongs to the page.
            let ok = unsafe {
                raw.b
                    .is_true(raw.b.FPDFPage_InsertObjectAtIndex(raw.page, o, at + j))
            };
            if !ok {
                objects.push(o);
                failure = Some(k);
                break;
            }
            places.push((at + j) as u32);
        }
        added += places.len();
        placed.push((*index, places));
        if failure.is_some() {
            break;
        }
    }
    // What was not put on the page is destroyed with `made`.
    made.runs = runs;
    if failure.is_some() {
        return Err(super::refused(
            "PDFium could not put a part of the text back",
        ));
    }
    raw.regenerate()?;
    Ok(placed)
}

/// Marks the objects at the places of `placed` changed (moved by nothing), so that PDFium writes them
/// again with the next writing of the page.
pub(crate) fn touch(raw: &RawPage<'_>, placed: &[(u32, Vec<u32>)]) {
    for (_, places) in placed {
        for &at in places {
            if let Some(o) = raw.object(at) {
                // SAFETY: the object belongs to the loaded page; a move by nothing changes nothing.
                unsafe { raw.b.FPDFPageObj_Transform(o, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0) };
            }
        }
    }
}

/// The runs (by their place before) of `placed` whose parts, read back from the page as PDFium
/// wrote it, are not what was meant: other characters, another number of glyphs, or a glyph more
/// than [`POSITION_TOLERANCE`] from where it was.
pub(crate) fn read_back(
    raw: &RawPage<'_>,
    rebuilds: &[Rebuild],
    placed: &[(u32, Vec<u32>)],
) -> Vec<u32> {
    let Some(chars) = chars_by_object(raw) else {
        return placed.iter().map(|(i, _)| *i).collect();
    };
    let mut bad = Vec::new();
    for (index, places) in placed {
        let Some(r) = rebuilds.iter().find(|r| r.index == *index) else {
            bad.push(*index);
            continue;
        };
        let fine = !failed_for_tests(r.level)
            && places.len() == r.parts.len()
            && places.iter().zip(&r.parts).all(|(at, part)| {
                let Some(o) = raw.object(*at) else {
                    return false;
                };
                let Some(got) = chars.get(&(o as usize)) else {
                    return false;
                };
                glyphs_of(got, &|_| false).is_some_and(|got| same_glyphs(&got, &part.glyphs))
            });
        if !fine {
            bad.push(*index);
        }
    }
    bad
}

/// Whether the glyphs read back (`got`) are those that were meant (`want`): the same characters,
/// each glyph within [`POSITION_TOLERANCE`] of where it was. White space is left out on both
/// sides: PDFium may read a space as one it puts there itself, and a space draws nothing.
fn same_glyphs(got: &[Glyph], want: &[Glyph]) -> bool {
    let got: Vec<&Glyph> = got.iter().filter(|g| !g.blank).collect();
    let want: Vec<&Glyph> = want.iter().filter(|g| !g.blank).collect();
    got.len() == want.len()
        && got.iter().zip(&want).all(|(g, w)| {
            g.text == w.text
                && (g.origin.0 - w.origin.0).abs() <= POSITION_TOLERANCE
                && (g.origin.1 - w.origin.1).abs() <= POSITION_TOLERANCE
        })
}

#[cfg(debug_assertions)]
thread_local! {
    static FAIL_BELOW: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Test builds only: on this thread, the read-back of every run split at a level below `level`
/// fails (0: none; 1: split into stretches; 2: and by words; 3: and glyph by glyph), so that the
/// tests reach each step of the damage check (see the module).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn fail_read_back_below_for_tests(level: u8) {
    FAIL_BELOW.with(|f| f.set(level));
}

/// Whether the test hook fails the read-back of a run split at `level`.
fn failed_for_tests(level: Level) -> bool {
    #[cfg(debug_assertions)]
    {
        (level as u8) < FAIL_BELOW.with(std::cell::Cell::get)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = level;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(text: &str, met: bool) -> Glyph {
        Glyph {
            text: text.to_string(),
            origin: (0.0, 0.0),
            rect: [0.0; 4],
            met,
            blank: text.chars().all(char::is_whitespace),
        }
    }

    #[test]
    fn the_glyphs_that_stay_are_made_again_in_stretches_words_or_one_by_one() {
        // "Ola Nordmann sa": "Nordmann" goes.
        let mut glyphs: Vec<Glyph> = "Ola ".chars().map(|c| g(&c.to_string(), false)).collect();
        glyphs.extend("Nordmann".chars().map(|c| g(&c.to_string(), true)));
        glyphs.extend(" sa ok".chars().map(|c| g(&c.to_string(), false)));
        assert_eq!(
            stretches(&glyphs, Level::Runs),
            vec![vec![0, 1, 2], vec![13, 14, 15, 16, 17]]
        );
        assert_eq!(
            stretches(&glyphs, Level::Words),
            vec![vec![0, 1, 2], vec![13, 14], vec![16, 17]]
        );
        assert_eq!(
            stretches(&glyphs, Level::Glyphs),
            vec![
                vec![0],
                vec![1],
                vec![2],
                vec![13],
                vec![14],
                vec![16],
                vec![17]
            ]
        );
        // A stretch of white space alone is not made again.
        let blank: Vec<Glyph> = vec![g("a", true), g(" ", false), g(" ", false), g("b", true)];
        assert!(stretches(&blank, Level::Runs).is_empty());
        assert!(stretches(&blank, Level::Glyphs).is_empty());
    }

    #[test]
    fn levels_go_from_runs_to_whole_and_stay_there() {
        assert_eq!(Level::Runs.next(), Level::Words);
        assert_eq!(Level::Words.next(), Level::Glyphs);
        assert_eq!(Level::Glyphs.next(), Level::Whole);
        assert_eq!(Level::Whole.next(), Level::Whole);
    }

    #[test]
    fn scripts_a_reader_shapes_or_orders_are_complex() {
        for c in ['ا', 'ש', 'ก', 'क', '\u{200F}', 'ﻻ', 'ܐ', 'ກ', 'ཀ', 'က', 'ក'] {
            assert!(complex(c), "{c}");
        }
        // Tagalog, Hanunoo, Buhid, Tagbanwa, Limbu, Tai Le, New Tai Lue, Lepcha, a Vedic sign,
        // Hangul Jamo, Gurung Khema, Miao, Wancho.
        for c in [
            '\u{1700}',
            '\u{1720}',
            '\u{1740}',
            '\u{1760}',
            '\u{1900}',
            '\u{1950}',
            '\u{1980}',
            '\u{1C00}',
            '\u{1CD0}',
            '\u{1100}',
            '\u{D7B0}',
            '\u{16100}',
            '\u{16F00}',
            '\u{1E2C0}',
        ] {
            assert!(complex(c), "{:X}", c as u32);
        }
        for c in ['a', 'Ø', 'é', 'Ω', 'Ж', '山', 'ア', '한', '1', ' ', '€'] {
            assert!(!complex(c), "{c}");
        }
    }

    #[test]
    fn a_run_is_flat_only_unturned_unskewed_and_unmirrored() {
        assert!(flat(&[1.0, 0.0, 0.0, 1.0, 5.0, 5.0]));
        assert!(flat(&[1.2, 0.0, 0.0, 2.0, 0.0, 0.0]));
        assert!(!flat(&[0.0, 1.0, -1.0, 0.0, 0.0, 0.0]));
        assert!(!flat(&[1.0, 0.0, 0.2, 1.0, 0.0, 0.0]));
        assert!(!flat(&[1.0, 0.01, 0.0, 1.0, 0.0, 0.0]));
        assert!(!flat(&[-1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        assert!(!flat(&[1.0, 0.0, 0.0, -1.0, 0.0, 0.0]));
        // A hundred-thousandth of the scale may turn or skew; more may not.
        assert!(flat(&[10.0, 5e-5, 0.0, 10.0, 0.0, 0.0]));
        assert!(flat(&[10.0, 0.0, -5e-5, 10.0, 0.0, 0.0]));
        assert!(!flat(&[10.0, 0.0, 2e-3, 10.0, 0.0, 0.0]));
        // No size along an axis is not a run drawn horizontally.
        assert!(!flat(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        assert!(!flat(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]));
    }

    #[test]
    fn characters_at_one_origin_are_one_glyph() {
        let ch = |c: char, x: f64| Char {
            c,
            origin: Some((x, 10.0)),
            tight: Some([x as f32, 10.0, x as f32 + 5.0, 18.0]),
            loose: Some([x as f32, 8.0, x as f32 + 6.0, 20.0]),
            angle: 0.0,
        };
        // "Fi" of a ligature at one origin, then "o".
        let chars = [ch('F', 100.0), ch('i', 100.0), ch('o', 107.2)];
        let met = |b: [f32; 4]| b[0] < 101.0;
        let glyphs = glyphs_of(&chars, &met).unwrap();
        assert_eq!(glyphs.len(), 2);
        assert_eq!(glyphs[0].text, "Fi");
        assert!(glyphs[0].met);
        assert!(!glyphs[1].met);
        // A character with no origin cannot be placed.
        let mut lost = ch('x', 1.0);
        lost.origin = None;
        assert!(glyphs_of(&[lost], &met).is_none());
        // One letter of a glyph met is enough; a glyph is white space only when all of its
        // letters are.
        let mut i = ch('i', 100.0);
        i.tight = Some([103.0, 10.0, 104.0, 18.0]);
        i.loose = Some([103.0, 8.0, 104.0, 20.0]);
        let mut f = ch('F', 100.0);
        f.tight = Some([200.0, 10.0, 205.0, 18.0]);
        f.loose = Some([200.0, 8.0, 206.0, 20.0]);
        let only_i = |b: [f32; 4]| b[0] > 102.0 && b[0] < 150.0;
        let lig = glyphs_of(&[f, i], &only_i).unwrap();
        assert_eq!(lig.len(), 1);
        assert!(lig[0].met);
        let mixed = glyphs_of(&[ch(' ', 50.0), ch('x', 50.0)], &met).unwrap();
        assert!(!mixed[0].blank);
        let spaces = glyphs_of(&[ch(' ', 50.0), ch(' ', 50.0)], &met).unwrap();
        assert!(spaces[0].blank);
    }

    #[test]
    fn codes_pair_with_the_glyphs_that_read_the_same_and_spaces_left_out_are_skipped() {
        let glyphs = |s: &[&str]| -> Vec<Glyph> { s.iter().map(|t| g(t, false)).collect() };
        let c = |list: &[(u32, &str)]| -> Vec<(u32, String)> {
            list.iter().map(|(k, t)| (*k, t.to_string())).collect()
        };
        // One code a glyph.
        assert_eq!(
            paired(
                &c(&[(1, "a"), (2, " "), (3, "b")]),
                &glyphs(&["a", " ", "b"])
            ),
            Some(vec![1, 2, 3])
        );
        // A space PDFium left out of the text page (read alone as nothing, or as a space).
        assert_eq!(
            paired(&c(&[(1, "a"), (2, ""), (3, "b")]), &glyphs(&["a", "b"])),
            Some(vec![1, 3])
        );
        assert_eq!(
            paired(
                &c(&[(1, "a"), (2, " "), (3, "b"), (4, " ")]),
                &glyphs(&["a", "b"])
            ),
            Some(vec![1, 3])
        );
        // A ligature read alone as nothing pairs with its glyph.
        assert_eq!(
            paired(
                &c(&[(1, " "), (9, ""), (3, "o")]),
                &glyphs(&[" ", "Fi", "o"])
            ),
            Some(vec![1, 9, 3])
        );
        // Codes that read otherwise than the glyphs, more glyphs than codes, or none at all.
        assert_eq!(
            paired(&c(&[(1, "a"), (2, "x")]), &glyphs(&["a", "b"])),
            None
        );
        assert_eq!(paired(&c(&[(1, "a")]), &glyphs(&["a", "b"])), None);
        assert_eq!(paired(&c(&[(1, "")]), &glyphs(&[])), None);
        // A code read as a space before a glyph it does not stand for is left out; a code read as
        // nothing takes that glyph.
        assert_eq!(
            paired(&c(&[(1, "a"), (2, " "), (3, "")]), &glyphs(&["a", "Fi"])),
            Some(vec![1, 3])
        );
    }

    #[test]
    fn what_is_read_back_must_be_the_same_glyphs_where_they_were() {
        let at = |t: &str, x: f64, y: f64| Glyph {
            origin: (x, y),
            ..g(t, false)
        };
        let want = [at("a", 10.0, 5.0), at(" ", 16.0, 5.0), at("b", 20.0, 5.0)];
        assert!(same_glyphs(&want, &want));
        // A space PDFium leaves out, or reads where there was none, does not count.
        assert!(same_glyphs(
            &[at("a", 10.0, 5.0), at("b", 20.0, 5.0)],
            &want
        ));
        assert!(same_glyphs(
            &[
                at("a", 10.0, 5.0),
                at(" ", 13.0, 5.0),
                at(" ", 16.0, 5.0),
                at("b", 20.0, 5.0)
            ],
            &want
        ));
        // Within the tolerance, and past it along either axis.
        assert!(same_glyphs(
            &[at("a", 10.015, 5.0), at("b", 20.0, 4.985)],
            &want
        ));
        assert!(!same_glyphs(
            &[at("a", 10.03, 5.0), at("b", 20.0, 5.0)],
            &want
        ));
        assert!(!same_glyphs(
            &[at("a", 10.0, 5.0), at("b", 20.0, 5.03)],
            &want
        ));
        // Other characters, or another number of glyphs.
        assert!(!same_glyphs(
            &[at("a", 10.0, 5.0), at("c", 20.0, 5.0)],
            &want
        ));
        assert!(!same_glyphs(&[at("a", 10.0, 5.0)], &want));
        assert!(!same_glyphs(
            &[at("a", 10.0, 5.0), at("b", 20.0, 5.0), at("c", 30.0, 5.0)],
            &want
        ));
    }
}
