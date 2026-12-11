//! The file as PDFium reads it: the text of every page, the text of every page with its annotations
//! flattened into it (in memory), the contents of annotations and the values of fields, and what
//! lies in the redacted regions.
//!
//! The file is loaded from the bytes that are checked, not from the document the engine holds, so
//! that what is checked is what was written. A region (in the page's default user space, less half
//! a point at its edge) must be met by no character (a space or a character PDFium made up
//! itself aside), no annotation, no drawing but one rectangle that holds the whole region (the box
//! that redacts, or a background) and at most two thin rules across it, and no image sample that is
//! not the fill colour; and the page drawn as it is must show the fill colour there. Whatever cannot
//! be placed or compared (an image with a mask, a stencil, an image PDFium cannot hand out) is
//! "could not check".

use std::os::raw::{c_int, c_ulong};
use std::ptr;

use partridge_protocol::{CheckRegion, CheckSpec, Place, Unchecked};
use pdfium_render::prelude::*;

use partridge_pdftext::fold::{self as pfold, Segment};

use super::bytes::{fold, fold_read, Needles, SecretChars};
use super::structure::{join_ends, Facts};
use super::Report;
use crate::edit::tiles;

// `FPDF_PAGEOBJ_*`.
const OBJ_TEXT: c_int = 1;
const OBJ_PATH: c_int = 2;
const OBJ_IMAGE: c_int = 3;
const OBJ_SHADING: c_int = 4;
const OBJ_FORM: c_int = 5;

// `FPDFBitmap_*` formats.
const BITMAP_GRAY: c_int = 1;
const BITMAP_BGR: c_int = 2;
const BITMAP_BGRX: c_int = 3;
const BITMAP_BGRA: c_int = 4;

// `FPDF_COLORSPACE_UNKNOWN`.
const COLORSPACE_UNKNOWN: c_int = 0;

/// The edge of a region that is left out, in points: the anti-aliasing of what lies next to it.
const EDGE: f32 = 0.5;

/// The edge of a region that the render check leaves out, in pixels.
const RENDER_EDGE: i32 = 2;

/// How far a pixel of the render or a sample of an image may be from the fill colour, per
/// component: the rounding of colour conversion.
const TOLERANCE: i32 = 2;

/// The most pixels the check holds of a drawing at once (a tile, see [`tiles`]), counted generously
/// for the memory a flatten takes.
pub(crate) const RENDER_PIXELS: f32 = 16_000_000.0;

/// The most characters of a page the check reads.
const MAX_CHARS: c_int = 4_000_000;

/// The most samples of one image the check compares.
const MAX_SAMPLES: u64 = 64 * 1024 * 1024;

/// How deep form objects nest before the check stops.
const MAX_FORM_DEPTH: usize = 16;

/// The most annotations of a page the check reads.
const MAX_ANNOTS: c_int = 10_000;

/// The keys of an annotation whose text a viewer shows, and where a finding in them counts.
const ANNOT_KEYS: [(&str, Place); 7] = [
    ("Contents", Place::Annotation),
    ("T", Place::Annotation),
    ("Subj", Place::Annotation),
    ("RC", Place::Annotation),
    ("TU", Place::FormField),
    ("V", Place::FormField),
    ("DV", Place::FormField),
];

/// A matrix of PDFium: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Debug, Clone, Copy)]
struct Matrix([f32; 6]);

impl Matrix {
    const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// `self` after `inner`: a point goes through `inner` first.
    fn after(&self, inner: &Matrix) -> Matrix {
        let [a, b, c, d, e, f] = inner.0;
        let (a2, b2) = self.linear(a, b);
        let (c2, d2) = self.linear(c, d);
        let (e2, f2) = self.apply(e, f);
        Matrix([a2, b2, c2, d2, e2, f2])
    }

    fn linear(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, ..] = self.0;
        (a * x + c * y, b * x + d * y)
    }

    fn is_finite(&self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }

    /// The bounds of the box `[x0, y0, x1, y1]` taken through the matrix.
    fn bounds(&self, r: [f32; 4]) -> [f32; 4] {
        let corners = [
            self.apply(r[0], r[1]),
            self.apply(r[2], r[1]),
            self.apply(r[0], r[3]),
            self.apply(r[2], r[3]),
        ];
        let mut out = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for (x, y) in corners {
            out[0] = out[0].min(x);
            out[1] = out[1].min(y);
            out[2] = out[2].max(x);
            out[3] = out[3].max(y);
        }
        out
    }
}

/// A region less its edge.
fn inner(region: &CheckRegion) -> [f32; 4] {
    let r = region.rect;
    [r[0] + EDGE, r[1] + EDGE, r[2] - EDGE, r[3] - EDGE]
}

/// True when the box `b` meets the inside of `r` (both `[x0, y0, x1, y1]`). A region too small to
/// have an inside is met by anything that touches it.
fn meets(b: [f32; 4], r: [f32; 4]) -> bool {
    let (rx0, rx1) = if r[0] < r[2] {
        (r[0], r[2])
    } else {
        (r[2], r[0])
    };
    let (ry0, ry1) = if r[1] < r[3] {
        (r[1], r[3])
    } else {
        (r[3], r[1])
    };
    let (bx0, bx1) = (b[0].min(b[2]), b[0].max(b[2]));
    let (by0, by1) = (b[1].min(b[3]), b[1].max(b[3]));
    bx0 <= rx1 && bx1 >= rx0 && by0 <= ry1 && by1 >= ry0 && (bx1 > rx0 || bx0 < rx1)
}

/// True when `b` holds all of `r`.
fn holds(b: [f32; 4], r: [f32; 4]) -> bool {
    b[0] <= r[0] && b[1] <= r[1] && b[2] >= r[2] && b[3] >= r[3]
}

