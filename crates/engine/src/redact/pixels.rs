//! Partial redaction of images: under a mark of kind [`MarkKind::Partial`], an image drawn on the
//! page keeps what lies outside the regions, and only the samples under them go.
//!
//! A sample goes when the square it covers on the page (its square of the image's unit square,
//! through the image's matrix, whatever its turn or mirror) meets a region grown by [`GROW`] (V5).
//! What is done with the image depends on where it lies:
//!
//! - **Blanked.** An opaque image whose square holds the whole of every region it meets: the
//!   samples that go get the fill colour, and the image is written again as a new image object of
//!   its own with the same matrix (8 bits, Flate: a JPEG, a JPEG 2000, 16-bit, indexed or CMYK image
//!   is stored as gray or RGB samples without loss, so the file grows). Under the region it then
//!   holds one colour, like a page background, which the self-check and the verifier hold to the
//!   fill colour sample by sample.
//! - **Cut.** Any other image (one that a region only partly covers, or one with a soft mask, a
//!   stencil mask or a colour key mask): the samples that go are the box, in the image's own grid,
//!   of every sample that meets a region; what is left of the image is up to four new images (the
//!   rows above and below that box, the columns left and right of it), each with its own matrix, so
//!   that no image is drawn over a region at all. A mask goes with the samples it shapes: the
//!   pieces keep the alpha of the samples they hold and nothing else of the mask.
//! - **Whole.** An image whose samples cannot be changed in part goes whole, as with a mark of
//!   kind [`MarkKind::Objects`]: a stencil mask, an image the document holds in no stream of its
//!   own (an inline image), one with optional content, alternates or a `/Decode` array, one drawn
//!   in a layer, with transparency of the graphics state or with a clip that is not a rectangle
//!   holding the whole image (the new image has none of those), one too big to hold in memory, and
//!   one whose new samples do not read back as they were written.
//!
//! The new images are made and read back before the page is touched: every sample that stays must
//! read back as it was (colour, and alpha for a masked image) and every sample that goes must read
//! back as the fill colour; anything else and the image goes whole instead. After the change the
//! page is drawn as before it (see `objects_on`): outside the regions and the samples that go,
//! nothing may look different, but for what PDFium does when it places each piece of a cut image
//! on the pixels by itself: a pixel and a half on either side of the edges of a piece
//! ([`SEAM_REACH`]), and inside the bounds of the image a pixel whose colour lies between those of
//! the pixel and its neighbours before (a sample's edge moved by up to a pixel, or two samples
//! blended). An image whose rest looks different (drawn through a transfer function, with
//! `/Interpolate`, with a mask finer than its samples, ...) goes whole on the next round of the
//! work instead. The old image object
//! leaves the page, so its data (with its filters, masks, alternates and thumbnails) stays in the
//! file only when another placement still draws it, which the plan names as it names any image
//! drawn elsewhere (see [`super::reused`]).
//!
//! [`MarkKind::Partial`]: partridge_protocol::MarkKind::Partial
//! [`MarkKind::Objects`]: partridge_protocol::MarkKind::Objects

use std::collections::BTreeSet;
use std::os::raw::{c_int, c_uint};
use std::ptr;

use partridge_protocol::MAX_RENDER_PIXELS;
use pdfium_render::prelude::*;

use super::marks::{grown, meets, GROW};
use crate::edit::image::RawPage;
use crate::scrub::facts::ImageFacts;
use crate::Failure;

// `FPDF_PAGEOBJ_IMAGE`.
const OBJ_IMAGE: c_int = 3;
// `FPDFBitmap_*` formats.
const BITMAP_GRAY: c_int = 1;
const BITMAP_BGR: c_int = 2;
const BITMAP_BGRX: c_int = 3;
const BITMAP_BGRA: c_int = 4;

/// The most samples of one image that are changed in part (as many as a drawing of a page may
/// have); a bigger image goes whole.
const MAX_SAMPLES: u64 = MAX_RENDER_PIXELS;
/// The most segments of a clip path that are looked at.
const MAX_CLIP_SEGMENTS: c_int = 64;

/// A matrix of PDFium: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct M(pub [f64; 6]);

impl M {
    pub(crate) fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    pub(crate) fn invert(&self) -> Option<M> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let m = M([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]);
        m.0.iter().all(|v| v.is_finite()).then_some(m)
    }

    /// `self` after `inner`: a point goes through `inner` first.
    pub(crate) fn after(&self, inner: &M) -> M {
        let [a, b, c, d, e, f] = self.0;
        let [p, q, r, s, t, u] = inner.0;
        M([
            a * p + c * q,
            b * p + d * q,
            a * r + c * s,
            b * r + d * s,
            a * t + c * u + e,
            b * t + d * u + f,
        ])
    }

    /// The bounds on the page of a box `[x0, y0, x1, y1]` of the space the matrix maps from.
    pub(crate) fn bounds(&self, r: [f64; 4]) -> [f64; 4] {
        let p = [
            self.apply(r[0], r[1]),
            self.apply(r[2], r[1]),
            self.apply(r[0], r[3]),
            self.apply(r[2], r[3]),
        ];
        [
            p.iter().map(|q| q.0).fold(f64::INFINITY, f64::min),
            p.iter().map(|q| q.1).fold(f64::INFINITY, f64::min),
            p.iter().map(|q| q.0).fold(f64::NEG_INFINITY, f64::max),
            p.iter().map(|q| q.1).fold(f64::NEG_INFINITY, f64::max),
        ]
    }
}

