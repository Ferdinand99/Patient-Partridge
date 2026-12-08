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

/// Splits a run of text into needles that the protocol carries (at most [`MAX_NEEDLE_LEN`] bytes
/// each, cut between characters), and keeps those that are long enough to be looked for.
fn push_run(run: &mut String, needles: &mut Vec<Needle>) {
    let text = run.trim();
    if text.chars().filter(|c| !c.is_whitespace()).count() >= MIN_NEEDLE_CHARS {
        let mut piece = String::new();
        for c in text.chars() {
            if piece.len() + c.len_utf8() > MAX_NEEDLE_LEN - 8 {
                needles.push(Needle::text(NeedleKind::Text, piece.trim()));
                piece.clear();
            }
            piece.push(c);
        }
        if !piece.trim().is_empty() {
            needles.push(Needle::text(NeedleKind::Text, piece.trim()));
        }
    }
    partridge_protocol::wipe_bytes(unsafe { run.as_bytes_mut() });
    run.clear();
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
        let mut run = String::new();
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
            let met = tight.is_some_and(hit) || loose.is_some_and(hit);
            if !met {
                if !run.is_empty() && !generated && !c.is_whitespace() {
                    push_run(&mut run, &mut found.needles);
                } else if !run.is_empty() {
                    run.push(' ');
                }
                continue;
            }
            if generated {
                run.push(' ');
                continue;
            }
            // SAFETY: the index is below the count.
            let o = unsafe { raw.b.FPDFText_GetTextObject(text, i) };
            match top_of.get(&(o as usize)) {
                Some(top) => {
                    found.remove.insert(*top);
                }
                None => found.unreadable = true,
            }
            run.push(if c.is_control() { ' ' } else { c });
        }
        if !run.is_empty() {
            push_run(&mut run, &mut found.needles);
        }
        // SAFETY: loaded above, closed once.
        unsafe { raw.b.FPDFText_ClosePage(text) };
    }
    // What ties the objects that go to the structure tree.
    for (o, top, depth) in &objects {
        if found.remove.contains(top) {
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
        // The images inside a form that goes, under a region.
        if t == OBJ_FORM {
            for (inner, top, depth) in &objects {
                if *top == i
                    && *depth > 0
                    && kind(raw, *inner) == OBJ_IMAGE
                    && bounds(raw, *inner).is_some_and(hit)
                {
                    if let Some(h) = image_hash(raw, *inner) {
                        found.needles.push(Needle {
                            kind: NeedleKind::ImageSha256,
                            bytes: h.to_vec(),
                        });
                    }
                }
            }
        }
    }
    found
}

/// The hashes of the stored data of every image of a page, at every depth of its forms.
pub(crate) fn image_hashes(raw: &RawPage<'_>) -> Vec<[u8; 32]> {
    all_objects(raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|(o, _, _)| kind(raw, *o) == OBJ_IMAGE)
        .filter_map(|(o, _, _)| image_hash(raw, o))
        .collect()
}

/// Takes the objects at `remove` (places in the list of the page's objects) off the page and writes
/// it again.
pub(crate) fn remove(raw: &RawPage<'_>, remove: &BTreeSet<u32>) -> Result<(), Failure> {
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
        assert!(needles.len() >= 3);
        assert!(needles.iter().all(|n| n.is_valid()));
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