/// Closes what PDFium opened, whatever way the check ends.
struct Opened<'a> {
    b: &'a dyn PdfiumLibraryBindings,
    document: FPDF_DOCUMENT,
    page: FPDF_PAGE,
    text: FPDF_TEXTPAGE,
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        // SAFETY: each handle is null or open, and is closed once, page parts before the document.
        unsafe {
            if !self.text.is_null() {
                self.b.FPDFText_ClosePage(self.text);
            }
            if !self.page.is_null() {
                self.b.FPDF_ClosePage(self.page);
            }
            if !self.document.is_null() {
                self.b.FPDF_CloseDocument(self.document);
            }
        }
    }
}

/// Reads `file` with PDFium and reports into `report`.
pub(crate) fn check(
    pdfium: &Pdfium,
    file: &[u8],
    needles: &Needles,
    spec: &CheckSpec,
    facts: &Facts,
    report: &mut Report,
    progress: &mut dyn FnMut(u32),
) {
    let b = pdfium.bindings();
    // SAFETY: the bytes outlive the document, which `Opened` closes before this returns.
    let document = unsafe { b.FPDF_LoadMemDocument64(file, None) };
    let mut doc = Opened {
        b,
        document,
        page: ptr::null_mut(),
        text: ptr::null_mut(),
    };
    if document.is_null() {
        report.stop(Unchecked::Pdfium);
        return;
    }
    // SAFETY: the document is open.
    let count = unsafe { b.FPDF_GetPageCount(document) }.max(0) as u32;
    if spec.regions.iter().any(|r| r.page >= count) {
        report.stop(Unchecked::Region);
    }
    let mut carry = Carry::default();
    for index in 0..count {
        progress(index);
        let regions: Vec<&CheckRegion> = spec.regions.iter().filter(|r| r.page == index).collect();
        if needles.texts.is_empty() && regions.is_empty() {
            continue;
        }
        // SAFETY: the index is below the page count; `doc` closes the page.
        let page = unsafe { b.FPDF_LoadPage(document, index as c_int) };
        if page.is_null() {
            report.stop(Unchecked::Pdfium);
            continue;
        }
        doc.page = page;
        // Each region cut to what a reader shows of the page (its crop box within its media box),
        // as the redaction and the verifier cut it; one with nothing on the page stays as it is
        // (and has nothing to look at: "could not check").
        let shown: Vec<CheckRegion> = match crate::redact::marks::page_box(b, page) {
            Some(pb) => regions
                .iter()
                .map(|r| CheckRegion {
                    rect: crate::redact::marks::on_page(r.rect, pb).unwrap_or(r.rect),
                    ..**r
                })
                .collect(),
            None => {
                if !regions.is_empty() {
                    report.stop(Unchecked::Region);
                }
                regions.iter().map(|r| **r).collect()
            }
        };
        let regions: Vec<&CheckRegion> = shown.iter().collect();
        // SAFETY: the page is open; `doc` closes the text page.
        let text = unsafe { b.FPDFText_LoadPage(page) };
        doc.text = text;
        if text.is_null() {
            report.stop(Unchecked::PageText);
        } else {
            page_text(b, text, needles, &regions, report, &mut carry);
        }
        annotations(b, page, needles, &regions, report);
        if !regions.is_empty() {
            let met = objects(b, page, &regions, facts, report);
            render(b, page, &regions, report);
            xray(b, page, &regions, &met, report);
        }
        // SAFETY: the handles are open; they are closed once and forgotten.
        unsafe {
            if !doc.text.is_null() {
                b.FPDFText_ClosePage(doc.text);
            }
            b.FPDF_ClosePage(doc.page);
        }
        doc.text = ptr::null_mut();
        doc.page = ptr::null_mut();
    }
    if !needles.texts.is_empty() {
        flattened(b, file, count, needles, report);
    }
}

/// A further detector: the file loaded again, every page's annotations flattened into the page in
/// memory (nothing is written back), and the page text of each flattened page searched for the
/// needles. PDFium's page text does not read appearances; once flattened, it does, as a viewer that
/// prints or flattens the file draws them. A flatten or a page text that fails is "could not
/// check".
fn flattened(
    b: &dyn PdfiumLibraryBindings,
    file: &[u8],
    count: u32,
    needles: &Needles,
    report: &mut Report,
) {
    // SAFETY: the bytes outlive the document, which `Opened` closes before this returns.
    let document = unsafe { b.FPDF_LoadMemDocument64(file, None) };
    let mut doc = Opened {
        b,
        document,
        page: ptr::null_mut(),
        text: ptr::null_mut(),
    };
    if document.is_null() {
        report.stop(Unchecked::Pdfium);
        return;
    }
    let mut carry = Carry::default();
    for index in 0..count {
        // SAFETY: the index is below the page count; the page is closed below.
        let page = unsafe { b.FPDF_LoadPage(document, index as c_int) };
        if page.is_null() {
            report.stop(Unchecked::Pdfium);
            continue;
        }
        // SAFETY: the page is open. 0 is FLAT_NORMALDISPLAY: the appearances a viewer shows.
        let flat = unsafe { b.FPDFPage_Flatten(page, 0) };
        // SAFETY: the page is open, and closed once.
        unsafe { b.FPDF_ClosePage(page) };
        match flat {
            // FLATTEN_NOTHINGTODO: no annotation; the page text was read already.
            2 => {
                carry = Carry::default();
                continue;
            }
            1 => {}
            _ => {
                report.stop(Unchecked::Pdfium);
                continue;
            }
        }
        // The flattened page, loaded again (its contents now draw the appearances).
        // SAFETY: as above; `doc` closes the page and its text page.
        let page = unsafe { b.FPDF_LoadPage(document, index as c_int) };
        if page.is_null() {
            report.stop(Unchecked::Pdfium);
            continue;
        }
        doc.page = page;
        // SAFETY: the page is open.
        let text = unsafe { b.FPDFText_LoadPage(page) };
        doc.text = text;
        if text.is_null() {
            report.stop(Unchecked::PageText);
        } else {
            let mut found = Report::default();
            page_text(b, text, needles, &[], &mut found, &mut carry);
            for ((place, kind), n) in found.found {
                let place = if place == Place::PageText {
                    Place::FlattenedText
                } else {
                    place
                };
                for _ in 0..n {
                    report.found(place, kind);
                }
            }
            if let Some(why) = found.stop {
                report.stop(why);
            }
        }
        // SAFETY: the handles are open; they are closed once and forgotten.
        unsafe {
            if !doc.text.is_null() {
                b.FPDFText_ClosePage(doc.text);
            }
            b.FPDF_ClosePage(doc.page);
        }
        doc.text = ptr::null_mut();
        doc.page = ptr::null_mut();
    }
}