/// The square of sample `(x, y)` (row 0 is the top of the image) of an image of `w` by `h`
/// samples, in the image's unit square: `[u0, v0, u1, v1]`.
pub(crate) fn sample_square(w: u32, h: u32, x: u32, y: u32) -> [f64; 4] {
    let (wf, hf) = (f64::from(w), f64::from(h));
    [
        f64::from(x) / wf,
        1.0 - f64::from(y + 1) / hf,
        f64::from(x + 1) / wf,
        1.0 - f64::from(y) / hf,
    ]
}

/// Whether the square of the image drawn with `m` holds the box `r` (user space): every corner of
/// `r` in the unit square of the image, edges included (a region cut at the edge of a page that a
/// scan fills lies on its edge). The self-check takes the same corners with a millionth of the
/// square to spare, and the verifier the region less a point, so an image the engine blanks always
/// passes theirs.
pub(crate) fn holds(m: &M, r: [f32; 4]) -> bool {
    let Some(inv) = m.invert() else {
        return false;
    };
    let g = r.map(f64::from);
    [(g[0], g[1]), (g[2], g[1]), (g[0], g[3]), (g[2], g[3])]
        .iter()
        .all(|&(x, y)| {
            let (u, v) = inv.apply(x, y);
            (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)
        })
}

/// The samples of an image of `w` by `h` drawn with `m` whose squares meet any of `zones` (user
/// space, grown already): a flag for each sample, row by row from the top, and the box of them in
/// the image's grid, `[x0, y0, x1, y1)` (`None` when no sample meets a zone).
pub(crate) fn met_samples(
    m: &M,
    w: u32,
    h: u32,
    zones: &[[f32; 4]],
) -> Option<(Vec<bool>, [u32; 4])> {
    let inv = m.invert()?;
    let mut flags = vec![false; (w as usize) * (h as usize)];
    let mut bbox: Option<[u32; 4]> = None;
    for z in zones {
        let z64 = z.map(f64::from);
        // The samples the zone can reach: the box of its corners in the image's grid, one more
        // sample on every side.
        let b = inv.bounds(z64);
        let col = |u: f64| (u * f64::from(w)).floor();
        let row = |v: f64| ((1.0 - v) * f64::from(h)).floor();
        let x0 = (col(b[0]) - 1.0).max(0.0);
        let x1 = (col(b[2]) + 2.0).min(f64::from(w));
        let y0 = (row(b[3]) - 1.0).max(0.0);
        let y1 = (row(b[1]) + 2.0).min(f64::from(h));
        if !(x0 < x1 && y0 < y1) {
            continue;
        }
        for y in y0 as u32..y1 as u32 {
            for x in x0 as u32..x1 as u32 {
                let s = m.bounds(sample_square(w, h, x, y));
                let s = [s[0] as f32, s[1] as f32, s[2] as f32, s[3] as f32];
                if !meets(s, *z) {
                    continue;
                }
                flags[(y as usize) * (w as usize) + x as usize] = true;
                bbox = Some(match bbox {
                    None => [x, y, x + 1, y + 1],
                    Some(b) => [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)],
                });
            }
        }
    }
    bbox.map(|b| (flags, b))
}

/// The parts of an image of `w` by `h` that stay when the box `cut` (`[x0, y0, x1, y1)` in its
/// grid) goes: the rows above it, the rows below it, and left and right of it in its rows. Each
/// `[x0, y0, x1, y1)`, none empty. With `overlap`, the parts left and right of it take one more row
/// of the parts above and below it each way: drawn over those, the same samples leave no seam
/// where two pieces of a turned image meet (the page would show through their blended edges); an
/// image with a mask is drawn without, as its samples would blend twice.
pub(crate) fn pieces(w: u32, h: u32, cut: [u32; 4], overlap: bool) -> Vec<[u32; 4]> {
    let [x0, y0, x1, y1] = cut;
    let (top, bottom) = if overlap {
        (y0.saturating_sub(1), (y1 + 1).min(h))
    } else {
        (y0, y1)
    };
    [
        [0, 0, w, y0],
        [0, y1, w, h],
        [0, top, x0, bottom],
        [x1, top, w, bottom],
    ]
    .into_iter()
    .filter(|p| p[0] < p[2] && p[1] < p[3])
    .collect()
}

/// The matrix that draws the part `p` (`[x0, y0, x1, y1)` of the grid of an image of `w` by `h`)
/// where the image drawn with `m` draws it.
pub(crate) fn piece_matrix(m: &M, w: u32, h: u32, p: [u32; 4]) -> M {
    let (wf, hf) = (f64::from(w), f64::from(h));
    let [x0, y0, x1, y1] = p.map(f64::from);
    // The part's unit square in the image's unit square (row 0 is the top).
    let t = M([
        (x1 - x0) / wf,
        0.0,
        0.0,
        (y1 - y0) / hf,
        x0 / wf,
        1.0 - y1 / hf,
    ]);
    m.after(&t)
}

/// The samples of an image: colour (red, green, blue) and, for one with a mask, alpha.
#[derive(Clone, PartialEq)]
pub(crate) struct Samples {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
    /// Every sample is a gray (red, green and blue the same).
    pub gray: bool,
}

