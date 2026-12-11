//! The page objects a region meets, read through PDFium on a copy of the document, and their
//! removal: the objects go whole (a run of text, an image, a path, a shading, a form object with
//! everything it draws), and a filled box is drawn over each region.
//!
//! An object goes when its bounds meet a region grown by [`GROW`] (bounds that cannot be read
//! refuse the page), and a run of text goes when one of its characters meets it, by its tight box
//! or by its loose one (a glyph may be drawn far outside the bounds of its object). What is read
//! under the regions becomes the needles of the check: the characters that meet a region, in the
//! order of the text, and the SHA-256 of the data of every image that meets one (also inside a form
//! object that goes).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::raw::{c_double, c_int, c_ulong, c_void};

use partridge_protocol::{ItemKind, Needle, NeedleKind, PlanItem, MAX_NEEDLE_LEN};
use pdfium_render::prelude::*;

use super::marks::{grown, meets, ordered, GROW};
use super::partial_text::{self, Decision, Levels, PageCodes, Rebuild};
use crate::edit::image::RawPage;
use crate::Failure;

// `FPDF_PAGEOBJ_*`.
const OBJ_TEXT: c_int = 1;
const OBJ_PATH: c_int = 2;
pub(crate) const OBJ_IMAGE: c_int = 3;
const OBJ_SHADING: c_int = 4;
const OBJ_FORM: c_int = 5;

/// The most objects of one page (at every depth of its forms) that are read.
const MAX_OBJECTS: usize = 1_000_000;
/// How deep form objects are followed.
const MAX_FORM_DEPTH: usize = 16;
/// The most characters of one page that are read.
const MAX_CHARS: c_int = 4_000_000;
/// The biggest image whose data is read for its hash.
const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
/// The fewest characters (not counting spaces) a run of text under a region must have to be a
/// needle: a needle of one or two letters is found in most files, so it would refuse every save.
/// What is under the region goes anyway; the region rule of the check still finds any character
/// that is left there.
pub const MIN_NEEDLE_CHARS: usize = 3;

/// What a page gives up to its regions.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// The places (in the list of the page's objects) of the objects that go.
    pub remove: BTreeSet<u32>,
    pub items: Vec<PlanItem>,
    pub needles: Vec<Needle>,
    /// Bounds of an object, or the object of a character, could not be read.
    pub unreadable: bool,
    /// The MCIDs of the marked content (of the page) that the objects that go are in: what ties
    /// them to elements of the structure tree.
    pub mcids: Vec<i64>,
    /// An object inside a form object that goes is marked content with an MCID (numbered for the
    /// form, not the page).
    pub form_marks: bool,
    /// The characters of the page, as PDFium counts them.
    pub chars: usize,
    /// A needle is made of characters of several text objects that are not one line read in
    /// order (they are drawn over each other, or the text goes back up the page): another reader
    /// may read the text that stays there in another order and find the needle in it, where the
    /// check does not. The page is refused (see [`scattered`]).
    pub scattered: bool,
    /// An object that goes is in marked content whose properties say what it is (`/Alt`,
    /// `/ActualText`, `/E`): those keys are taken out of the properties (see [`remove`]), which
    /// the objects that stay in the same marked content share, and the structure tree goes.
    pub described: bool,
    /// The runs of text that regions of kind partial split: each is in `remove`, and its parts
    /// are made again (see [`super::partial_text`]).
    pub rebuild: Vec<Rebuild>,
    /// The place in the list of the page's objects of each of `items` (the run's, for the
    /// stretches of glyphs of a run that is split).
    pub item_places: Vec<u32>,
    /// The SHA-256 of the data as stored of every image whose needles are in `needles`: the
    /// needles of its masks are added by what the file says of them (see
    /// `scrub::facts::ImageFacts::masks`).
    pub image_hashes: Vec<[u8; 32]>,
}

/// What a page needs for the partial redaction of text: for each region, whether it is of kind
/// partial; the codes of its runs of text; and how finely each run is split this time.
pub(crate) struct Partial<'a> {
    pub kinds: &'a [bool],
    pub codes: Option<&'a PageCodes>,
    pub levels: &'a Levels,
}

/// The keys of the properties of marked content that say what the content is.
const DESCRIBING: [&str; 3] = ["Alt", "ActualText", "E"];

/// Whether a mark of the object `o` has properties that say what it is; with `strip`, those keys
/// are taken out of them (the marks are shared by every object of the same marked content).
fn describing_marks(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT, strip: bool) -> bool {
    let mut any = false;
    // SAFETY (every call below): the object belongs to the loaded page; the marks are its own.
    let n = unsafe { raw.b.FPDFPageObj_CountMarks(o) };
    for i in 0..n.max(0) {
        let mark = unsafe { raw.b.FPDFPageObj_GetMark(o, i as c_ulong) };
        if mark.is_null() {
            continue;
        }
        for key in DESCRIBING {
            if unsafe { raw.b.FPDFPageObjMark_GetParamValueType(mark, key) } != 0 {
                any = true;
                if strip {
                    unsafe { raw.b.FPDFPageObjMark_RemoveParam(o, mark, key) };
                }
            }
        }
    }
    any
}

fn kind_of(t: c_int) -> ItemKind {
    match t {
        OBJ_TEXT => ItemKind::Text,
        OBJ_IMAGE => ItemKind::Image,
        OBJ_SHADING => ItemKind::Shading,
        OBJ_FORM => ItemKind::Form,
        OBJ_PATH => ItemKind::Path,
        _ => ItemKind::Path,
    }
}

