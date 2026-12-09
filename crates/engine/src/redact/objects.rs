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

use std::collections::{BTreeSet, HashMap};
use std::os::raw::{c_double, c_int, c_ulong, c_void};

use partridge_protocol::{ItemKind, Needle, NeedleKind, PlanItem, MAX_NEEDLE_LEN};
use pdfium_render::prelude::*;

use super::marks::{grown, meets, ordered, GROW};
use crate::edit::image::RawPage;
use crate::Failure;

// `FPDF_PAGEOBJ_*`.
const OBJ_TEXT: c_int = 1;
const OBJ_PATH: c_int = 2;
const OBJ_IMAGE: c_int = 3;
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

/// The MCID of the marked content the object is in, if it is in any.
fn mcid(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<i64> {
    // SAFETY: the object belongs to the loaded page.
    let m = unsafe { raw.b.FPDFPageObj_GetMarkedContentID(o) };
    (m >= 0).then_some(i64::from(m))
}

fn kind(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> c_int {
    // SAFETY: the object belongs to the loaded page.
    unsafe { raw.b.FPDFPageObj_GetType(o) }
}

/// The data of an image as it is stored, hashed (SHA-256). `None` when it cannot be read.
fn image_hash(raw: &RawPage<'_>, o: FPDF_PAGEOBJECT) -> Option<[u8; 32]> {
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

/// A character of a needle: its text object, and its tight box when PDFium gives one.
type Piece = (usize, Option<[f32; 4]>);

/// How far two boxes must overlap (in points, both ways) to count as drawn over each other.
const OVERLAP_SLACK: f32 = 0.5;

/// Whether the characters of a needle come from several text objects that are not one line read
/// in order: two of different objects are drawn over each other, or, from one object to the next,
/// the text goes back up the page (above the top of the character before). The text of a page
/// whose words lie over each other or in no order is read in other orders by other readers; the
/// check reads PDFium's order and cannot vouch for theirs. A character without a box counts as
/// out of order.
fn scattered(pieces: &[Piece]) -> bool {
    let objects: BTreeSet<usize> = pieces.iter().map(|p| p.0).collect();
    if objects.len() < 2 {
        return false;
    }
    if pieces.iter().any(|p| p.1.is_none()) {
        return true;
    }
    let boxes: Vec<(usize, [f32; 4])> = pieces
        .iter()
        .filter_map(|p| p.1.map(|b| (p.0, b)))
        .collect();
    let over = |a: [f32; 4], b: [f32; 4]| {
        a[0] + OVERLAP_SLACK < b[2]
            && b[0] + OVERLAP_SLACK < a[2]
            && a[1] + OVERLAP_SLACK < b[3]
            && b[1] + OVERLAP_SLACK < a[3]
    };
    for (i, (oa, a)) in boxes.iter().enumerate() {
        for (ob, b) in &boxes[i + 1..] {
            if oa != ob && over(*a, *b) {
                return true;
            }
        }
    }
    boxes.windows(2).any(|w| {
        let ((oa, a), (ob, b)) = (w[0], w[1]);
        oa != ob && (b[1] + b[3]) / 2.0 > a[3]
    })
}

/// What the regions (each `[x0, y0, x1, y1]` in the page's default user space) of a page take.
pub(crate) fn find(raw: &RawPage<'_>, page: u32, regions: &[[f32; 4]]) -> Found {
    let mut found = Found::default();
    let zones: Vec<[f32; 4]> = regions.iter().map(|r| grown(*r, GROW)).collect();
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
            // looks at what is left under the region.
            if let Some(h) = image_hash(raw, *o) {
                found.needles.push(Needle {
                    kind: NeedleKind::ImageSha256,
                    bytes: h.to_vec(),
                });
            }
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
                        joined_pieces[k].push((o as usize, tight));
                    }
                }
            }
            if generated {
                run.push(' ');
                continue;
            }
            if !c.is_whitespace() {
                run_pieces.push((o as usize, tight));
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
    }
    found
}

/// The hash of the stored data of every image of a page, at every depth of its forms, with the
/// image object and the bounds (in user space) of the object of the page that places it (the
/// image, or the form object it is drawn in).
pub(crate) fn image_placements(raw: &RawPage<'_>) -> Vec<([u8; 32], FPDF_PAGEOBJECT, [f32; 4])> {
    all_objects(raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|(o, _, _)| kind(raw, *o) == OBJ_IMAGE)
        .filter_map(|(o, top, _)| {
            let hash = image_hash(raw, o)?;
            let placed = bounds(raw, raw.object(top)?)?;
            Some((hash, o, placed))
        })
        .collect()
}

/// Takes the objects at `remove` (places in the list of the page's objects) off the page and writes
/// it again.
pub(crate) fn remove(raw: &RawPage<'_>, remove: &BTreeSet<u32>) -> Result<(), Failure> {
    // What marked content said of what goes is taken out of the properties the objects that stay
    // share (see `Found::described`).
    if let Some(objects) = all_objects(raw) {
        for (o, top, _) in objects {
            if remove.contains(&top) {
                describing_marks(raw, o, true);
            }
        }
    }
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

    #[test]
    fn needles_of_several_objects_over_each_other_or_out_of_order_are_scattered() {
        let p = |o: usize, b: [f32; 4]| (o, Some(b));
        // One object, whatever its boxes do.
        assert!(!scattered(&[
            p(1, [0.0, 0.0, 5.0, 10.0]),
            p(1, [1.0, 1.0, 6.0, 11.0])
        ]));
        // Two lines of a paragraph, read down the page; two words of one line.
        assert!(!scattered(&[
            p(1, [0.0, 100.0, 5.0, 110.0]),
            p(1, [5.0, 100.0, 10.0, 110.0]),
            p(2, [0.0, 86.0, 5.0, 96.0]),
        ]));
        assert!(!scattered(&[
            p(1, [0.0, 100.0, 5.0, 110.0]),
            p(2, [8.0, 100.0, 13.0, 110.0])
        ]));
        // Drawn over each other.
        assert!(scattered(&[
            p(1, [0.0, 100.0, 5.0, 110.0]),
            p(2, [2.0, 102.0, 7.0, 112.0])
        ]));
        // Touching is not over.
        assert!(!scattered(&[
            p(1, [0.0, 100.0, 5.0, 110.0]),
            p(2, [5.0, 100.0, 10.0, 110.0])
        ]));
        // Back up the page.
        assert!(scattered(&[
            p(1, [0.0, 86.0, 5.0, 96.0]),
            p(2, [0.0, 100.0, 5.0, 110.0])
        ]));
        // A character of another object without a box.
        assert!(scattered(&[p(1, [0.0, 0.0, 5.0, 10.0]), (2, None)]));
        assert!(!scattered(&[(1, None), (1, None)]));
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