impl Samples {
    fn part(&self, p: [u32; 4]) -> Samples {
        let [x0, y0, x1, y1] = p;
        let (w, h) = (x1 - x0, y1 - y0);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        let mut alpha = self
            .alpha
            .as_ref()
            .map(|_| Vec::with_capacity((w * h) as usize));
        for y in y0..y1 {
            let at = (y * self.w + x0) as usize;
            rgb.extend_from_slice(&self.rgb[at * 3..(at + w as usize) * 3]);
            if let (Some(out), Some(a)) = (alpha.as_mut(), self.alpha.as_ref()) {
                out.extend_from_slice(&a[at..at + w as usize]);
            }
        }
        // A part whose samples are all opaque needs no mask.
        if alpha.as_ref().is_some_and(|a| a.iter().all(|v| *v == 255)) {
            alpha = None;
        }
        Samples {
            w,
            h,
            rgb,
            alpha,
            gray: self.gray,
        }
    }
}

/// A bitmap read back: its width and height, red, green and blue of each pixel, and its alpha
/// when it has one.
type Read = (u32, u32, Vec<u8>, Option<Vec<u8>>);

/// Reads a PDFium bitmap into red, green and blue (and gray), `None` for a format it is not.
fn read_bitmap(b: &dyn PdfiumLibraryBindings, bitmap: FPDF_BITMAP) -> Option<Read> {
    if bitmap.is_null() {
        return None;
    }
    // SAFETY (the reads below): the bitmap is PDFium's and alive until the caller destroys it.
    let (w, h, stride, format, buffer) = unsafe {
        (
            b.FPDFBitmap_GetWidth(bitmap),
            b.FPDFBitmap_GetHeight(bitmap),
            b.FPDFBitmap_GetStride(bitmap),
            b.FPDFBitmap_GetFormat(bitmap),
            b.FPDFBitmap_GetBuffer(bitmap).cast::<u8>(),
        )
    };
    let bpp: usize = match format {
        BITMAP_GRAY => 1,
        BITMAP_BGR => 3,
        BITMAP_BGRX | BITMAP_BGRA => 4,
        _ => return None,
    };
    if w <= 0 || h <= 0 || buffer.is_null() || (stride as usize) < (w as usize) * bpp {
        return None;
    }
    if (w as u64) * (h as u64) > MAX_SAMPLES {
        return None;
    }
    let (w, h, stride) = (w as usize, h as usize, stride as usize);
    // SAFETY: PDFium's bitmap holds `stride * h` bytes.
    let data = unsafe { std::slice::from_raw_parts(buffer, stride * h) };
    let mut rgb = Vec::with_capacity(w * h * 3);
    let mut alpha = (format == BITMAP_BGRA).then(|| Vec::with_capacity(w * h));
    for y in 0..h {
        let row = &data[y * stride..y * stride + w * bpp];
        for px in row.chunks_exact(bpp) {
            if bpp == 1 {
                rgb.extend_from_slice(&[px[0], px[0], px[0]]);
            } else {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            }
            if let Some(a) = alpha.as_mut() {
                a.push(px[3]);
            }
        }
    }
    Some((w as u32, h as u32, rgb, alpha))
}

fn get_matrix(b: &dyn PdfiumLibraryBindings, o: FPDF_PAGEOBJECT) -> Option<M> {
    let mut m = FS_MATRIX {
        a: 0.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        e: 0.0,
        f: 0.0,
    };
    // SAFETY: the object is alive; `m` is written by the call.
    if !b.is_true(unsafe { b.FPDFPageObj_GetMatrix(o, &mut m) }) {
        return None;
    }
    let m = M([m.a, m.b, m.c, m.d, m.e, m.f].map(f64::from));
    m.0.iter().all(|v| v.is_finite()).then_some(m)
}

fn set_matrix(b: &dyn PdfiumLibraryBindings, o: FPDF_PAGEOBJECT, m: &M) -> bool {
    let v = m.0.map(|x| x as f32);
    if !v.iter().all(|x| x.is_finite()) {
        return false;
    }
    let m = FS_MATRIX {
        a: v[0],
        b: v[1],
        c: v[2],
        d: v[3],
        e: v[4],
        f: v[5],
    };
    // SAFETY: the object is alive; the matrix is read by the call.
    b.is_true(unsafe { b.FPDFPageObj_SetMatrix(o, &m) })
}

/// The samples of the image object `o` at one pixel a sample: the colour as PDFium decodes it
/// (`FPDFImageObj_GetBitmap`: every filter, colour space, bit depth and `/Decode` undone), and for
/// a masked image the alpha its masks give, from the image drawn alone with its matrix set to its
/// size for the moment (`FPDFImageObj_GetRenderedBitmap`). The colours of the drawing must be the
/// decoded ones wherever it is not fully transparent, or there are no samples.
fn samples_of(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    page: FPDF_PAGE,
    o: FPDF_PAGEOBJECT,
    masked: bool,
) -> Option<Samples> {
    // SAFETY: the object is an image; the bitmap is ours and destroyed below.
    let bitmap = unsafe { b.FPDFImageObj_GetBitmap(o) };
    let read = read_bitmap(b, bitmap);
    if !bitmap.is_null() {
        // SAFETY: made above, destroyed once.
        unsafe { b.FPDFBitmap_Destroy(bitmap) };
    }
    let (w, h, rgb, _) = read?;
    let alpha = if masked {
        let old = get_matrix(b, o)?;
        if !set_matrix(b, o, &M([f64::from(w), 0.0, 0.0, f64::from(h), 0.0, 0.0])) {
            return None;
        }
        // SAFETY: the document and page are alive; the bitmap is ours and destroyed below.
        let drawn = unsafe { b.FPDFImageObj_GetRenderedBitmap(doc, page, o) };
        let back = set_matrix(b, o, &old);
        let read = read_bitmap(b, drawn);
        if !drawn.is_null() {
            // SAFETY: made above, destroyed once.
            unsafe { b.FPDFBitmap_Destroy(drawn) };
        }
        if !back {
            return None;
        }
        let (dw, dh, drgb, Some(alpha)) = read? else {
            return None;
        };
        if (dw, dh) != (w, h) {
            return None;
        }
        let same = (0..(w * h) as usize)
            .all(|i| alpha[i] == 0 || drgb[i * 3..i * 3 + 3] == rgb[i * 3..i * 3 + 3]);
        if !same {
            return None;
        }
        Some(alpha)
    } else {
        None
    };
    let gray = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .all(|p| p[0] == p[1] && p[1] == p[2]);
    Some(Samples {
        w,
        h,
        rgb,
        alpha,
        gray,
    })
}