/// What one page leaves for the next: its cells of text, folded and trimmed, in reading order (see
/// [`page_extras`]), how many they are, and where reading stops on the page.
#[derive(Default)]
pub(crate) struct Carry {
    segs: Vec<Segment>,
    places: usize,
    ends: Vec<usize>,
}

/// The text of the page, and the characters that meet a region. `carry` holds the cells and lines
/// of the page before, and is given those of this page.
fn page_text(
    b: &dyn PdfiumLibraryBindings,
    text: FPDF_TEXTPAGE,
    needles: &Needles,
    regions: &[&CheckRegion],
    report: &mut Report,
    carry: &mut Carry,
) {
    // SAFETY: the text page is open.
    let n = unsafe { b.FPDFText_CountChars(text) };
    if !(0..=MAX_CHARS).contains(&n) {
        report.stop(Unchecked::PageText);
        return;
    }
    if n == 0 {
        return;
    }
    if !needles.texts.is_empty() {
        let mut buffer = vec![0u16; n as usize + 1];
        // SAFETY: the buffer has room for `n` characters and the terminator.
        let got = unsafe { b.FPDFText_GetText(text, 0, n, buffer.as_mut_ptr()) };
        if got <= 0 {
            report.stop(Unchecked::PageText);
        } else {
            buffer.truncate((got as usize).saturating_sub(1).min(n as usize));
            let mut plain = String::from_utf16_lossy(&buffer);
            let folded = fold(&plain);
            let read = {
                let all = SecretChars(plain.chars().collect());
                SecretChars(fold_read(&all.0))
            };
            let mut found = needles.find_folded(&folded);
            found.extend(needles.find_read(&read.0, false));
            for i in found {
                report.found(Place::PageText, Some(needles.texts[i].kind));
            }
            drop(super::bytes::SecretText(std::mem::take(&mut plain)));
            drop(super::bytes::SecretText(folded));
            partridge_protocol::wipe_bytes(bytemuck_u16(&mut buffer));
        }
        page_extras(b, text, n, needles, report, carry);
    }
    if regions.is_empty() {
        return;
    }
    let boxes: Vec<[f32; 4]> = regions.iter().map(|r| inner(r)).collect();
    for i in 0..n {
        // SAFETY: the index is below the count.
        let code = unsafe { b.FPDFText_GetUnicode(text, i) };
        let generated = unsafe { b.FPDFText_IsGenerated(text, i) } == 1;
        if generated || char::from_u32(code).is_some_and(char::is_whitespace) {
            continue;
        }
        let mut r = FS_RECTF {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        // SAFETY: the index is below the count; `r` is written by the call.
        if !b.is_true(unsafe { b.FPDFText_GetLooseCharBox(text, i, &mut r) }) {
            report.stop(Unchecked::PageText);
            continue;
        }
        let char_box = [r.left, r.bottom, r.right, r.top];
        if !char_box.iter().all(|v| v.is_finite()) {
            report.stop(Unchecked::PageText);
            continue;
        }
        if boxes.iter().any(|reg| meets(char_box, *reg)) {
            report.found(Place::RegionText, None);
        }
    }
}

/// One character of a PDFium text page: where its glyph is drawn (its origin, its loose box along
/// the line), and the size its text is drawn at on the page (an em).
struct PageChar {
    c: char,
    origin: (f64, f64),
    left: f32,
    right: f32,
    em: f32,
}

/// The size a character is drawn at on the page: the height of its loose box (the ascent and the
/// descent of its font at the size it is drawn at, after the text matrix and the page matrix), or,
/// where PDFium gives no such box, the size of its font. (`FPDFText_GetFontSize` is the size `Tf`
/// sets: 1 in every file that sets the size in the text matrix, as Cairo does.)
fn drawn_size(r: &FS_RECTF, font_size: f64) -> f32 {
    let height = (r.top - r.bottom).abs();
    if height.is_finite() && height > 0.0 {
        height
    } else if font_size.is_finite() {
        font_size.abs() as f32
    } else {
        0.0
    }
}

/// A cell of a page: its characters, the number of the PDFium line it is on, and where it is.
struct Cell {
    chars: Vec<char>,
    line: usize,
    from: f32,
    to: f32,
    em: f32,
    y: f64,
}

/// The text of a page read in two more ways than in one piece:
///
/// - by cells, in reading order: a cell ends where the next glyph starts an em or more to the right
///   of the one before (an em is the size the glyph is drawn at), or where PDFium ends a line. A
///   needle that runs from the end of one cell to the start of the cells a reader reads after it
///   (the next line of its column, the top of the next column, the top of the next page: the cells
///   of the page before are in `carry`) is found, as a reader that joins lines and columns reads it;
/// - each line with its right-to-left stretches turned around, glyph by glyph (the characters of
///   one glyph share an origin): text drawn in visual order that PDFium did not reorder.
fn page_extras(
    b: &dyn PdfiumLibraryBindings,
    text: FPDF_TEXTPAGE,
    n: c_int,
    needles: &Needles,
    report: &mut Report,
    carry: &mut Carry,
) {
    let mut chars: Vec<PageChar> = Vec::with_capacity(n as usize);
    for i in 0..n {
        // SAFETY: the index is below the count; the outputs are written by the calls.
        let code = unsafe { b.FPDFText_GetUnicode(text, i) };
        let (mut x, mut y) = (0.0f64, 0.0f64);
        let placed = b.is_true(unsafe { b.FPDFText_GetCharOrigin(text, i, &mut x, &mut y) });
        let size = unsafe { b.FPDFText_GetFontSize(text, i) };
        let mut r = FS_RECTF {
            left: f32::NAN,
            top: f32::NAN,
            right: f32::NAN,
            bottom: f32::NAN,
        };
        if !b.is_true(unsafe { b.FPDFText_GetLooseCharBox(text, i, &mut r) }) {
            r.left = f32::NAN;
            r.right = f32::NAN;
            r.top = f32::NAN;
        }
        chars.push(PageChar {
            c: char::from_u32(code).unwrap_or('\u{FFFD}'),
            origin: if placed { (x, y) } else { (f64::NAN, f64::NAN) },
            left: r.left,
            right: r.right,
            em: drawn_size(&r, size),
        });
    }
    // Cells, and the lines with the starts of their glyphs.
    let mut cells: Vec<Cell> = Vec::new();
    let mut lines: Vec<(Vec<char>, Vec<bool>)> = Vec::new();
    let mut cell = Cell {
        chars: Vec::new(),
        line: 0,
        from: f32::NAN,
        to: f32::NAN,
        em: 0.0,
        y: f64::NAN,
    };
    let (mut line_text, mut starts) = (Vec::new(), Vec::new());
    let mut line = 0usize;
    let mut last: Option<&PageChar> = None;
    let close = |cell: &mut Cell, line: usize, cells: &mut Vec<Cell>| {
        let done = std::mem::replace(
            cell,
            Cell {
                chars: Vec::new(),
                line,
                from: f32::NAN,
                to: f32::NAN,
                em: 0.0,
                y: f64::NAN,
            },
        );
        if done.chars.iter().any(|c| !c.is_whitespace()) {
            cells.push(done);
        }
    };
    for ch in &chars {
        if ch.c == '\n' || ch.c == '\r' {
            close(&mut cell, line + 1, &mut cells);
            if !line_text.is_empty() {
                lines.push((std::mem::take(&mut line_text), std::mem::take(&mut starts)));
                line += 1;
            }
            cell.line = line;
            last = None;
            continue;
        }
        let mut start = true;
        if !ch.c.is_whitespace() {
            if let Some(prev) = last {
                let em = prev.em.max(ch.em).max(1.0);
                if ch.left - prev.right >= em && !cell.chars.is_empty() {
                    close(&mut cell, line, &mut cells);
                }
                start = prev.origin != ch.origin || ch.origin.0.is_nan();
            }
            if cell.from.is_nan() {
                cell.from = ch.left;
                cell.y = ch.origin.1;
            }
            cell.to = ch.right;
            cell.em = cell.em.max(ch.em);
            last = Some(ch);
        }
        cell.chars.push(ch.c);
        line_text.push(ch.c);
        starts.push(start);
    }
    close(&mut cell, line, &mut cells);
    if !line_text.is_empty() {
        lines.push((line_text, starts));
    }
    // Right to left.
    let mut turned: Vec<char> = Vec::new();
    for (t, s) in &lines {
        // Glyph by glyph, and character by character (PDFium may give the characters of a
        // ligature in either order).
        let each = vec![true; t.len()];
        for r in [
            pfold::rtl_reversed(t, s),
            pfold::rtl_words_reversed(t, s),
            pfold::rtl_reversed(t, &each),
            pfold::rtl_words_reversed(t, &each),
        ]
        .into_iter()
        .flatten()
        {
            turned.extend(r);
            turned.push(' ');
        }
    }
    if !turned.is_empty() {
        let folded = fold(&turned.iter().collect::<String>());
        let read = SecretChars(fold_read(&turned));
        let mut found = needles.find_folded(&folded);
        found.extend(needles.find_read(&read.0, false));
        for i in found {
            report.found(Place::PageText, Some(needles.texts[i].kind));
        }
        drop(super::bytes::SecretText(folded));
        drop(SecretChars(turned));
    }
    // Over breaks, in reading order, with the page before.
    let fold_one =
        |r: &[char]| -> Vec<char> { fold(&r.iter().collect::<String>()).chars().collect() };
    let next = pfold::reading_order(&cell_spots(&cells));
    let segs: Vec<Segment> = cells
        .iter()
        .zip(&next)
        .enumerate()
        .map(|(at, (c, n))| Segment::of(&c.chars, at, n, &fold_one))
        .collect();
    let (ends, starts) = pfold::ends_and_starts(&segs);
    let base = carry.places;
    let mut pool = carry.segs.clone();
    pool.extend(segs.iter().map(|s| {
        let mut s = s.clone();
        s.shift(base);
        s
    }));
    join_ends(
        &mut pool,
        &[
            (false, carry.ends.clone(), Vec::new()),
            (true, Vec::new(), starts.iter().map(|a| a + base).collect()),
        ],
    );
    let (found, _) = needles.find_split(&pool);
    for i in found {
        report.found(Place::PageText, Some(needles.texts[i].kind));
    }
    let keep = needles.longest();
    *carry = Carry {
        places: segs.len(),
        segs: segs
            .into_iter()
            .map(|mut s| {
                s.trim(keep);
                s
            })
            .collect(),
        ends,
    };
}

/// Where the cells of a page are, for `partridge_pdftext::fold::reading_order`: their lines
/// numbered from the top of the page (PDFium's lines by the height of their first glyph, lines less
/// than a third of an em apart as one; in PDFium's order where a glyph has no place), and where
/// they start and end along the line.
fn cell_spots(cells: &[Cell]) -> Vec<pfold::Spot> {
    // The height of each PDFium line, and its em.
    let mut heights: std::collections::BTreeMap<usize, (f64, f32)> =
        std::collections::BTreeMap::new();
    for c in cells {
        let h = heights.entry(c.line).or_insert((c.y, c.em));
        h.1 = h.1.max(c.em);
    }
    let placed = heights.values().all(|(y, _)| y.is_finite());
    let mut rank: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    if placed {
        let mut order: Vec<(usize, f64, f32)> =
            heights.iter().map(|(l, (y, em))| (*l, *y, *em)).collect();
        order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut r = 0usize;
        for (i, (l, y, em)) in order.iter().enumerate() {
            if i > 0 {
                let (_, py, pem) = order[i - 1];
                if py - y > f64::from(em.max(pem)) / 3.0 {
                    r += 1;
                }
            }
            rank.insert(*l, r);
        }
    } else {
        rank.extend(heights.keys().map(|l| (*l, *l)));
    }
    cells
        .iter()
        .map(|c| pfold::Spot {
            line: rank.get(&c.line).copied().unwrap_or(c.line),
            from: f64::from(c.from),
            to: f64::from(c.to),
            em: f64::from(c.em),
        })
        .collect()
}

/// The units of a UTF-16 buffer as bytes, to overwrite them.
fn bytemuck_u16(units: &mut [u16]) -> &mut [u8] {
    // SAFETY: a `u16` is two bytes with no padding; the slice covers exactly the same memory.
    unsafe { std::slice::from_raw_parts_mut(units.as_mut_ptr().cast::<u8>(), units.len() * 2) }
}

/// The text of the annotations of the page, and the annotations that meet a region.
fn annotations(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    needles: &Needles,
    regions: &[&CheckRegion],
    report: &mut Report,
) {
    // SAFETY: the page is open.
    let count = unsafe { b.FPDFPage_GetAnnotCount(page) };
    if !(0..=MAX_ANNOTS).contains(&count) {
        report.stop(Unchecked::Pdfium);
        return;
    }
    for i in 0..count {
        // SAFETY: the index is below the count; the handle is closed below.
        let annot = unsafe { b.FPDFPage_GetAnnot(page, i) };
        if annot.is_null() {
            // An entry PDFium does not hand out could hold text a viewer shows.
            report.stop(Unchecked::Pdfium);
            continue;
        }
        if !needles.texts.is_empty() {
            for (key, place) in ANNOT_KEYS {
                // SAFETY: a first call with no buffer asks for the length in bytes.
                let len = unsafe { b.FPDFAnnot_GetStringValue(annot, key, ptr::null_mut(), 0) };
                if len <= 2 {
                    continue;
                }
                if len > 64 * 1024 * 1024 {
                    report.stop(Unchecked::Pdfium);
                    continue;
                }
                let mut units = vec![0u16; (len as usize).div_ceil(2)];
                // SAFETY: the buffer holds `len` bytes.
                let got = unsafe {
                    b.FPDFAnnot_GetStringValue(annot, key, units.as_mut_ptr(), len as c_ulong)
                };
                if got != len {
                    report.stop(Unchecked::Pdfium);
                    continue;
                }
                units.pop();
                let mut value = String::from_utf16_lossy(&units);
                let folded = fold(&value);
                for n in needles.find_folded(&folded) {
                    report.found(place, Some(needles.texts[n].kind));
                }
                partridge_protocol::wipe_bytes(bytemuck_u16(&mut units));
                drop(super::bytes::SecretText(std::mem::take(&mut value)));
                drop(super::bytes::SecretText(folded));
            }
        }
        if !regions.is_empty() {
            let mut r = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            };
            // SAFETY: the handle is open; `r` is written by the call.
            if b.is_true(unsafe { b.FPDFAnnot_GetRect(annot, &mut r) }) {
                let rect = [r.left, r.bottom, r.right, r.top];
                if regions.iter().any(|reg| meets(rect, inner(reg))) {
                    report.found(Place::RegionAnnotation, None);
                }
            } else {
                report.stop(Unchecked::Region);
            }
        }
        // SAFETY: the handle is open and closed once.
        unsafe { b.FPDFPage_CloseAnnot(annot) };
    }
}