pub(crate) fn bounds(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<[f32; 4]> {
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

/// The MCID of the marked content the object is in, if it is in any.
fn mcid(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<i64> {
    // SAFETY: the object belongs to the loaded page.
    let m = unsafe { raw.b.FPDFPageObj_GetMarkedContentID(o) };
    (m >= 0).then_some(i64::from(m))
}

pub(crate) fn kind(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> c_int {
    // SAFETY: the object belongs to the loaded page.
    unsafe { raw.b.FPDFPageObj_GetType(o) }
}

/// The data of an image as it is stored, hashed (SHA-256). `None` when it cannot be read.
pub(crate) fn image_hash(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<[u8; 32]> {
    // SAFETY: a null buffer asks for the length.
    let len = unsafe {
        raw.b
            .FPDFImageObj_GetImageDataRaw(o, std::ptr::null_mut(), 0)
    } as usize;
    if len == 0 || len > MAX_IMAGE_BYTES {
        return None;
    }
    let mut data = vec![0u8; len];
    // SAFETY: the buffer is `len` bytes long.
    let got = unsafe {
        raw.b
            .FPDFImageObj_GetImageDataRaw(o, data.as_mut_ptr() as *mut c_void, len as c_ulong)
    } as usize;
    // The plain SHA-256 of the data, as the self-check and the verifier hash an image (not the
    // picture tools' own form, which puts the length in front).
    (got == len).then(|| {
        let mut out = [0u8; 32];
        out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &data).as_ref());
        out
    })
}

/// The data of an image with its filters undone as far as PDFium undoes them (not those of a
/// picture: a JPEG stays a JPEG), hashed (SHA-256): the samples of an image stored with Flate,
/// which the self-check and the verifier hash too, wherever they are stored again. `None` when it
/// cannot be read or is the stored data itself.
fn decoded_hash(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<[u8; 32]> {
    // SAFETY: a null buffer asks for the length.
    let len = unsafe {
        raw.b
            .FPDFImageObj_GetImageDataDecoded(o, std::ptr::null_mut(), 0)
    } as usize;
    if len == 0 || len > MAX_IMAGE_BYTES {
        return None;
    }
    let mut data = vec![0u8; len];
    // SAFETY: the buffer is `len` bytes long.
    let got = unsafe {
        raw.b
            .FPDFImageObj_GetImageDataDecoded(o, data.as_mut_ptr() as *mut c_void, len as c_ulong)
    } as usize;
    (got == len).then(|| {
        let mut out = [0u8; 32];
        out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &data).as_ref());
        out
    })
}

/// The needles of an image: the hash of its data as stored and of its decoded data (when that
/// differs).
fn image_needles(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Vec<[u8; 32]> {
    let mut out: Vec<[u8; 32]> = image_hash(raw, o).into_iter().collect();
    if let Some(d) = decoded_hash(raw, o) {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// Every object of the page at every depth of its forms, with the place of the object of the page
/// it belongs to and its depth.
fn all_objects(raw: &RawPage<'_>) -> Option<Vec<(FPDF_PAGEOBJECT, u32, usize)>> {
    let mut out = Vec::new();
    let mut todo: Vec<(FPDF_PAGEOBJECT, u32, usize)> = (0..raw.count())
        .rev()
        .filter_map(|i| raw.object(i as u32).map(|o| (o, i as u32, 0)))
        .collect();
    while let Some((o, top, depth)) = todo.pop() {
        if out.len() >= MAX_OBJECTS {
            return None;
        }
        out.push((o, top, depth));
        if kind(raw, o) == OBJ_FORM {
            if depth >= MAX_FORM_DEPTH {
                return None;
            }
            // SAFETY: the form object belongs to the loaded page.
            let n = unsafe { raw.b.FPDFFormObj_CountObjects(o) };
            for k in (0..n.max(0)).rev() {
                // SAFETY: the index is below the count.
                let child = unsafe { raw.b.FPDFFormObj_GetObject(o, k as c_ulong) };
                if child.is_null() {
                    return None;
                }
                todo.push((child, top, depth + 1));
            }
        }
    }
    Some(out)
}

/// The longest piece of a long text that is one needle: the protocol's limit, less a little room.
pub(crate) const PIECE: usize = MAX_NEEDLE_LEN - 8;
/// How many bytes two pieces of one text share at least, so that every part of the text is looked
/// for whole in one piece or the next however the layers read the text around a cut.
pub(crate) const OVERLAP: usize = 64;

/// The needles of a text of `kind` (trimmed): the text itself when the protocol carries it, or else
/// pieces of at most [`PIECE`] bytes, cut between characters, each sharing at least [`OVERLAP`]
/// bytes with the next. A text is never left out for its length. White space alone is no needle.
pub(crate) fn text_needles(kind: NeedleKind, text: &str) -> Vec<Needle> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if text.len() <= MAX_NEEDLE_LEN {
        return vec![Needle::text(kind, text)];
    }
    let below = |at: usize| {
        (0..=at)
            .rev()
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(0)
    };
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let end = below((start + PIECE).min(text.len()));
        let piece = text[start..end].trim();
        if !piece.is_empty() {
            out.push(Needle::text(kind, piece));
        }
        if end >= text.len() {
            break;
        }
        // The next piece starts at least OVERLAP bytes before this one ends, and after its start.
        start = below(end - OVERLAP).max(start + 1);
        while !text.is_char_boundary(start) {
            start += 1;
        }
    }
    out
}

/// The needles of a run of text when it is long enough to be looked for (see [`text_needles`]); the
/// run is overwritten and emptied.
fn push_run(run: &mut String, needles: &mut Vec<Needle>) {
    let text = run.trim();
    if text.chars().filter(|c| !c.is_whitespace()).count() >= MIN_NEEDLE_CHARS {
        needles.extend(text_needles(NeedleKind::Text, text));
    }
    partridge_protocol::wipe_bytes(unsafe { run.as_bytes_mut() });
    run.clear();
}

/// A character of a needle: its text object, its tight box, where its baseline starts (its
/// origin), the direction it is drawn in (radians, from PDFium's matrix of the character) and the
/// size it is drawn at (the height of its loose box across that direction), each when PDFium gives
/// it.
#[derive(Debug, Clone, Copy)]
struct Piece {
    object: usize,
    tight: Option<[f32; 4]>,
    origin: Option<(f32, f32)>,
    angle: Option<f32>,
    size: f32,
}

/// How far two boxes must overlap (in points, both ways) to count as drawn over each other.
const OVERLAP_SLACK: f32 = 0.5;
/// How far apart two directions may be and still be one line (radians, two degrees).
const SAME_DIRECTION: f32 = 0.035;
/// How far the baseline of a character may lie from its line's, as a share of the size it is
/// drawn at: a raised or lowered character (`Ts`, a superscript or a footnote mark) stays in the
/// line; the next line of a paragraph set solid does not.
const LINE_SPREAD: f32 = 0.75;
/// How far back along its line the text may go from a character of one object to one of another,
/// as a share of the size it is drawn at (a kern, an accent set back over its letter).
const BACK_SLACK: f32 = 0.25;

/// Whether the characters of a needle come from several text objects that are not read in order
/// on their lines. The characters are grouped into visual lines (the same direction, baselines
/// within [`LINE_SPREAD`] of the line's size: rotated and vertical text, `Ts` and `Tz` included),
/// and the needle is scattered when its objects are turned different ways (no reading order joins
/// such text as every reader does: pdftotext places the glyphs by where they lie and may interleave
/// them with fragments that stay, as on the pages of perf_structure_forms in the pdf.js corpus),
/// when two characters of different objects are drawn over each other inside one line, or when,
/// inside one line, the text jumps
/// from one object to another against the line's reading order (forward along the line, or
/// backward for text read right to left). A move to the next
/// line, to the top of the next column, or along a turned line is no disorder. The text of a page
/// whose words lie over each other or out of order on a line is read in other orders by other
/// readers; the check reads PDFium's order and cannot vouch for theirs. A character that cannot be
/// placed (no box, no origin, no direction) counts as out of order.
fn scattered(pieces: &[Piece]) -> bool {
    let objects: BTreeSet<usize> = pieces.iter().map(|p| p.object).collect();
    if objects.len() < 2 {
        return false;
    }
    let placed = |p: &Piece| {
        p.tight.is_some()
            && p.origin
                .is_some_and(|(x, y)| x.is_finite() && y.is_finite())
            && p.angle.is_some_and(f32::is_finite)
            && p.size.is_finite()
    };
    if !pieces.iter().all(placed) {
        return true;
    }
    // The lines: the direction and baseline of their first character, their size, and their
    // characters in the order of the needle.
    struct Line {
        u: (f32, f32),
        base: f32,
        size: f32,
        members: Vec<usize>,
    }
    let dir = |p: &Piece| {
        let a = p.angle.unwrap_or(0.0);
        (a.cos(), a.sin())
    };
    let across = |p: &Piece, u: (f32, f32)| {
        let (x, y) = p.origin.unwrap_or((0.0, 0.0));
        -u.1 * x + u.0 * y
    };
    let along = |p: &Piece, u: (f32, f32)| {
        let (x, y) = p.origin.unwrap_or((0.0, 0.0));
        u.0 * x + u.1 * y
    };
    let mut lines: Vec<Line> = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        let u = dir(p);
        let home = lines.iter_mut().find(|l| {
            u.0 * l.u.0 + u.1 * l.u.1 >= SAME_DIRECTION.cos()
                && (across(p, l.u) - l.base).abs() < LINE_SPREAD * l.size.max(p.size)
        });
        match home {
            Some(l) => {
                l.size = l.size.max(p.size);
                l.members.push(i);
            }
            None => lines.push(Line {
                u,
                base: across(p, u),
                size: p.size,
                members: vec![i],
            }),
        }
    }
    // Text of several objects turned different ways: no reading order joins it the way every
    // reader does (pdftotext places such glyphs by where they lie and may interleave them with
    // fragments that stay), so the needle cannot be held to what other readers find.
    if lines.iter().any(|a| {
        lines
            .iter()
            .any(|b| a.u.0 * b.u.0 + a.u.1 * b.u.1 < SAME_DIRECTION.cos())
    }) {
        return true;
    }
    let over = |a: [f32; 4], b: [f32; 4]| {
        a[0] + OVERLAP_SLACK < b[2]
            && b[0] + OVERLAP_SLACK < a[2]
            && a[1] + OVERLAP_SLACK < b[3]
            && b[1] + OVERLAP_SLACK < a[3]
    };
    // Drawn over each other: two characters of different objects, in one line, or in lines of
    // different directions (fragments turned every way over each other). Lines of the same
    // direction may touch (a descender over the ascender of the line below) and are no disorder.
    let mut line_of = vec![0usize; pieces.len()];
    for (k, l) in lines.iter().enumerate() {
        for &i in &l.members {
            line_of[i] = k;
        }
    }
    for (i, a) in pieces.iter().enumerate() {
        for (j, b) in pieces.iter().enumerate().skip(i + 1) {
            if a.object == b.object
                || !over(a.tight.unwrap_or_default(), b.tight.unwrap_or_default())
            {
                continue;
            }
            let (la, lb) = (&lines[line_of[i]], &lines[line_of[j]]);
            if line_of[i] == line_of[j] || la.u.0 * lb.u.0 + la.u.1 * lb.u.1 < SAME_DIRECTION.cos()
            {
                return true;
            }
        }
    }
    for l in &lines {
        let m: Vec<&Piece> = l.members.iter().map(|&i| &pieces[i]).collect();
        // Out of the line's reading order, from one object to another.
        let (Some(first), Some(last)) = (m.first(), m.last()) else {
            continue;
        };
        let forward = along(last, l.u) >= along(first, l.u);
        let slack = BACK_SLACK * l.size;
        if m.windows(2).any(|w| {
            let step = along(w[1], l.u) - along(w[0], l.u);
            w[0].object != w[1].object && if forward { step < -slack } else { step > slack }
        }) {
            return true;
        }
    }
    false
}

/// The [`Piece`] of the character `i` of the text page, drawn by the object `o`, with its tight and
/// loose boxes.
fn piece_of(
    raw: &RawPage<'_>,
    text: FPDF_TEXTPAGE,
    i: c_int,
    o: FPDF_PAGEOBJECT,
    tight: Option<[f32; 4]>,
    loose: Option<[f32; 4]>,
) -> Piece {
    let (mut x, mut y) = (0 as c_double, 0 as c_double);
    // SAFETY: the index is below the count of the loaded text page; the outputs are written.
    let origin = raw
        .b
        .is_true(unsafe { raw.b.FPDFText_GetCharOrigin(text, i, &mut x, &mut y) })
        .then_some((x as f32, y as f32));
    // SAFETY: as above. A negative angle is PDFium's error.
    let angle = Some(unsafe { raw.b.FPDFText_GetCharAngle(text, i) }).filter(|a| *a >= 0.0);
    // The size across the direction of the character: the side of its loose box (or else its
    // tight box) that lies across it.
    let size = match (angle, loose.or(tight)) {
        (Some(a), Some(b)) => {
            let (w, h) = (b[2] - b[0], b[3] - b[1]);
            (a.cos().abs() * h + a.sin().abs() * w).abs()
        }
        _ => f32::NAN,
    };
    Piece {
        object: o as usize,
        tight,
        origin,
        angle,
        size,
    }
}

/// What the regions (each `[x0, y0, x1, y1]` in the page's default user space) of a page take. With
/// `partial` (which of the regions are of kind partial, see [`Partial`]), the runs of text that only
/// regions of kind partial meet are split instead of taken whole when they can be (see
/// [`super::partial_text`]).
pub(crate) fn find(
    raw: &RawPage<'_>,
    page: u32,
    regions: &[[f32; 4]],
    partial: Option<&Partial<'_>>,
) -> Found {
    let mut found = Found::default();
    let zones: Vec<[f32; 4]> = regions.iter().map(|r| grown(*r, GROW)).collect();
    let decisions: BTreeMap<u32, Decision> = match partial {
        Some(p) if p.kinds.len() == zones.len() => {
            partial_text::decide(raw, page, &zones, p.kinds, p.codes, p.levels)
        }
        _ => BTreeMap::new(),
    };
    let hit = |b: [f32; 4]| zones.iter().any(|z| meets(b, *z));
    let Some(objects) = all_objects(raw) else {
        found.unreadable = true;
        return found;
    };
    let top_of: HashMap<usize, u32> = objects
        .iter()
        .map(|(o, top, _)| (*o as usize, *top))
        .collect();
    for (o, top, depth) in &objects {
        let Some(b) = bounds(raw, *o) else {
            // An object of no size (an empty path, a form with nothing in it) draws nothing; one of
            // a page is still taken off when a character of it is met (below).
            if *depth == 0 && kind(raw, *o) != OBJ_TEXT && kind(raw, *o) != OBJ_FORM {
                found.unreadable = true;
            }
            continue;
        };
        if !hit(b) {
            continue;
        }
        found.remove.insert(*top);
        if kind(raw, *o) == OBJ_IMAGE {
            // An image whose data cannot be read goes all the same; the region rule of the check
            // looks at what is left under the region. Its samples are a needle too: stored again
            // with another filter, they would still be the picture.
            for h in image_needles(raw, *o) {
                found.needles.push(Needle {
                    kind: NeedleKind::ImageSha256,
                    bytes: h.to_vec(),
                });
            }
            found.image_hashes.extend(image_hash(raw, *o));
        }
    }
    // The characters: by their tight and their loose boxes.
    // SAFETY: the page is loaded; the text page is closed below.
    let text = unsafe { raw.b.FPDFText_LoadPage(raw.page) };
    if text.is_null() {
        found.unreadable = true;
    } else {
        // SAFETY: the text page is loaded.
        let n = unsafe { raw.b.FPDFText_CountChars(text) };
        if !(0..=MAX_CHARS).contains(&n) {
            found.unreadable = true;
        }
        found.chars = n.max(0) as usize;
        let mut run = String::new();
        // The text object and the box of each character of the run.
        let mut run_pieces: Vec<Piece> = Vec::new();
        // Every character each region meets, in the order of the text, joined: the runs are cut
        // at every character the regions do not meet, so letters drawn between others (in the
        // order of the content) would give no run of their own.
        let mut joined: Vec<String> = vec![String::new(); zones.len()];
        let mut joined_pieces: Vec<Vec<Piece>> = vec![Vec::new(); zones.len()];
        for i in 0..n.clamp(0, MAX_CHARS) {
            let (mut l, mut r, mut b, mut t) = (0 as c_double, 0 as c_double, 0 as c_double, 0.0);
            // SAFETY: the index is below the count; four doubles receive the answer.
            let tight = unsafe {
                raw.b
                    .FPDFText_GetCharBox(text, i, &mut l, &mut r, &mut b, &mut t)
            };
            let tight = raw
                .b
                .is_true(tight)
                .then(|| ordered([l as f32, b as f32, r as f32, t as f32]))
                .flatten();
            let mut rect = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            };
            // SAFETY: the index is below the count; `rect` is written by the call.
            let loose = unsafe { raw.b.FPDFText_GetLooseCharBox(text, i, &mut rect) };
            let loose = raw
                .b
                .is_true(loose)
                .then(|| ordered([rect.left, rect.bottom, rect.right, rect.top]))
                .flatten();
            // SAFETY: the index is below the count.
            let code = unsafe { raw.b.FPDFText_GetUnicode(text, i) };
            let piece = |o: FPDF_PAGEOBJECT| piece_of(raw, text, i, o, tight, loose);
            let c = char::from_u32(code).unwrap_or('\u{FFFD}');
            // SAFETY: the index is below the count.
            let generated = unsafe { raw.b.FPDFText_IsGenerated(text, i) } == 1;
            let met_by = |z: &[f32; 4]| {
                tight.is_some_and(|b| meets(b, *z)) || loose.is_some_and(|b| meets(b, *z))
            };
            let met = zones.iter().any(met_by);
            if !met {
                if !run.is_empty() && !generated && !c.is_whitespace() {
                    let before = found.needles.len();
                    push_run(&mut run, &mut found.needles);
                    found.scattered |= found.needles.len() > before && scattered(&run_pieces);
                    run_pieces.clear();
                } else if !run.is_empty() {
                    run.push(' ');
                }
                continue;
            }
            // SAFETY: the index is below the count.
            let o = unsafe { raw.b.FPDFText_GetTextObject(text, i) };
            for (k, z) in zones.iter().enumerate() {
                if met_by(z) {
                    joined[k].push(if generated || c.is_control() { ' ' } else { c });
                    if !generated && !c.is_whitespace() {
                        joined_pieces[k].push(piece(o));
                    }
                }
            }
            if generated {
                run.push(' ');
                continue;
            }
            if !c.is_whitespace() {
                run_pieces.push(piece(o));
            }
            match top_of.get(&(o as usize)) {
                Some(top) => {
                    found.remove.insert(*top);
                }
                None => found.unreadable = true,
            }
            run.push(if c.is_control() { ' ' } else { c });
        }
        if !run.is_empty() {
            let before = found.needles.len();
            push_run(&mut run, &mut found.needles);
            found.scattered |= found.needles.len() > before && scattered(&run_pieces);
        }
        // A joined text that a run already holds (white space aside) adds nothing.
        let bare = |n: &Needle| -> String {
            n.as_text()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect()
        };
        let runs: Vec<String> = found.needles.iter().map(bare).collect();
        for (mut j, pieces) in joined.into_iter().zip(joined_pieces) {
            let mut more = Vec::new();
            push_run(&mut j, &mut more);
            for n in more {
                let b = bare(&n);
                if !runs.iter().any(|r| r.contains(&b)) {
                    found.needles.push(n);
                    found.scattered |= scattered(&pieces);
                }
            }
        }
        // SAFETY: loaded above, closed once.
        unsafe { raw.b.FPDFText_ClosePage(text) };
    }
    // The runs of text the regions of kind partial meet only by their bounds stay as they are;
    // those they split go, and their parts are made again.
    for (i, d) in decisions {
        match d {
            Decision::Untouched => {
                found.remove.remove(&i);
            }
            Decision::Rebuild(r) => {
                if found.remove.contains(&i) {
                    found.rebuild.push(r);
                }
            }
            Decision::Whole => {}
        }
    }
    // A run of text that goes whole over most of a run that is split (the same text drawn twice
    // for a bolder look or a shadow, one copy of which PDFium's text page leaves out): the split
    // run goes whole too, so that no copy keeps what the other loses, and the two stay alike.
    loop {
        let whole: Vec<[f32; 4]> = found
            .remove
            .iter()
            .filter(|i| !found.rebuild.iter().any(|r| r.index == **i))
            .filter_map(|&i| raw.object(i))
            .filter(|o| kind(raw, *o) == OBJ_TEXT)
            .filter_map(|o| bounds(raw, o))
            .collect();
        let before = found.rebuild.len();
        found
            .rebuild
            .retain(|r| !whole.iter().any(|w| mostly_over(*w, r.bounds)));
        if found.rebuild.len() == before {
            break;
        }
    }
    // What ties the objects that go to the structure tree.
    for (o, top, depth) in &objects {
        if found.remove.contains(top) {
            found.described |= describing_marks(raw, *o, false);
            if let Some(m) = mcid(raw, *o) {
                if *depth == 0 {
                    found.mcids.push(m);
                } else {
                    found.form_marks = true;
                }
            }
        }
    }
    for &i in &found.remove {
        let Some(o) = raw.object(i) else {
            found.unreadable = true;
            continue;
        };
        // A run that is split: the stretches of glyphs that go, one box each.
        if let Some(r) = found.rebuild.iter().find(|r| r.index == i) {
            for g in &r.gone {
                found.items.push(PlanItem {
                    page,
                    kind: ItemKind::Glyphs,
                    rect: raw.frame.drawn_rect(*g),
                });
                found.item_places.push(i);
            }
            continue;
        }
        let t = kind(raw, o);
        let Some(b) = bounds(raw, o) else {
            // A run of text with no bounds that a character of which was met: listed without a box
            // of its own (the region's).
            continue;
        };
        found.items.push(PlanItem {
            page,
            kind: kind_of(t),
            rect: raw.frame.drawn_rect(b),
        });
        found.item_places.push(i);
    }
    found
}

/// Whether the boxes `a` and `b` share at least half of the smaller of them (or, when one has no
/// area, meet at all).
fn mostly_over(a: [f32; 4], b: [f32; 4]) -> bool {
    let area = |r: [f32; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let shared = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    let least = area(a).min(area(b));
    if least <= 0.0 {
        return meets(a, b);
    }
    area(shared) >= 0.5 * least
}

/// The hashes of the stored and the decoded data of every image of a page (see
/// [`image_needles`]) and of its masks (`masks`, by the hash of the image's stored data), at every
/// depth of its forms, with the image object and the bounds (in user space) of the object of the
/// page that places it (the image, or the form object it is drawn in).
pub(crate) fn image_placements(
    raw: &RawPage<'_>,
    masks: &HashMap<[u8; 32], Vec<[u8; 32]>>,
) -> Vec<(Vec<[u8; 32]>, FPDF_PAGEOBJECT, [f32; 4])> {
    all_objects(raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|(o, _, _)| kind(raw, *o) == OBJ_IMAGE)
        .filter_map(|(o, top, _)| {
            let mut hashes = image_needles(raw, o);
            if let Some(m) = image_hash(raw, o).and_then(|h| masks.get(&h)) {
                hashes.extend(m.iter().copied());
            }
            if hashes.is_empty() {
                return None;
            }
            let placed = bounds(raw, raw.object(top)?)?;
            Some((hashes, o, placed))
        })
        .collect()
}

/// Takes the objects at `remove` (places in the list of the page's objects) off the page and writes
/// it again.
pub(crate) fn remove(raw: &RawPage<'_>, remove: &BTreeSet<u32>) -> Result<(), Failure> {
    strip_describing(raw, remove);
    for &i in remove.iter().rev() {
        let Some(o) = raw.object(i) else {
            return Err(super::refused("an object to take out is not on the page"));
        };
        // SAFETY: the object belongs to the loaded page; it is ours once removed, destroyed once.
        unsafe {
            if !raw.b.is_true(raw.b.FPDFPage_RemoveObject(raw.page, o)) {
                return Err(super::refused(
                    "PDFium could not take an object off the page",
                ));
            }
            raw.b.FPDFPageObj_Destroy(o);
        }
    }
    raw.regenerate()
}

/// Takes what marked content says (`/Alt`, `/ActualText`, `/E`) of the objects at `places` of
/// the page (at every depth of their forms) out of the properties the objects that stay share
/// (see `Found::described`).
pub(crate) fn strip_describing(raw: &RawPage<'_>, places: &BTreeSet<u32>) {
    if let Some(objects) = all_objects(raw) {
        for (o, top, _) in objects {
            if places.contains(&top) {
                describing_marks(raw, o, true);
            }
        }
    }
}

/// Draws a box filled with `fill` over each region (in the page's default user space), on top of
/// everything the page draws, and writes the page again.
pub(crate) fn boxes(raw: &RawPage<'_>, regions: &[[f32; 4]], fill: [u8; 3]) -> Result<(), Failure> {
    for r in regions {
        // SAFETY: a new path object; it is the page's once inserted.
        unsafe {
            let o = raw
                .b
                .FPDFPageObj_CreateNewRect(r[0], r[1], r[2] - r[0], r[3] - r[1]);
            if o.is_null() {
                return Err(super::refused("PDFium could not make a box"));
            }
            let ok = raw.b.is_true(raw.b.FPDFPageObj_SetFillColor(
                o,
                u32::from(fill[0]),
                u32::from(fill[1]),
                u32::from(fill[2]),
                255,
            )) && raw.b.is_true(raw.b.FPDFPath_SetDrawMode(o, 1, 0));
            if !ok {
                raw.b.FPDFPageObj_Destroy(o);
                return Err(super::refused("PDFium could not fill a box"));
            }
            raw.b.FPDFPage_InsertObject(raw.page, o);
        }
    }
    raw.regenerate()
}

/// The kind of object of a page object type (for the tests).
#[cfg(test)]
pub(crate) fn kind_name(t: c_int) -> &'static str {
    kind_of(t).name()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_is_mostly_over_another_when_it_shares_half_of_the_smaller() {
        // Fake bold: the same line 0.3 pt to the right.
        assert!(mostly_over(
            [20.0, 300.0, 100.0, 312.0],
            [20.3, 300.0, 100.3, 312.0]
        ));
        // Half of the smaller box, and a little less.
        assert!(mostly_over([0.0, 0.0, 10.0, 10.0], [5.0, 0.0, 105.0, 10.0]));
        assert!(!mostly_over(
            [0.0, 0.0, 10.0, 10.0],
            [5.1, 0.0, 105.0, 10.0]
        ));
        // The next line, touching.
        assert!(!mostly_over(
            [20.0, 300.0, 100.0, 312.0],
            [20.0, 288.0, 100.0, 300.5]
        ));
        // Boxes with no area meet, or not.
        assert!(mostly_over([5.0, 0.0, 5.0, 10.0], [0.0, 0.0, 10.0, 10.0]));
        assert!(!mostly_over(
            [50.0, 0.0, 50.0, 10.0],
            [0.0, 0.0, 10.0, 10.0]
        ));
    }

    #[test]
    fn runs_of_text_become_needles_when_they_are_long_enough() {
        let mut needles = Vec::new();
        let mut run = String::from("  ab ");
        push_run(&mut run, &mut needles);
        assert!(needles.is_empty());
        assert!(run.is_empty());
        let mut run = String::from(" Ola Nordmann ");
        push_run(&mut run, &mut needles);
        assert_eq!(needles.len(), 1);
        assert_eq!(needles[0].as_text(), Some("Ola Nordmann"));
        // A long run is cut into needles the protocol carries.
        let mut run = "x".repeat(MAX_NEEDLE_LEN * 2);
        push_run(&mut run, &mut needles);
        assert!(needles.iter().all(|n| n.is_valid()));
        // Cut between characters, into pieces as long as the protocol carries less a little room,
        // each sharing OVERLAP bytes with the next: starts at 0, 952 and 1904.
        assert_eq!(needles.len(), 1 + 3);
        assert_eq!(needles[1].bytes.len(), PIECE);
        assert_eq!(needles[2].bytes.len(), PIECE);
        assert_eq!(
            needles[3].bytes.len(),
            MAX_NEEDLE_LEN * 2 - 2 * (PIECE - OVERLAP)
        );
        let mut wide = Vec::new();
        let mut run = "\u{f8}".repeat(MAX_NEEDLE_LEN);
        push_run(&mut run, &mut wide);
        assert_eq!(wide[0].bytes.len(), PIECE);
        assert!(wide.iter().all(|n| n.is_valid()));
    }

    #[test]
    fn a_long_text_of_any_kind_is_cut_into_overlapping_pieces_and_never_left_out() {
        // At the limit: one needle, as it is.
        let at = "a".repeat(MAX_NEEDLE_LEN);
        assert_eq!(text_needles(NeedleKind::Annotation, &at).len(), 1);
        assert!(text_needles(NeedleKind::Field, "   ").is_empty());
        // Over it: pieces that the protocol carries, each overlapping the next by OVERLAP bytes or
        // more, which together hold every byte of the text in order.
        // No piece of it is found anywhere else in it (every number once).
        let text: String = (0..900).map(|i| format!("{i:05}\u{e5}")).collect();
        let pieces = text_needles(NeedleKind::Annotation, &text);
        assert!(pieces.len() >= 6);
        assert!(pieces
            .iter()
            .all(|n| n.is_valid() && n.kind == NeedleKind::Annotation));
        assert!(pieces.iter().all(|n| n.bytes.len() <= PIECE));
        let mut at = 0usize;
        let mut last_end = 0usize;
        for (k, p) in pieces.iter().enumerate() {
            let t = p.as_text().unwrap();
            let found = text[at..].find(t).map(|i| i + at).unwrap();
            if k > 0 {
                assert!(last_end >= found + OVERLAP, "piece {k} overlaps too little");
            }
            assert_eq!(k == 0, found == 0);
            last_end = found + t.len();
            at = found + 1;
        }
        assert_eq!(last_end, text.len());
    }

    /// A character of object `o` whose baseline starts at `(x, y)`, drawn in direction `angle`
    /// (radians) at size 10, with a tight box of 6 by 7 points from its origin along that
    /// direction.
    fn at(o: usize, x: f32, y: f32, angle: f32) -> Piece {
        let (c, s) = (angle.cos(), angle.sin());
        let corners = [(0.0, 0.0), (6.0, 0.0), (0.0, 7.0), (6.0, 7.0)]
            .map(|(a, b): (f32, f32)| (x + a * c - b * s, y + a * s + b * c));
        let lo = |k: usize| {
            corners
                .iter()
                .map(|p| if k == 0 { p.0 } else { p.1 })
                .fold(f32::INFINITY, f32::min)
        };
        let hi = |k: usize| {
            corners
                .iter()
                .map(|p| if k == 0 { p.0 } else { p.1 })
                .fold(f32::NEG_INFINITY, f32::max)
        };
        Piece {
            object: o,
            tight: Some([lo(0), lo(1), hi(0), hi(1)]),
            origin: Some((x, y)),
            angle: Some(angle),
            size: 10.0,
        }
    }

    /// The characters of `word` of object `o`, from `(x, y)` on, 6 points apart along `angle`.
    fn word(o: usize, x: f32, y: f32, angle: f32, letters: usize) -> Vec<Piece> {
        (0..letters)
            .map(|k| {
                let d = 6.0 * k as f32;
                at(o, x + d * angle.cos(), y + d * angle.sin(), angle)
            })
            .collect()
    }

    #[test]
    fn needles_of_several_objects_over_each_other_or_out_of_order_on_a_line_are_scattered() {
        use std::f32::consts::{FRAC_PI_2, PI};
        let cat = |parts: &[Vec<Piece>]| parts.concat();
        // One object, whatever its characters do.
        assert!(!scattered(&[at(1, 0.0, 0.0, 0.0), at(1, 1.0, 1.0, 0.0)]));
        // Two lines of a paragraph, read down the page; two words of one line; two columns read
        // column by column (the second starts higher than where the first ended).
        assert!(!scattered(&cat(&[
            word(1, 0.0, 100.0, 0.0, 4),
            word(2, 0.0, 86.0, 0.0, 4)
        ])));
        assert!(!scattered(&cat(&[
            word(1, 0.0, 100.0, 0.0, 4),
            word(2, 30.0, 100.0, 0.0, 4)
        ])));
        assert!(!scattered(&cat(&[
            word(1, 0.0, 100.0, 0.0, 4),
            word(2, 0.0, 80.0, 0.0, 4),
            word(3, 200.0, 100.0, 0.0, 4),
            word(4, 200.0, 80.0, 0.0, 4),
        ])));
        // A line turned a quarter (it reads up the page), one object a word; and one turned the
        // other way, read down the page.
        assert!(!scattered(&cat(&[
            word(1, 200.0, 60.0, FRAC_PI_2, 4),
            word(2, 200.0, 90.0, FRAC_PI_2, 4)
        ])));
        assert!(!scattered(&cat(&[
            word(1, 200.0, 300.0, 3.0 * FRAC_PI_2, 4),
            word(2, 200.0, 270.0, 3.0 * FRAC_PI_2, 4)
        ])));
        // A column of letters drawn down the page, one object a letter, and a second column.
        let column = |o0: usize, x: f32| -> Vec<Piece> {
            (0..5)
                .map(|k| at(o0 + k, x, 300.0 - 16.0 * k as f32, 0.0))
                .collect()
        };
        assert!(!scattered(&cat(&[column(1, 100.0), column(10, 80.0)])));
        // A raised character (`Ts`) after a word, and the next word: one line, in order.
        assert!(!scattered(&cat(&[
            word(1, 40.0, 300.0, 0.0, 4),
            vec![at(2, 66.0, 305.0, 0.0)],
            word(3, 74.0, 300.0, 0.0, 4)
        ])));
        // Right to left: backward along the line all the way is its order.
        assert!(!scattered(&cat(&[
            word(1, 100.0, 300.0, PI, 3),
            word(2, 70.0, 300.0, PI, 3)
        ])));
        assert!(!scattered(&[
            at(1, 100.0, 300.0, 0.0),
            at(2, 70.0, 300.0, 0.0),
            at(3, 40.0, 300.0, 0.0)
        ]));
        // Drawn over each other on one line.
        assert!(scattered(&[at(1, 0.0, 100.0, 0.0), at(2, 2.0, 101.0, 0.0)]));
        // Touching is not over.
        assert!(!scattered(&[
            at(1, 0.0, 100.0, 0.0),
            at(2, 6.0, 100.0, 0.0)
        ]));
        // Over each other on two lines (a descender into the line below) is no disorder.
        let mut descender = at(1, 0.0, 100.0, 0.0);
        descender.tight = Some([0.0, 97.0, 6.0, 107.0]);
        let mut below = at(2, 2.0, 90.0, 0.0);
        below.tight = Some([2.0, 90.0, 8.0, 98.5]);
        assert!(!scattered(&[descender, below]));
        // A word, then a letter of another object drawn back at its start (as the fragments of
        // perf_structure_forms lie), and a jump back from one object to another that overlaps
        // nothing.
        assert!(scattered(&cat(&[
            word(1, 100.0, 300.0, 0.0, 4),
            vec![at(2, 101.0, 299.0, 0.0)]
        ])));
        assert!(scattered(&cat(&[
            word(1, 100.0, 300.0, 0.0, 2),
            vec![at(2, 60.0, 300.0, 0.0)],
            word(3, 120.0, 300.0, 0.0, 2)
        ])));
        // A step back of less than a quarter of the size is a kern, not disorder.
        assert!(!scattered(
            &[
                at(1, 0.0, 100.0, 0.0),
                at(2, 5.0, 100.0, 0.0),
                at(3, 3.5, 100.0, 0.0)
            ]
            .map(|mut p| {
                p.tight = Some([p.tight.unwrap()[0], 100.0, p.tight.unwrap()[0] + 0.5, 107.0]);
                p
            })
        ));
        // Fragments turned different ways, drawn over each other (perf_structure_forms): the word,
        // and two letters of two other objects turned 28 and 10 degrees.
        assert!(scattered(&cat(&[
            word(1, 146.3, 497.0, 6.09, 4),
            vec![at(2, 141.5, 492.2, 0.49)],
            vec![at(3, 145.6, 491.2, 0.18)]
        ])));
        // Turned different ways without touching: still scattered (no reading order joins text
        // turned different ways as every reader does; perf_structure_forms in K3 of fix round 3,
        // where pdftotext found the joined needle among the fragments that stay).
        assert!(scattered(&cat(&[
            word(1, 146.3, 497.0, 6.09, 4),
            vec![at(2, 100.0, 400.0, 0.49)]
        ])));
        assert!(scattered(&[
            at(1, 100.0, 300.0, 0.0),
            at(2, 97.0, 300.0, FRAC_PI_2),
            at(3, 120.0, 300.0, 0.0)
        ]));
        // Within the tolerance of one direction (2 degrees) it is one direction; past it, two.
        assert!(!scattered(&cat(&[
            word(1, 0.0, 100.0, 0.0, 4),
            word(2, 30.0, 100.0, 0.03, 4)
        ])));
        assert!(scattered(&cat(&[
            word(1, 0.0, 100.0, 0.0, 4),
            word(2, 30.0, 100.0, 0.04, 4)
        ])));
        // Two lines turned 53 and 37 degrees, far apart: two directions.
        assert!(scattered(&cat(&[
            word(1, 0.0, 100.0, 0.927, 4),
            word(2, 200.0, 300.0, 0.6435, 4)
        ])));
        // One object turned any way is never scattered by itself.
        assert!(!scattered(&word(1, 0.0, 100.0, 0.7, 4)));
        // Two lines turned a quarter that touch (as a descender of one over the other): no
        // disorder.
        let mut left = at(1, 200.0, 60.0, FRAC_PI_2);
        left.tight = Some([192.0, 60.0, 200.0, 66.0]);
        let mut right = at(2, 190.0, 62.0, FRAC_PI_2);
        right.tight = Some([185.0, 62.0, 193.0, 68.0]);
        assert!(!scattered(&[left, right]));
        // A step back of more than a quarter of the size, without touching; and, on a line read
        // right to left, a step forward.
        let narrow = |mut p: Piece| {
            let x = p.tight.unwrap()[0];
            p.tight = Some([x, 100.0, x + 0.5, 107.0]);
            p
        };
        assert!(scattered(
            &[
                at(1, 0.0, 100.0, 0.0),
                at(2, 10.0, 100.0, 0.0),
                at(3, 5.0, 100.0, 0.0)
            ]
            .map(narrow)
        ));
        assert!(scattered(
            &[
                at(1, 100.0, 100.0, 0.0),
                at(2, 70.0, 100.0, 0.0),
                at(3, 80.0, 100.0, 0.0)
            ]
            .map(narrow)
        ));
        // A line turned a quarter, read out of order from one object to another.
        assert!(scattered(&cat(&[
            word(1, 200.0, 60.0, FRAC_PI_2, 2),
            word(2, 200.0, 20.0, FRAC_PI_2, 2),
            word(3, 200.0, 100.0, FRAC_PI_2, 2)
        ])));
        // A character that cannot be placed.
        let mut lost = at(2, 10.0, 100.0, 0.0);
        lost.origin = Some((f32::NAN, 100.0));
        assert!(scattered(&[at(1, 0.0, 100.0, 0.0), lost]));
        let mut lost = at(2, 10.0, 100.0, 0.0);
        lost.origin = Some((10.0, f32::INFINITY));
        assert!(scattered(&[at(1, 0.0, 100.0, 0.0), lost]));
        let mut lost = at(2, 10.0, 100.0, 0.0);
        lost.tight = None;
        assert!(scattered(&[at(1, 0.0, 100.0, 0.0), lost]));
        let mut lost = at(2, 10.0, 100.0, 0.0);
        lost.origin = None;
        assert!(scattered(&[at(1, 0.0, 100.0, 0.0), lost]));
        let mut lost = at(2, 10.0, 100.0, 0.0);
        lost.angle = None;
        assert!(scattered(&[at(1, 0.0, 100.0, 0.0), lost]));
        let mut lost = at(1, 10.0, 100.0, 0.0);
        lost.tight = None;
        assert!(!scattered(&[at(1, 0.0, 100.0, 0.0), lost]));
    }

    #[test]
    fn object_types_map_to_kinds() {
        assert_eq!(kind_name(OBJ_TEXT), "text");
        assert_eq!(kind_name(OBJ_PATH), "path");
        assert_eq!(kind_name(OBJ_IMAGE), "image");
        assert_eq!(kind_name(OBJ_SHADING), "shading");
        assert_eq!(kind_name(OBJ_FORM), "form");
    }
}