/// New image objects, not on a page yet: destroyed when dropped, unless they were put on one.
pub(crate) struct Fresh<'b> {
    b: &'b dyn PdfiumLibraryBindings,
    pub objects: Vec<FPDF_PAGEOBJECT>,
}

impl Drop for Fresh<'_> {
    fn drop(&mut self) {
        for o in self.objects.drain(..) {
            // SAFETY: the object was made by `FPDFPageObj_NewImageObj` and is on no page.
            unsafe { self.b.FPDFPageObj_Destroy(o) };
        }
    }
}

/// A new image object of `s` with the matrix `m`, read back: its colours (and alpha, with a mask)
/// must be `s` exactly. `None` when PDFium did not make it so.
fn new_image(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    s: &Samples,
    m: &M,
) -> Option<FPDF_PAGEOBJECT> {
    let (w, h) = (s.w as usize, s.h as usize);
    let format = match (&s.alpha, s.gray) {
        (Some(_), _) => BITMAP_BGRA,
        (None, true) => BITMAP_GRAY,
        (None, false) => BITMAP_BGR,
    };
    let bpp = match format {
        BITMAP_GRAY => 1,
        BITMAP_BGR => 3,
        _ => 4,
    };
    // SAFETY: a new bitmap that PDFium allocates; destroyed below.
    let bitmap =
        unsafe { b.FPDFBitmap_CreateEx(w as c_int, h as c_int, format, ptr::null_mut(), 0) };
    if bitmap.is_null() {
        return None;
    }
    // SAFETY: the bitmap is alive; its buffer holds `stride * h` bytes.
    let (stride, buffer) = unsafe {
        (
            b.FPDFBitmap_GetStride(bitmap) as usize,
            b.FPDFBitmap_GetBuffer(bitmap).cast::<u8>(),
        )
    };
    if buffer.is_null() || stride < w * bpp {
        // SAFETY: made above, destroyed once.
        unsafe { b.FPDFBitmap_Destroy(bitmap) };
        return None;
    }
    // SAFETY: as above; nobody else holds the buffer.
    let data = unsafe { std::slice::from_raw_parts_mut(buffer, stride * h) };
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let c = &s.rgb[i * 3..i * 3 + 3];
            let px = &mut data[y * stride + x * bpp..y * stride + (x + 1) * bpp];
            match bpp {
                1 => px[0] = c[0],
                _ => {
                    px[0] = c[2];
                    px[1] = c[1];
                    px[2] = c[0];
                    if bpp == 4 {
                        px[3] = s.alpha.as_ref().map_or(255, |a| a[i]);
                    }
                }
            }
        }
    }
    // SAFETY: the document is alive; the new object is ours until it is put on a page.
    let o = unsafe { b.FPDFPageObj_NewImageObj(doc) };
    if o.is_null() {
        // SAFETY: made above, destroyed once.
        unsafe { b.FPDFBitmap_Destroy(bitmap) };
        return None;
    }
    // SAFETY: no pages are named (the object is on none); PDFium copies the bitmap.
    let set = b.is_true(unsafe { b.FPDFImageObj_SetBitmap(ptr::null_mut(), 0, o, bitmap) });
    // SAFETY: made above, destroyed once.
    unsafe { b.FPDFBitmap_Destroy(bitmap) };
    let fail = |o: FPDF_PAGEOBJECT| {
        // SAFETY: the object is on no page.
        unsafe { b.FPDFPageObj_Destroy(o) };
        None
    };
    if !set {
        return fail(o);
    }
    // Read back: what PDFium will write is what was meant.
    let Some(mut back) = samples_of(b, doc, ptr::null_mut(), o, s.alpha.is_some()) else {
        return fail(o);
    };
    #[cfg(debug_assertions)]
    if SPOIL.with(|c| c.replace(false)) {
        if let Some(v) = back.rgb.first_mut() {
            *v ^= 1;
        }
    }
    if back.w != s.w || back.h != s.h || back.rgb != s.rgb || back.alpha != s.alpha {
        return fail(o);
    }
    if !set_matrix(b, o, m) {
        return fail(o);
    }
    Some(o)
}

#[cfg(debug_assertions)]
thread_local! {
    static SPOIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test builds only: on this thread, the next new image reads back one sample off, as if PDFium
/// had stored another picture than the one it was given (the image then goes whole).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn spoil_next_read_back_for_tests() {
    SPOIL.with(|c| c.set(true));
}

/// Test builds only: on this thread, the next new image reads back as it was written again (see
/// [`spoil_next_read_back_for_tests`]).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn unspoil_read_back_for_tests() {
    SPOIL.with(|c| c.set(false));
}

/// Test builds only: whether the samples of the image object at `index` of page `page` can be read
/// as those of a masked image (`samples_of` with a mask): `None` when the colours PDFium draws are
/// not the decoded ones wherever the image is not fully transparent (a soft mask with `/Matte`,
/// say), `Some(has_alpha)` otherwise.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn masked_samples_for_tests(document: &PdfDocument<'_>, page: u32, index: u32) -> Option<bool> {
    let doc = crate::annots::raw_document(document)?;
    let raw = RawPage::load(document, page).ok()?;
    let o = raw.object(index)?;
    samples_of(raw.b, doc, raw.page, o, true).map(|s| s.alpha.is_some())
}