/// What the regions of a page have counted so far.
struct Tally<'a> {
    /// Thin rules across each region.
    rules: Vec<u32>,
    facts: &'a Facts,
    /// The objects (not forms) whose bounds meet a region: each was judged above by what it is
    /// (the box, a background, a rule, an image of the fill colour, or something found), so the
    /// x-ray draws the page without them (see [`xray`]).
    met: Vec<FPDF_PAGEOBJECT>,
}

/// The page objects that meet a region, followed into forms. Gives those that were judged (see
/// [`Tally::met`]).
fn objects(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    regions: &[&CheckRegion],
    facts: &Facts,
    report: &mut Report,
) -> Vec<FPDF_PAGEOBJECT> {
    let mut tally = Tally {
        rules: vec![0; regions.len()],
        facts,
        met: Vec::new(),
    };
    // SAFETY: the page is open.
    let count = unsafe { b.FPDFPage_CountObjects(page) };
    if count < 0 {
        report.stop(Unchecked::Pdfium);
        return Vec::new();
    }
    for i in 0..count {
        // SAFETY: the index is below the count.
        let object = unsafe { b.FPDFPage_GetObject(page, i) };
        one_object(
            b,
            page,
            object,
            Matrix::IDENTITY,
            regions,
            &mut tally,
            report,
            0,
        );
    }
    tally.met
}