/// What becomes of one image of the page.
pub(crate) enum Work<'b> {
    /// It goes whole.
    Whole,
    /// It is replaced by the new objects of `fresh` (one blanked image, or the pieces of a cut
    /// one, possibly none), which lose the samples in `gone` (on the page, user space).
    Partial {
        index: u32,
        fresh: Fresh<'b>,
        /// How many new objects take its place.
        pieces: usize,
        gone: [f32; 4],
        /// The bounds of the image on the page (user space).
        bounds: [f32; 4],
        /// The edges of the pieces of a cut image (user space, each from one corner to the next),
        /// none for a blanked one: along them the drawing of the page may differ by a pixel or so
        /// (PDFium draws each piece with samples of its own, and blends its edge with what lies
        /// behind it), so the check of the look lets [`SEAM_REACH`] pixels on either side through.
        seams: Vec<[f64; 4]>,
        /// The new object is the image blanked under the regions (it still lies under them).
        blanked: bool,
    },
}

/// Whether the clip of `o` is none at all, or one rectangle along the axes of the page that holds
/// the bounds `bounds` of the object: a new image without a clip then draws the same.
fn clip_holds(b: &dyn PdfiumLibraryBindings, o: FPDF_PAGEOBJECT, bounds: [f32; 4]) -> bool {
    // SAFETY (the reads below): the object belongs to the loaded page; the clip is the object's.
    let clip = unsafe { b.FPDFPageObj_GetClipPath(o) };
    if clip.is_null() {
        return true;
    }
    let paths = unsafe { b.FPDFClipPath_CountPaths(clip) };
    if paths <= 0 {
        return paths == -1 || paths == 0;
    }
    let mut boxes = Vec::new();
    for p in 0..paths {
        let n = unsafe { b.FPDFClipPath_CountPathSegments(clip, p) };
        if !(4..=MAX_CLIP_SEGMENTS).contains(&n) {
            return false;
        }
        let mut pts = Vec::new();
        for s in 0..n {
            let seg = unsafe { b.FPDFClipPath_GetPathSegment(clip, p, s) };
            if seg.is_null() {
                return false;
            }
            // Moves and lines only.
            let kind = unsafe { b.FPDFPathSegment_GetType(seg) };
            if kind != 0 && kind != 2 {
                return false;
            }
            let (mut x, mut y) = (0.0f32, 0.0f32);
            if !b.is_true(unsafe { b.FPDFPathSegment_GetPoint(seg, &mut x, &mut y) }) {
                return false;
            }
            pts.push((x, y));
        }
        let x0 = pts.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let x1 = pts.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
        let y0 = pts.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
        let y1 = pts.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        if !pts
            .iter()
            .all(|(x, y)| (near(*x, x0) || near(*x, x1)) && (near(*y, y0) || near(*y, y1)))
        {
            return false;
        }
        boxes.push([x0, y0, x1, y1]);
    }
    // Every path of the clip holds the image.
    boxes.iter().all(|c| {
        c[0] <= bounds[0] + 0.01
            && c[1] <= bounds[1] + 0.01
            && c[2] >= bounds[2] - 0.01
            && c[3] >= bounds[3] - 0.01
    })
}