#[allow(clippy::too_many_arguments)]
fn one_object(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    object: FPDF_PAGEOBJECT,
    outer: Matrix,
    regions: &[&CheckRegion],
    tally: &mut Tally<'_>,
    report: &mut Report,
    depth: usize,
) {
    if object.is_null() {
        report.stop(Unchecked::Pdfium);
        return;
    }
    // SAFETY (every call below): the object belongs to the open page.
    let kind = unsafe { b.FPDFPageObj_GetType(object) };
    let (mut l, mut bo, mut r, mut t) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    if !b.is_true(unsafe { b.FPDFPageObj_GetBounds(object, &mut l, &mut bo, &mut r, &mut t) }) {
        // An object with no bounds draws nothing (an empty path, a form of nothing).
        if kind == OBJ_FORM {
            return;
        }
        if kind == OBJ_TEXT {
            return;
        }
        report.stop(Unchecked::Region);
        return;
    }
    let bounds = outer.bounds([l, bo, r, t]);
    if !bounds.iter().all(|v| v.is_finite()) {
        report.stop(Unchecked::Region);
        return;
    }
    let hit: Vec<usize> = (0..regions.len())
        .filter(|i| meets(bounds, inner(regions[*i])))
        .collect();
    if hit.is_empty() {
        return;
    }
    if kind != OBJ_FORM {
        tally.met.push(object);
    }
    match kind {
        // Characters are checked one by one with the text of the page.
        OBJ_TEXT => {}
        OBJ_PATH => path(b, object, outer, bounds, &hit, regions, tally, report),
        OBJ_SHADING => report.found(Place::RegionDrawing, None),
        OBJ_IMAGE => image(
            b,
            page,
            object,
            outer,
            depth,
            &hit,
            regions,
            tally.facts,
            report,
        ),
        OBJ_FORM => {
            if depth >= MAX_FORM_DEPTH {
                report.stop(Unchecked::TooDeep);
                return;
            }
            let Some(m) = matrix(b, object) else {
                report.stop(Unchecked::Region);
                return;
            };
            let through = outer.after(&m);
            let count = unsafe { b.FPDFFormObj_CountObjects(object) };
            if count < 0 {
                report.stop(Unchecked::Pdfium);
                return;
            }
            for i in 0..count {
                let inner_object = unsafe { b.FPDFFormObj_GetObject(object, i as c_ulong) };
                one_object(
                    b,
                    page,
                    inner_object,
                    through,
                    regions,
                    tally,
                    report,
                    depth + 1,
                );
            }
        }
        _ => report.stop(Unchecked::Region),
    }
}

fn matrix(b: &dyn PdfiumLibraryBindings, object: FPDF_PAGEOBJECT) -> Option<Matrix> {
    let mut m = FS_MATRIX {
        a: 0.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        e: 0.0,
        f: 0.0,
    };
    // SAFETY: the object is open; `m` is written by the call.
    if !b.is_true(unsafe { b.FPDFPageObj_GetMatrix(object, &mut m) }) {
        return None;
    }
    let m = Matrix([m.a, m.b, m.c, m.d, m.e, m.f]);
    m.is_finite().then_some(m)
}

/// A path that meets a region: one rectangle that holds the whole region (the box that redacts,
/// or a background) is allowed, and so are two thin rules (at most 2 points thick) that cross the
/// whole region. Any other path draws something there.
#[allow(clippy::too_many_arguments)]
fn path(
    b: &dyn PdfiumLibraryBindings,
    object: FPDF_PAGEOBJECT,
    outer: Matrix,
    bounds: [f32; 4],
    hit: &[usize],
    regions: &[&CheckRegion],
    tally: &mut Tally<'_>,
    report: &mut Report,
) {
    let rectangle = is_rectangle(b, object, outer);
    for &i in hit {
        let region = inner(regions[i]);
        if rectangle && holds(bounds, region) {
            continue;
        }
        let thin_x =
            bounds[2] - bounds[0] <= 2.0 && bounds[1] <= region[1] && bounds[3] >= region[3];
        let thin_y =
            bounds[3] - bounds[1] <= 2.0 && bounds[0] <= region[0] && bounds[2] >= region[2];
        if (thin_x || thin_y) && tally.rules[i] < 2 {
            tally.rules[i] += 1;
            continue;
        }
        report.found(Place::RegionDrawing, None);
    }
}

/// True when the path is one rectangle whose sides run along the axes of the page.
fn is_rectangle(b: &dyn PdfiumLibraryBindings, object: FPDF_PAGEOBJECT, outer: Matrix) -> bool {
    let Some(m) = matrix(b, object) else {
        return false;
    };
    let through = outer.after(&m);
    // SAFETY: the object is a path of the open page.
    let count = unsafe { b.FPDFPath_CountSegments(object) };
    if !(4..=6).contains(&count) {
        return false;
    }
    let mut points = Vec::with_capacity(count as usize);
    for i in 0..count {
        let segment = unsafe { b.FPDFPath_GetPathSegment(object, i) };
        if segment.is_null() {
            return false;
        }
        // Only moves and lines (`FPDF_SEGMENT_MOVETO` 2, `FPDF_SEGMENT_LINETO` 0).
        let kind = unsafe { b.FPDFPathSegment_GetType(segment) };
        if kind != 0 && kind != 2 {
            return false;
        }
        let (mut x, mut y) = (0.0f32, 0.0f32);
        if !b.is_true(unsafe { b.FPDFPathSegment_GetPoint(segment, &mut x, &mut y) }) {
            return false;
        }
        points.push(through.apply(x, y));
    }
    let xs: Vec<f32> = points.iter().map(|p| p.0).collect();
    let ys: Vec<f32> = points.iter().map(|p| p.1).collect();
    let (x0, x1) = (
        xs.iter().cloned().fold(f32::INFINITY, f32::min),
        xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
    );
    let (y0, y1) = (
        ys.iter().cloned().fold(f32::INFINITY, f32::min),
        ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
    );
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    points
        .iter()
        .all(|(x, y)| (near(*x, x0) || near(*x, x1)) && (near(*y, y0) || near(*y, y1)))
}