/// What becomes of the image object at `index` of the page (an image of the page, not of a form)
/// that partial regions meet and whole-object regions do not. `regions` are the partial regions
/// of the page (user space, not grown), `facts` what the file says of the image's stream (`None`
/// when its data is in no stream of its own: an inline image).
pub(crate) fn work<'b>(
    raw: &RawPage<'b>,
    doc: FPDF_DOCUMENT,
    index: u32,
    regions: &[[f32; 4]],
    fill: [u8; 3],
    facts: Option<&ImageFacts>,
) -> Work<'b> {
    let b = raw.b;
    let Some(o) = raw.object(index) else {
        return Work::Whole;
    };
    // SAFETY (the reads below): the object belongs to the loaded page.
    if unsafe { b.FPDFPageObj_GetType(o) } != OBJ_IMAGE {
        return Work::Whole;
    }
    let Some(f) = facts else {
        return Work::Whole;
    };
    if f.stencil || f.special || raw.in_layer(o) {
        return Work::Whole;
    }
    if b.is_true(unsafe { b.FPDFPageObj_HasTransparency(o) }) {
        return Work::Whole;
    }
    let (mut l, mut bo, mut r, mut t) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    if !b.is_true(unsafe { b.FPDFPageObj_GetBounds(o, &mut l, &mut bo, &mut r, &mut t) }) {
        return Work::Whole;
    }
    if !clip_holds(b, o, [l, bo, r, t]) {
        return Work::Whole;
    }
    let (mut w, mut h) = (0 as c_uint, 0 as c_uint);
    if !b.is_true(unsafe { b.FPDFImageObj_GetImagePixelSize(o, &mut w, &mut h) })
        || w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > MAX_SAMPLES
    {
        return Work::Whole;
    }
    let Some(m) = get_matrix(b, o) else {
        return Work::Whole;
    };
    let zones: Vec<[f32; 4]> = regions.iter().map(|r| grown(*r, GROW)).collect();
    // Its bounds meet a region and none of its samples does (a turned image whose corner passes
    // by): it goes whole, as its bounds say (it is rare, and a needle of it is already counted).
    let Some((flags, cut)) = met_samples(&m, w, h, &zones) else {
        return Work::Whole;
    };
    let Some(mut s) = samples_of(b, doc, raw.page, o, f.masked) else {
        return Work::Whole;
    };
    if (s.w, s.h) != (w, h) {
        return Work::Whole;
    }
    let gone = m.bounds(cut_square(w, h, cut));
    let gone = [
        gone[0] as f32,
        gone[1] as f32,
        gone[2] as f32,
        gone[3] as f32,
    ];
    let blank = s.alpha.is_none()
        && regions
            .iter()
            .filter(|r| {
                let mb = m.bounds([0.0, 0.0, 1.0, 1.0]);
                meets(
                    [mb[0] as f32, mb[1] as f32, mb[2] as f32, mb[3] as f32],
                    grown(**r, GROW),
                )
            })
            .all(|r| holds(&m, *r));
    let mut fresh = Fresh {
        b,
        objects: Vec::new(),
    };
    let mut seams = Vec::new();
    if blank {
        // An image the regions take all of carries nothing that stays: it goes whole, as the box
        // covers it.
        if flags.iter().all(|f| *f) {
            return Work::Whole;
        }
        // The samples that go take the fill colour; a gray image stays gray only when the fill is
        // a gray.
        if s.gray && !(fill[0] == fill[1] && fill[1] == fill[2]) {
            s.gray = false;
        }
        let before = s.rgb.clone();
        for (i, met) in flags.iter().enumerate() {
            if *met {
                s.rgb[i * 3..i * 3 + 3].copy_from_slice(&fill);
            }
        }
        // Samples that were the fill colour already: the new image would be the old one, whose
        // data is a needle of the check. It goes whole instead.
        if s.rgb == before {
            return Work::Whole;
        }
        match new_image(b, doc, &s, &m) {
            Some(n) => fresh.objects.push(n),
            None => return Work::Whole,
        }
    } else {
        for p in pieces(w, h, cut, s.alpha.is_none()) {
            let pm = piece_matrix(&m, w, h, p);
            match new_image(b, doc, &s.part(p), &pm) {
                Some(n) => fresh.objects.push(n),
                None => return Work::Whole,
            }
            seams.extend(edges(&pm));
        }
    }
    drop(flags);
    let pieces = fresh.objects.len();
    Work::Partial {
        index,
        fresh,
        pieces,
        gone,
        bounds: [l, bo, r, t],
        seams,
        blanked: blank,
    }
}

/// How far from an edge of a piece of a cut image (in pixels of the drawing the look check
/// compares) the drawings of the page may differ: a pixel and a half, which holds the edge a pixel
/// shares between two pieces, or between a piece and the page, whatever the turn of the image.
pub(crate) const SEAM_REACH: f32 = 1.5;

/// The edges of the square of an image drawn with `m` (user space), each `[x0, y0, x1, y1]`.
fn edges(m: &M) -> [[f64; 4]; 4] {
    let p = [
        m.apply(0.0, 0.0),
        m.apply(1.0, 0.0),
        m.apply(1.0, 1.0),
        m.apply(0.0, 1.0),
    ];
    let e = |a: (f64, f64), b: (f64, f64)| [a.0, a.1, b.0, b.1];
    [e(p[0], p[1]), e(p[1], p[2]), e(p[2], p[3]), e(p[3], p[0])]
}

/// The square, in the image's unit square, of the samples of `[x0, y0, x1, y1)` of its grid.
fn cut_square(w: u32, h: u32, c: [u32; 4]) -> [f64; 4] {
    let a = sample_square(w, h, c[0], c[3] - 1);
    let z = sample_square(w, h, c[2] - 1, c[1]);
    [a[0], a[1], z[2], z[3]]
}