/// An image that meets a region: every sample whose square meets the region must be the fill
/// colour, and an image may lie under a region only like a page background: its square holds the
/// whole region, with no clip that cuts into it (else what it draws there has the shape of its
/// edge or of the clip, as the x-ray of the verifier draws it). An image with a mask or
/// transparency, a stencil, and one whose samples PDFium does not hand out cannot be compared.
#[allow(clippy::too_many_arguments)]
fn image(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    object: FPDF_PAGEOBJECT,
    outer: Matrix,
    depth: usize,
    hit: &[usize],
    regions: &[&CheckRegion],
    facts: &Facts,
    report: &mut Report,
) {
    // SAFETY (every call below): the object is an image of the open page.
    if b.is_true(unsafe { b.FPDFPageObj_HasTransparency(object) }) {
        report.stop(Unchecked::Image);
        return;
    }
    // PDFium's samples leave a mask out, so only an image that is known to have none (by its
    // stored data, see `Facts::unmasked`) is compared by its samples; any other is not checked.
    let len = unsafe { b.FPDFImageObj_GetImageDataRaw(object, ptr::null_mut(), 0) } as usize;
    let mut raw = vec![0u8; len];
    if len > 0 {
        let got = unsafe {
            b.FPDFImageObj_GetImageDataRaw(object, raw.as_mut_ptr().cast(), len as c_ulong)
        } as usize;
        if got != len {
            report.stop(Unchecked::Image);
            return;
        }
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &raw);
    if !facts.unmasked.contains(digest.as_ref()) {
        report.stop(Unchecked::Image);
        return;
    }
    let mut meta = FPDF_IMAGEOBJ_METADATA {
        width: 0,
        height: 0,
        horizontal_dpi: 0.0,
        vertical_dpi: 0.0,
        bits_per_pixel: 0,
        colorspace: 0,
        marked_content_id: 0,
    };
    if !b.is_true(unsafe { b.FPDFImageObj_GetImageMetadata(object, page, &mut meta) })
        || meta.colorspace == COLORSPACE_UNKNOWN
    {
        report.stop(Unchecked::Image);
        return;
    }
    let Some(m) = matrix(b, object) else {
        report.stop(Unchecked::Image);
        return;
    };
    let through = outer.after(&m);
    let bitmap = unsafe { b.FPDFImageObj_GetBitmap(object) };
    if bitmap.is_null() {
        report.stop(Unchecked::Image);
        return;
    }
    let w = unsafe { b.FPDFBitmap_GetWidth(bitmap) };
    let h = unsafe { b.FPDFBitmap_GetHeight(bitmap) };
    let stride = unsafe { b.FPDFBitmap_GetStride(bitmap) };
    let format = unsafe { b.FPDFBitmap_GetFormat(bitmap) };
    let buffer = unsafe { b.FPDFBitmap_GetBuffer(bitmap) }.cast::<u8>();
    let bpp: usize = match format {
        BITMAP_GRAY => 1,
        BITMAP_BGR => 3,
        BITMAP_BGRX | BITMAP_BGRA => 4,
        _ => 0,
    };
    let fine = w > 0
        && h > 0
        && stride > 0
        && bpp > 0
        && !buffer.is_null()
        && (w as u64) * (h as u64) <= MAX_SAMPLES
        && (stride as usize) >= (w as usize) * bpp;
    if !fine {
        unsafe { b.FPDFBitmap_Destroy(bitmap) };
        report.stop(Unchecked::Image);
        return;
    }
    // SAFETY: PDFium's bitmap holds `stride * h` bytes until it is destroyed below.
    let data = unsafe { std::slice::from_raw_parts(buffer, stride as usize * h as usize) };
    let (wf, hf) = (w as f32, h as f32);
    for &i in hit {
        let region = inner(regions[i]);
        let fill = regions[i].fill;
        let mut differs = false;
        let mut under = false;
        'rows: for y in 0..h {
            for x in 0..w {
                // The square of the sample in the unit square of the image (row 0 is the top).
                let square = [
                    x as f32 / wf,
                    1.0 - (y + 1) as f32 / hf,
                    (x + 1) as f32 / wf,
                    1.0 - y as f32 / hf,
                ];
                if !meets(through.bounds(square), region) {
                    continue;
                }
                under = true;
                let at = y as usize * stride as usize + x as usize * bpp;
                let close = |v: u8, want: u8| (i32::from(v) - i32::from(want)).abs() <= TOLERANCE;
                let same = match format {
                    BITMAP_GRAY => {
                        fill[0] == fill[1] && fill[1] == fill[2] && close(data[at], fill[0])
                    }
                    _ => {
                        close(data[at + 2], fill[0])
                            && close(data[at + 1], fill[1])
                            && close(data[at], fill[2])
                            && (format != BITMAP_BGRA || data[at + 3] == 255)
                    }
                };
                if !same {
                    differs = true;
                    break 'rows;
                }
            }
        }
        // Like a page background, or not: its edge or a clip would draw a shape in the region.
        let background = square_holds(&through, regions[i].rect)
            && clip_holds(b, object, depth, regions[i].rect);
        if differs || (under && !background) {
            report.found(Place::RegionImage, None);
        }
    }
    unsafe { b.FPDFBitmap_Destroy(bitmap) };
}

/// Whether the square of an image drawn with `m` holds the box `r` (every corner of `r` in it).
/// The verifier takes the region less a point; this takes all of it.
fn square_holds(m: &Matrix, r: [f32; 4]) -> bool {
    let [a, b, c, d, e, f] = m.0.map(f64::from);
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-12 {
        return false;
    }
    let eps = 1e-6;
    [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])]
        .iter()
        .all(|&(x, y)| {
            let (x, y) = (f64::from(x) - e, f64::from(y) - f);
            let u = (d * x - c * y) / det;
            let v = (a * y - b * x) / det;
            (-eps..=1.0 + eps).contains(&u) && (-eps..=1.0 + eps).contains(&v)
        })
}

/// Whether the clip of an image object is none, or rectangles along the axes of the page that each
/// hold the box `r`. The clip of an object inside a form is not placed here: it holds nothing.
fn clip_holds(
    b: &dyn PdfiumLibraryBindings,
    object: FPDF_PAGEOBJECT,
    depth: usize,
    r: [f32; 4],
) -> bool {
    // SAFETY (the reads below): the object belongs to the open page; the clip is the object's.
    let clip = unsafe { b.FPDFPageObj_GetClipPath(object) };
    if clip.is_null() {
        return true;
    }
    let paths = unsafe { b.FPDFClipPath_CountPaths(clip) };
    if paths <= 0 {
        return paths == 0 || paths == -1;
    }
    if depth > 0 {
        return false;
    }
    (0..paths).all(|p| {
        let n = unsafe { b.FPDFClipPath_CountPathSegments(clip, p) };
        if !(4..=64).contains(&n) {
            return false;
        }
        let mut points = Vec::with_capacity(n as usize);
        for s in 0..n {
            let segment = unsafe { b.FPDFClipPath_GetPathSegment(clip, p, s) };
            if segment.is_null() {
                return false;
            }
            let kind = unsafe { b.FPDFPathSegment_GetType(segment) };
            if kind != 0 && kind != 2 {
                return false;
            }
            let (mut x, mut y) = (0.0f32, 0.0f32);
            if !b.is_true(unsafe { b.FPDFPathSegment_GetPoint(segment, &mut x, &mut y) }) {
                return false;
            }
            points.push((x, y));
        }
        let x0 = points.iter().map(|q| q.0).fold(f32::INFINITY, f32::min);
        let x1 = points.iter().map(|q| q.0).fold(f32::NEG_INFINITY, f32::max);
        let y0 = points.iter().map(|q| q.1).fold(f32::INFINITY, f32::min);
        let y1 = points.iter().map(|q| q.1).fold(f32::NEG_INFINITY, f32::max);
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        points
            .iter()
            .all(|(x, y)| (near(*x, x0) || near(*x, x1)) && (near(*y, y0) || near(*y, y1)))
            && holds([x0, y0, x1, y1], r)
    })
}

/// The page drawn as it is (without its annotations, which are checked on their own) must show the
/// fill colour inside each region.
fn render(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    regions: &[&CheckRegion],
    report: &mut Report,
) {
    let fills: Vec<[u8; 3]> = regions.iter().map(|r| r.fill).collect();
    for _ in 0..draw_shows(b, page, regions, &fills, report) {
        report.found(Place::RegionNotCovered, None);
    }
}

/// The x-ray: the page drawn without the objects whose bounds meet a region (each was judged by
/// what it is, see [`Tally::met`]), and with every other object made to draw opaque black ink
/// ([`tiles::neutralise`]: white, transparent, blended, overprinted or invisible ink counts), must
/// show the page (white) inside each region. Whatever still shows there is drawn by an object
/// whose bounds do not hold what it draws (a Type 3 glyph that paints outside the box it declares,
/// say): a box only covers it, and no test by bounds sees it. The objects are changed in memory
/// only, and the page is not used again after this; nothing is written.
fn xray(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    regions: &[&CheckRegion],
    met: &[FPDF_PAGEOBJECT],
    report: &mut Report,
) {
    let mut off = Vec::with_capacity(met.len());
    for &o in met {
        // SAFETY: the object belongs to the open page.
        if b.is_true(unsafe { b.FPDFPageObj_SetIsActive(o, 0) }) {
            off.push(o);
        } else {
            report.stop(Unchecked::Region);
        }
    }
    if off.len() == met.len() {
        if tiles::neutralise(b, page) {
            let white = vec![[255u8; 3]; regions.len()];
            for _ in 0..draw_shows(b, page, regions, &white, report) {
                report.found(Place::RegionDrawing, None);
            }
        } else {
            report.stop(Unchecked::Region);
        }
    }
    for o in off {
        // SAFETY: as above; the object is set back as it was.
        unsafe { b.FPDFPageObj_SetIsActive(o, 1) };
    }
}

/// Draws each region of the page (without its annotations) at full resolution ([`tiles::unlike`]),
/// and counts the regions that show anything but their colour of `want` (one for each region), less
/// [`RENDER_EDGE`] pixels at each side. A region that cannot be placed or drawn, or that has fewer
/// than [`tiles::MIN_SIDE`] pixels across or up to look at even when drawn finer (up to
/// [`tiles::FINE_MAX`] pixels a point), is "could not check": it is never passed for having nothing
/// to look at.
fn draw_shows(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    regions: &[&CheckRegion],
    want: &[[u8; 3]],
    report: &mut Report,
) -> usize {
    let boxes: Vec<([f32; 4], [u8; 3])> = regions
        .iter()
        .zip(want)
        .map(|(r, fill)| (r.rect, *fill))
        .collect();
    let mut showing = 0;
    for n in tiles::unlike(b, page, &boxes, RENDER_EDGE, 8) {
        match n {
            Some(0) => {}
            Some(_) => showing += 1,
            None => report.stop(Unchecked::Region),
        }
    }
    showing
}