/// Takes the objects at `remove` off the page and puts the new objects of each partial work in
/// the place of its image (the image leaves the page), from the end of the list backwards so that
/// the places of the others hold, and writes the page again.
pub(crate) fn change(
    raw: &RawPage<'_>,
    remove: &BTreeSet<u32>,
    works: &mut [Work<'_>],
) -> Result<(), Failure> {
    let b = raw.b;
    // What marked content said of what goes is taken out of what stays (see
    // `objects::Found::described`).
    let mut leaving = remove.clone();
    leaving.extend(works.iter().filter_map(|w| match w {
        Work::Partial { index, .. } => Some(*index),
        Work::Whole => None,
    }));
    super::objects::strip_describing(raw, &leaving);
    // Whole objects and replaced images, last first.
    let mut steps: Vec<(u32, Option<usize>)> = remove.iter().map(|i| (*i, None)).collect();
    for (k, w) in works.iter().enumerate() {
        if let Work::Partial { index, .. } = w {
            steps.push((*index, Some(k)));
        }
    }
    steps.sort_by_key(|s| std::cmp::Reverse(s.0));
    for (index, work) in &steps {
        let Some(old) = raw.object(*index) else {
            return Err(super::refused("an object to take out is not on the page"));
        };
        if let Some(k) = work {
            let Work::Partial { fresh, .. } = &mut works[*k] else {
                continue;
            };
            // The new objects go in front of the old one, in order; once on the page they are
            // the page's.
            for j in 0..fresh.objects.len() {
                let n = fresh.objects[j];
                // SAFETY: the new object is ours until it is inserted.
                if !b.is_true(unsafe {
                    b.FPDFPage_InsertObjectAtIndex(raw.page, n, *index as usize + j)
                }) {
                    fresh.objects.drain(..j);
                    return Err(super::refused(
                        "PDFium could not put a new image on the page",
                    ));
                }
            }
            let placed = std::mem::take(&mut fresh.objects);
            let Some(again) = raw.object(*index + placed.len() as u32) else {
                return Err(super::refused("an image to replace is not on the page"));
            };
            if again != old {
                return Err(super::refused("an image to replace moved on the page"));
            }
        }
        // SAFETY: the object belongs to the loaded page; it is ours once removed, destroyed once.
        unsafe {
            if !b.is_true(b.FPDFPage_RemoveObject(raw.page, old)) {
                return Err(super::refused(
                    "PDFium could not take an object off the page",
                ));
            }
            b.FPDFPageObj_Destroy(old);
        }
    }
    raw.regenerate()
}

/// The place after a change of the object at `index` of the page (one that stays, or the first
/// of what stands in its place), when the change put, at each place `moved` names (places before
/// the change), as many objects as it says (none for an object that went).
pub(crate) fn place_after(index: u32, moved: &[(u32, usize)]) -> u32 {
    let shift: i64 = moved
        .iter()
        .filter(|(i, _)| *i < index)
        .map(|(_, n)| *n as i64 - 1)
        .sum();
    (i64::from(index) + shift).max(0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The samples of an image of 4 x 2 samples drawn with `m` that `zone` meets.
    fn flags_of(m: M, zone: [f32; 4]) -> Vec<bool> {
        met_samples(&m, 4, 2, &[zone])
            .map(|(f, _)| f)
            .unwrap_or_default()
    }

    #[test]
    fn the_samples_a_zone_meets_follow_the_matrix_of_the_image() {
        // Upright on [0, 0, 40, 20]: row 0 is the top (y 10..20), column 0 the left (x 0..10). A
        // zone in the top left sample only.
        let upright = M([40.0, 0.0, 0.0, 20.0, 0.0, 0.0]);
        let zone = [2.0, 12.0, 8.0, 18.0];
        assert_eq!(
            flags_of(upright, zone),
            [true, false, false, false, false, false, false, false]
        );
        // Mirrored left to right: the top left of the page is the top right sample.
        let mirrored = M([-40.0, 0.0, 0.0, 20.0, 40.0, 0.0]);
        assert_eq!(
            flags_of(mirrored, zone),
            [false, false, false, true, false, false, false, false]
        );
        // Upside down: the top left of the page is the bottom left sample.
        let flipped = M([40.0, 0.0, 0.0, -20.0, 0.0, 20.0]);
        assert_eq!(
            flags_of(flipped, zone),
            [false, false, false, false, true, false, false, false]
        );
        // A quarter turn (the width of the image runs up the page, on x 0..20, y 0..40): sample
        // (0, 1) has u 0..0.25 and v 0..0.5, so it lies on x 10..20, y 0..10.
        let turned = M([0.0, 40.0, -20.0, 0.0, 20.0, 0.0]);
        let f = flags_of(turned, [12.0, 2.0, 18.0, 8.0]);
        assert_eq!(f.iter().filter(|v| **v).count(), 1);
        assert!(f[4]);
        // A zone that meets no sample.
        assert!(met_samples(&upright, 4, 2, &[[50.0, 50.0, 60.0, 60.0]]).is_none());
        // Touching counts (the zone is grown already).
        assert_eq!(
            flags_of(upright, [10.0, 10.0, 10.0, 10.0])
                .iter()
                .filter(|v| **v)
                .count(),
            4
        );
    }

    #[test]
    fn the_box_of_the_samples_that_go_and_the_pieces_that_stay() {
        let upright = M([40.0, 0.0, 0.0, 20.0, 0.0, 0.0]);
        let (_, b) = met_samples(&upright, 4, 2, &[[12.0, 2.0, 18.0, 18.0]]).unwrap();
        assert_eq!(b, [1, 0, 2, 2]);
        // One sample alone is a box of one.
        let (_, one) = met_samples(&upright, 4, 2, &[[2.0, 12.0, 8.0, 18.0]]).unwrap();
        assert_eq!(one, [0, 0, 1, 1]);
        assert_eq!(pieces(4, 2, one, false), vec![[0, 1, 4, 2], [1, 0, 4, 1]]);
        // With overlap the piece beside the box takes the row below it too.
        assert_eq!(pieces(4, 2, one, true), vec![[0, 1, 4, 2], [1, 0, 4, 2]]);
        assert_eq!(pieces(4, 2, b, false), vec![[0, 0, 1, 2], [2, 0, 4, 2]]);
        assert_eq!(pieces(4, 2, b, true), vec![[0, 0, 1, 2], [2, 0, 4, 2]]);
        assert_eq!(
            pieces(10, 10, [3, 4, 6, 7], false),
            vec![[0, 0, 10, 4], [0, 7, 10, 10], [0, 4, 3, 7], [6, 4, 10, 7]]
        );
        assert_eq!(
            pieces(10, 10, [3, 4, 6, 7], true),
            vec![[0, 0, 10, 4], [0, 7, 10, 10], [0, 3, 3, 8], [6, 3, 10, 8]]
        );
        assert!(pieces(4, 2, [0, 0, 4, 2], true).is_empty());
        // A piece is drawn where the image drew those samples.
        let m = M([-40.0, 0.0, 0.0, 20.0, 40.0, 100.0]);
        let pm = piece_matrix(&m, 4, 2, [2, 1, 4, 2]);
        let b = pm.bounds([0.0, 0.0, 1.0, 1.0]);
        let want = m.bounds([0.5, 0.0, 1.0, 0.5]);
        for k in 0..4 {
            assert!((b[k] - want[k]).abs() < 1e-9, "{b:?} {want:?}");
        }
        // The square of a box of samples.
        assert_eq!(cut_square(4, 2, [1, 0, 3, 1]), [0.25, 0.5, 0.75, 1.0]);
    }

    #[test]
    fn a_part_keeps_its_samples_and_its_alpha_only_where_it_needs_one() {
        // 3 x 2: the left column transparent, the rest opaque.
        let s = Samples {
            w: 3,
            h: 2,
            rgb: (0..18).collect(),
            alpha: Some(vec![0, 255, 255, 10, 255, 255]),
            gray: false,
        };
        let right = s.part([1, 0, 3, 2]);
        assert_eq!((right.w, right.h), (2, 2));
        assert_eq!(right.rgb, vec![3, 4, 5, 6, 7, 8, 12, 13, 14, 15, 16, 17]);
        assert_eq!(right.alpha, None, "all opaque: no mask");
        let left = s.part([0, 1, 2, 2]);
        assert_eq!(left.rgb, vec![9, 10, 11, 12, 13, 14]);
        assert_eq!(left.alpha, Some(vec![10, 255]));
        let opaque = Samples {
            alpha: None,
            ..s.clone()
        };
        assert_eq!(opaque.part([0, 0, 1, 1]).alpha, None);
    }

    #[test]
    fn an_image_holds_a_region_up_to_its_edges_and_no_further() {
        let m = M([40.0, 0.0, 0.0, 20.0, 100.0, 100.0]);
        assert!(holds(&m, [101.0, 101.0, 139.0, 119.0]));
        assert!(holds(&m, [100.0, 100.0, 140.0, 120.0]));
        assert!(!holds(&m, [99.99, 101.0, 139.0, 119.0]));
        assert!(!holds(&m, [101.0, 99.99, 139.0, 119.0]));
        assert!(!holds(&m, [101.0, 101.0, 139.0, 120.01]));
        assert!(!holds(&m, [101.0, 101.0, 140.01, 119.0]));
        // Turned: the image covers x 80..100, y 100..140.
        let t = M([0.0, 40.0, -20.0, 0.0, 100.0, 100.0]);
        assert!(holds(&t, [81.0, 101.0, 99.0, 139.0]));
        assert!(!holds(&t, [101.0, 101.0, 139.0, 119.0]));
        assert!(!holds(&M([0.0; 6]), [1.0, 1.0, 2.0, 2.0]));
    }

    #[test]
    fn the_places_of_objects_after_the_change() {
        // Objects 0..6: 1 goes, 2 is blanked, 4 is cut into 3, 5 is blanked.
        let moved = [(1, 0), (2, 1), (4, 3), (5, 1)];
        assert_eq!(place_after(2, &moved), 1);
        assert_eq!(place_after(5, &moved), 6);
        assert_eq!(place_after(0, &moved), 0);
        // A cut into nothing moves the rest up.
        assert_eq!(place_after(3, &[(0, 0), (3, 1)]), 2);
        // A run of text in front, written again as two parts.
        assert_eq!(place_after(4, &[(1, 2), (4, 1)]), 5);
    }

    #[test]
    fn the_edges_of_a_piece_run_round_its_square() {
        let m = M([2.0, 0.0, 0.0, 3.0, 10.0, 20.0]);
        assert_eq!(
            edges(&m),
            [
                [10.0, 20.0, 12.0, 20.0],
                [12.0, 20.0, 12.0, 23.0],
                [12.0, 23.0, 10.0, 23.0],
                [10.0, 23.0, 10.0, 20.0],
            ]
        );
        // Turned a quarter: the first edge runs up the page.
        let t = M([0.0, 2.0, -3.0, 0.0, 10.0, 20.0]);
        assert_eq!(edges(&t)[0], [10.0, 20.0, 10.0, 22.0]);
    }

    #[test]
    fn a_matrix_inverts_and_composes() {
        let m = M([2.0, 0.0, 0.0, 3.0, 10.0, 20.0]);
        let inv = m.invert().unwrap();
        let (x, y) = inv.apply(12.0, 23.0);
        assert!((x - 1.0).abs() < 1e-9 && (y - 1.0).abs() < 1e-9);
        assert!(M([1.0, 2.0, 2.0, 4.0, 0.0, 0.0]).invert().is_none());
        // A matrix that all but collapses the image has no inverse; one just above the limit has.
        assert!(M([1e-13, 0.0, 0.0, 1.0, 0.0, 0.0]).invert().is_none());
        assert!(M([1e-12, 0.0, 0.0, 1.0, 0.0, 0.0]).invert().is_some());
        assert!(M([f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0]).invert().is_none());
        // Composition and inversion of matrices with every entry in use: a point goes through the
        // inner one first.
        let a = M([2.0, 0.5, -0.75, 3.0, 11.0, -7.0]);
        let b = M([0.3, -1.25, 0.8, 0.6, 4.5, 2.5]);
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (2.5, -3.5)] {
            let (bx, by) = b.apply(x, y);
            let want = a.apply(bx, by);
            let got = a.after(&b).apply(x, y);
            assert!((got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9);
            let (ix, iy) = a.invert().unwrap().apply(a.apply(x, y).0, a.apply(x, y).1);
            assert!((ix - x).abs() < 1e-9 && (iy - y).abs() < 1e-9);
        }
        let t = M([0.5, 0.0, 0.0, 0.5, 0.5, 0.0]);
        let (x, y) = m.after(&t).apply(1.0, 1.0);
        assert!((x - 12.0).abs() < 1e-9 && (y - 21.5).abs() < 1e-9);
    }
}
