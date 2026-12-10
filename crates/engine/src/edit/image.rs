//! The pictures of a page: listing them, moving and resizing one, taking one off, and putting a
//! JPEG in its place. Everything here is PDFium's own page object calls, on a page loaded for the
//! purpose and closed again; what a change does to the rest of the page is checked by the caller
//! (`edit::mod`, with `changecheck`).
//!
//! A picture is the page object of type image in the list of the objects of a page. Pictures drawn
//! inside a form object (a logo of a template, say) are objects of the form, not of the page, and are
//! not listed. The same picture stored once in the file and drawn in three places is three page
//! objects: a change names one of them, and the engine changes that object only. PDFium holds
//! the stored picture shared between them, so a replacement is made as a new object, with a
//! picture of its own, put at the same place of the list (the order in which things are drawn is
//! kept), and never by loading the JPEG into the shared picture.
//!
//! Where a picture is on the page is a box in the page's own coordinates (PDF user space); the
//! window and the protocol speak of the page as it is drawn, after the turn of the page and the place of
//! its box. [`Frame`] is the map between the two. PDFium's own call for it (`FPDF_PageToDevice`)
//! gives whole device units, so it is asked at a thousand units to the point and the part that turns
//! is rounded to the one of the eight ways a page can be turned and mirrored (it is always one of
//! them): what is left is a shift that is right to a thousandth of a point.

use std::os::raw::{c_float, c_int, c_uint, c_ulong, c_void};
use std::ptr;

use partridge_protocol::{
    object_ability, ErrorCode, ImageFormat, ObjectInfo, ObjectKind, MAX_EDIT_COORDINATE,
    MAX_OBJECTS_LISTED, MAX_OBJECT_SIDE, MIN_OBJECT_SIDE,
};
use pdfium_render::prelude::*;
use ring::digest;

use crate::{fail, Failure};

// `FPDF_PAGEOBJ_*`.
const OBJ_IMAGE: c_int = 3;

/// Most bytes of the data of one picture that is read to describe it.
const MAX_ITEM_BYTES: usize = 128 * 1024 * 1024;
/// Most bytes of picture data that one listing reads.
const MAX_TOTAL_BYTES: usize = 1024 * 1024 * 1024;
/// Most segments of the clip paths of one picture.
const MAX_CLIP_SEGMENTS: usize = 100_000;
/// Device units to the point when the map of a page is asked of PDFium.
const SCALE: f64 = 1000.0;
/// The most a coordinate on the page may be moved from where it was, in points: the same as the
/// largest page.
const MAX_PLACE: f64 = 1.0e6;

fn refused<T>(message: impl Into<String>) -> Result<T, Failure> {
    fail(ErrorCode::EditRefused, message)
}

fn stale<T>() -> Result<T, Failure> {
    fail(
        ErrorCode::EditStale,
        "the picture is not where it was: the page has changed since it was listed",
    )
}

/// The map between the page's own coordinates and the page as it is drawn: `drawn = l * page + t`
/// where `l` has one non-zero entry of one or minus one in each row and column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    /// `[[a, c], [b, d]]`: x' = a x + c y + tx, y' = b x + d y + ty.
    l: [[f64; 2]; 2],
    t: [f64; 2],
}

impl Frame {
    /// A frame of these parts (tests only).
    #[cfg(test)]
    pub(crate) fn new_for_tests(l: [[f64; 2]; 2], t: [f64; 2]) -> Frame {
        Frame { l, t }
    }

    /// The frame of a page drawn as it is, without a turn or an offset (tests only).
    #[cfg(test)]
    pub(crate) fn identity_for_tests() -> Frame {
        Frame {
            l: [[1.0, 0.0], [0.0, 1.0]],
            t: [0.0, 0.0],
        }
    }

    /// A frame from the three points that fix it: where the page's origin, its first unit vector
    /// and its second unit vector land (in drawn units, not rounded).
    fn from_probes(origin: [f64; 2], x_unit: [f64; 2], y_unit: [f64; 2]) -> Option<Frame> {
        let column = |p: [f64; 2]| -> Option<[f64; 2]> {
            let v = [p[0] - origin[0], p[1] - origin[1]];
            let round = |c: f64| {
                let r = c.round();
                ((c - r).abs() < 0.05 && r.abs() <= 1.0).then_some(r)
            };
            Some([round(v[0])?, round(v[1])?])
        };
        let cx = column(x_unit)?;
        let cy = column(y_unit)?;
        // One non-zero entry in each row and each column.
        let det = cx[0] * cy[1] - cx[1] * cy[0];
        if det.abs() != 1.0 {
            return None;
        }
        Some(Frame {
            l: [[cx[0], cy[0]], [cx[1], cy[1]]],
            t: origin,
        })
    }

    /// A point of the page's own coordinates, on the drawn page.
    pub(crate) fn drawn(&self, x: f64, y: f64) -> [f64; 2] {
        [
            self.l[0][0] * x + self.l[0][1] * y + self.t[0],
            self.l[1][0] * x + self.l[1][1] * y + self.t[1],
        ]
    }

    /// A point of the drawn page, in the page's own coordinates (the map turned back: its linear
    /// part is a rotation or a mirror, so its inverse is its transpose).
    pub(crate) fn page(&self, x: f64, y: f64) -> [f64; 2] {
        let (u, v) = (x - self.t[0], y - self.t[1]);
        [
            self.l[0][0] * u + self.l[1][0] * v,
            self.l[0][1] * u + self.l[1][1] * v,
        ]
    }

    /// A vector of the drawn page, in the page's own coordinates.
    pub(crate) fn page_vector(&self, dx: f64, dy: f64) -> [f64; 2] {
        [
            self.l[0][0] * dx + self.l[1][0] * dy,
            self.l[0][1] * dx + self.l[1][1] * dy,
        ]
    }

    /// The box `[left, bottom, right, top]` of the page's own coordinates as `[left, top, right,
    /// bottom]` on the drawn page.
    pub(crate) fn drawn_rect(&self, b: [f32; 4]) -> [f32; 4] {
        let p = [
            self.drawn(f64::from(b[0]), f64::from(b[1])),
            self.drawn(f64::from(b[2]), f64::from(b[1])),
            self.drawn(f64::from(b[0]), f64::from(b[3])),
            self.drawn(f64::from(b[2]), f64::from(b[3])),
        ];
        let low = |i: usize| p.iter().map(|q| q[i]).fold(f64::MAX, f64::min) as f32;
        let high = |i: usize| p.iter().map(|q| q[i]).fold(f64::MIN, f64::max) as f32;
        [low(0), low(1), high(0), high(1)]
    }

    /// A box on the drawn page, `[left, top, right, bottom]`, as the box `[left, bottom, right,
    /// top]` in the page's own coordinates.
    pub(crate) fn page_rect(&self, r: [f32; 4]) -> [f64; 4] {
        let p = [
            self.page(f64::from(r[0]), f64::from(r[1])),
            self.page(f64::from(r[2]), f64::from(r[3])),
        ];
        [
            p[0][0].min(p[1][0]),
            p[0][1].min(p[1][1]),
            p[0][0].max(p[1][0]),
            p[0][1].max(p[1][1]),
        ]
    }
}

/// A page loaded for a change, closed again when it is dropped.
pub(crate) struct RawPage<'b> {
    pub(crate) b: &'b dyn PdfiumLibraryBindings,
    pub(crate) page: FPDF_PAGE,
    pub(crate) frame: Frame,
}

impl Drop for RawPage<'_> {
    fn drop(&mut self) {
        // SAFETY: the page was loaded by `RawPage::load` and is closed once.
        unsafe { self.b.FPDF_ClosePage(self.page) };
    }
}

impl<'b> RawPage<'b> {
    pub(crate) fn load(document: &'b PdfDocument<'_>, index: u32) -> Result<RawPage<'b>, Failure> {
        let Some(handle) = crate::annots::raw_document(document) else {
            return refused("the document cannot be reached");
        };
        let b = document.bindings();
        // SAFETY: the handle is the live document's; the page is closed by `Drop`.
        let page = unsafe { b.FPDF_LoadPage(handle, index as c_int) };
        if page.is_null() {
            return refused("the page could not be loaded");
        }
        let mut raw = RawPage {
            b,
            page,
            frame: Frame {
                l: [[1.0, 0.0], [0.0, 1.0]],
                t: [0.0, 0.0],
            },
        };
        raw.frame = raw.probe()?;
        Ok(raw)
    }

    fn probe(&self) -> Result<Frame, Failure> {
        // SAFETY: the page is loaded.
        let (w, h) = unsafe {
            (
                f64::from(self.b.FPDF_GetPageWidthF(self.page)),
                f64::from(self.b.FPDF_GetPageHeightF(self.page)),
            )
        };
        if !(w.is_finite()
            && h.is_finite()
            && w >= 1.0
            && h >= 1.0
            && w * SCALE < 2.0e9
            && h * SCALE < 2.0e9)
        {
            return refused("the page has no usable size");
        }
        let (sx, sy) = ((w * SCALE).round() as c_int, (h * SCALE).round() as c_int);
        let dev = |x: f64, y: f64| -> Option<[f64; 2]> {
            let (mut dx, mut dy) = (0 as c_int, 0 as c_int);
            // SAFETY: the page is loaded; two integers receive the answer.
            let ok = unsafe {
                self.b
                    .FPDF_PageToDevice(self.page, 0, 0, sx, sy, 0, x, y, &mut dx, &mut dy)
            };
            (ok != 0).then_some([f64::from(dx) / SCALE, f64::from(dy) / SCALE])
        };
        let (Some(o), Some(ex), Some(ey)) = (dev(0.0, 0.0), dev(1.0, 0.0), dev(0.0, 1.0)) else {
            return refused("the place of the page could not be read");
        };
        // The unit vectors are one point long on the page and `SCALE` device units: the device
        // units are scaled back to points by the division above.
        match Frame::from_probes(o, ex, ey) {
            Some(frame) => Ok(frame),
            None => refused("the page is drawn in a way the picture tools do not follow"),
        }
    }

    pub(crate) fn count(&self) -> usize {
        // SAFETY: the page is loaded.
        usize::try_from(unsafe { self.b.FPDFPage_CountObjects(self.page) }).unwrap_or(0)
    }

    pub(crate) fn object(&self, index: u32) -> Option<FPDF_PAGEOBJECT> {
        // SAFETY: the page is loaded; PDFium answers null for an index it does not have.
        let o = unsafe { self.b.FPDFPage_GetObject(self.page, index as c_int) };
        (!o.is_null()).then_some(o)
    }

    /// Puts the content of the page back together from its objects. Without it the document still
    /// holds the page as it was.
    pub(crate) fn regenerate(&self) -> Result<(), Failure> {
        // SAFETY: the page is loaded.
        if unsafe { self.b.FPDFPage_GenerateContent(self.page) } != 0 {
            Ok(())
        } else {
            refused("PDFium could not write the page again")
        }
    }
}

/// What the engine reads of a picture to describe it and to know it again.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Image {
    pub index: u32,
    pub matrix: [f32; 6],
    /// `[left, bottom, right, top]` in the page's own coordinates.
    pub bounds: [f32; 4],
    pub pixels: [u32; 2],
    pub format: ImageFormat,
    pub data_len: usize,
    /// SHA-256 of the stored data of the picture.
    pub data: [u8; 32],
    /// SHA-256 of the clip path as it is drawn (the numbers too).
    pub clip: [u8; 32],
    /// SHA-256 of what the clip path is made of (the kinds of its parts, not the numbers): it does
    /// not change when the picture and its clip are moved together.
    pub clip_shape: [u8; 32],
}

/// A running limit on what a listing reads.
#[derive(Default)]
pub(crate) struct Budget {
    bytes: usize,
}

impl Budget {
    fn spend(&mut self, bytes: usize) -> Result<(), Failure> {
        if bytes > MAX_ITEM_BYTES {
            return refused("a picture on the page is too big to be looked at");
        }
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_TOTAL_BYTES {
            return refused("the pictures of the page hold too much to be looked at");
        }
        Ok(())
    }
}

fn sha(parts: &[&[u8]]) -> [u8; 32] {
    let mut ctx = digest::Context::new(&digest::SHA256);
    for part in parts {
        ctx.update(&(part.len() as u64).to_le_bytes());
        ctx.update(part);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

impl RawPage<'_> {
    /// Reads picture `index` of the page. `None` when the page has no object there, or it is not a
    /// picture.
    pub(crate) fn image(&self, index: u32, budget: &mut Budget) -> Result<Option<Image>, Failure> {
        let b = self.b;
        let Some(object) = self.object(index) else {
            return Ok(None);
        };
        // SAFETY (the reads below): the object belongs to the loaded page.
        if unsafe { b.FPDFPageObj_GetType(object) } != OBJ_IMAGE {
            return Ok(None);
        }
        let mut m = FS_MATRIX {
            a: 0.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 0.0,
            f: 0.0,
        };
        if unsafe { b.FPDFPageObj_GetMatrix(object, &mut m) } == 0 {
            return refused("the place of a picture could not be read");
        }
        let (mut l, mut bo, mut r, mut t) = (0.0 as c_float, 0.0, 0.0, 0.0);
        if unsafe { b.FPDFPageObj_GetBounds(object, &mut l, &mut bo, &mut r, &mut t) } == 0 {
            return refused("the box of a picture could not be read");
        }
        let bounds = [l, bo, r, t];
        if bounds.iter().any(|v| !v.is_finite())
            || ![m.a, m.b, m.c, m.d, m.e, m.f].iter().all(|v| v.is_finite())
        {
            return refused("a picture has a place that is not a number");
        }
        let (mut w, mut h) = (0 as c_uint, 0 as c_uint);
        if unsafe { b.FPDFImageObj_GetImagePixelSize(object, &mut w, &mut h) } == 0 {
            return refused("the size of a picture could not be read");
        }
        let len = unsafe { b.FPDFImageObj_GetImageDataRaw(object, ptr::null_mut(), 0) } as usize;
        budget.spend(len)?;
        let mut data = vec![0u8; len];
        if len > 0 {
            let got = unsafe {
                b.FPDFImageObj_GetImageDataRaw(object, data.as_mut_ptr().cast(), len as c_ulong)
            } as usize;
            if got != len {
                return refused("a picture changed while it was read");
            }
        }
        let format = self.format_of(object);
        let (clip, clip_shape) = self.clip_of(object)?;
        Ok(Some(Image {
            index,
            matrix: [m.a, m.b, m.c, m.d, m.e, m.f],
            bounds,
            pixels: [w, h],
            format,
            data_len: len,
            data: sha(&[&data]),
            clip,
            clip_shape,
        }))
    }

    fn format_of(&self, object: FPDF_PAGEOBJECT) -> ImageFormat {
        // SAFETY: a read of the filters of an image object.
        let count = unsafe { self.b.FPDFImageObj_GetImageFilterCount(object) };
        let mut names = Vec::new();
        for i in 0..count.clamp(0, 8) {
            let len = unsafe {
                self.b
                    .FPDFImageObj_GetImageFilter(object, i, ptr::null_mut(), 0)
            } as usize;
            if len == 0 || len > 64 {
                names.push(String::new());
                continue;
            }
            let mut buffer = vec![0u8; len];
            let got = unsafe {
                self.b.FPDFImageObj_GetImageFilter(
                    object,
                    i,
                    buffer.as_mut_ptr().cast::<c_void>(),
                    len as c_ulong,
                )
            } as usize;
            buffer.truncate(got.min(len));
            while buffer.last() == Some(&0) {
                buffer.pop();
            }
            names.push(String::from_utf8_lossy(&buffer).into_owned());
        }
        if names.is_empty() {
            ImageFormat::Other
        } else if names.iter().any(|n| n == "DCTDecode") {
            ImageFormat::Jpeg
        } else if names.iter().any(|n| n == "FlateDecode") {
            ImageFormat::Flate
        } else {
            ImageFormat::Special
        }
    }

    /// Two digests of the clip path of a picture: with its numbers, and of its make only.
    fn clip_of(&self, object: FPDF_PAGEOBJECT) -> Result<([u8; 32], [u8; 32]), Failure> {
        let b = self.b;
        // SAFETY (the reads below): the object belongs to the loaded page; the clip path is owned by
        // the object.
        let clip = unsafe { b.FPDFPageObj_GetClipPath(object) };
        let mut full = digest::Context::new(&digest::SHA256);
        let mut shape = digest::Context::new(&digest::SHA256);
        if clip.is_null() {
            full.update(b"no clip");
            shape.update(b"no clip");
        } else {
            // PDFium answers -1 for an object that has no clip at all.
            let paths = unsafe { b.FPDFClipPath_CountPaths(clip) };
            let paths = usize::try_from(paths).unwrap_or(0);
            let mut total = 0usize;
            for p in 0..paths {
                let segments = unsafe { b.FPDFClipPath_CountPathSegments(clip, p as c_int) };
                let segments = usize::try_from(segments).map_err(|_| unreadable_clip())?;
                total = total.saturating_add(segments);
                if total > MAX_CLIP_SEGMENTS {
                    return refused("the clip of a picture is too complex to be looked at");
                }
                full.update(&(segments as u64).to_le_bytes());
                shape.update(&(segments as u64).to_le_bytes());
                for s in 0..segments {
                    let segment =
                        unsafe { b.FPDFClipPath_GetPathSegment(clip, p as c_int, s as c_int) };
                    if segment.is_null() {
                        return Err(unreadable_clip());
                    }
                    let (mut x, mut y) = (0.0 as c_float, 0.0 as c_float);
                    unsafe { b.FPDFPathSegment_GetPoint(segment, &mut x, &mut y) };
                    let kind = unsafe { b.FPDFPathSegment_GetType(segment) };
                    let close = unsafe { b.FPDFPathSegment_GetClose(segment) };
                    full.update(&x.to_bits().to_le_bytes());
                    full.update(&y.to_bits().to_le_bytes());
                    full.update(&kind.to_le_bytes());
                    full.update(&close.to_le_bytes());
                    shape.update(&kind.to_le_bytes());
                    shape.update(&close.to_le_bytes());
                }
            }
        }
        let finish = |ctx: digest::Context| {
            let mut out = [0u8; 32];
            out.copy_from_slice(ctx.finish().as_ref());
            out
        };
        Ok((finish(full), finish(shape)))
    }

    /// True when the object is marked as part of an optional content layer (`/OC`): such a picture
    /// can be hidden by the reader, and a new picture in its place would not be.
    pub(crate) fn in_layer(&self, object: FPDF_PAGEOBJECT) -> bool {
        // SAFETY (the reads below): the object belongs to the loaded page.
        let count = unsafe { self.b.FPDFPageObj_CountMarks(object) };
        for i in 0..count.clamp(0, 256) {
            let mark = unsafe { self.b.FPDFPageObj_GetMark(object, i as c_ulong) };
            if mark.is_null() {
                continue;
            }
            let mut need: c_ulong = 0;
            let ok = unsafe {
                self.b
                    .FPDFPageObjMark_GetName(mark, ptr::null_mut(), 0, &mut need)
            };
            if ok == 0 || need == 0 || need > 256 {
                continue;
            }
            let mut buffer = vec![0u16; (need as usize).div_ceil(2)];
            let mut got: c_ulong = 0;
            let ok = unsafe {
                self.b.FPDFPageObjMark_GetName(
                    mark,
                    buffer.as_mut_ptr(),
                    (buffer.len() * 2) as c_ulong,
                    &mut got,
                )
            };
            if ok == 0 {
                continue;
            }
            let name: Vec<u16> = buffer.iter().copied().take_while(|c| *c != 0).collect();
            if name == [u16::from(b'O'), u16::from(b'C')] {
                return true;
            }
        }
        false
    }

    /// The description of a picture for the window.
    pub(crate) fn info(&self, image: &Image, abilities: u8) -> ObjectInfo {
        ObjectInfo {
            index: image.index,
            kind: ObjectKind::Image,
            token: token_of(image),
            rect: self.frame.drawn_rect(image.bounds),
            pixels: image.pixels,
            format: image.format,
            abilities,
        }
    }
}

fn unreadable_clip() -> Failure {
    (
        ErrorCode::EditRefused,
        "the clip of a picture could not be read".to_string(),
    )
}

/// The number that tells a picture from every other (see the protocol): made from its place in the
/// list, its matrix, its size, how it is stored, its data and its clip.
pub(crate) fn token_of(image: &Image) -> u64 {
    let mut matrix = Vec::with_capacity(24);
    for v in image.matrix {
        matrix.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    let sum = sha(&[
        b"picture",
        &image.index.to_le_bytes(),
        &matrix,
        &image.pixels[0].to_le_bytes(),
        &image.pixels[1].to_le_bytes(),
        &[image.format as u8],
        &(image.data_len as u64).to_le_bytes(),
        &image.data,
        &image.clip,
    ]);
    u64::from_le_bytes([
        sum[0], sum[1], sum[2], sum[3], sum[4], sum[5], sum[6], sum[7],
    ])
}

/// Whether a box on the drawn page is one the protocol can carry: every number is finite and within
/// the limit of [`MAX_EDIT_COORDINATE`].
pub(crate) fn rect_fits(rect: [f32; 4]) -> bool {
    rect.iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_EDIT_COORDINATE)
}

/// The pictures of a page, in the order of the page.
pub(crate) fn list(
    document: &PdfDocument<'_>,
    page: u32,
    abilities: u8,
) -> Result<Vec<ObjectInfo>, Failure> {
    let raw = RawPage::load(document, page)?;
    let mut budget = Budget::default();
    let mut items = Vec::new();
    for i in 0..raw.count() {
        if let Some(image) = raw.image(i as u32, &mut budget)? {
            let info = raw.info(&image, abilities);
            // A picture drawn so far off the page that its box is not a number the window can be
            // told (or past the limit of the protocol) is left out: it cannot be seen, and a box
            // the window cannot read would stop the engine.
            if !rect_fits(info.rect) {
                continue;
            }
            if items.len() >= MAX_OBJECTS_LISTED {
                return refused(format!(
                    "the page holds more than {MAX_OBJECTS_LISTED} pictures, which is more than the picture tools list"
                ));
            }
            items.push(info);
        }
    }
    Ok(items)
}

/// The picture at `index` of the page, when it is the one with this token.
fn named(raw: &RawPage<'_>, index: u32, token: u64) -> Result<Image, Failure> {
    match raw.image(index, &mut Budget::default())? {
        Some(image) if token_of(&image) == token => Ok(image),
        _ => stale(),
    }
}

/// Checks that the picture at `index` is the one with this token, and gives it.
pub(crate) fn verify(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    token: u64,
) -> Result<Image, Failure> {
    let raw = RawPage::load(document, page)?;
    named(&raw, index, token)
}

/// What a replacement needs of the picture before anything is kept or changed: it is the one with
/// this token, it is not in a layer that can be switched off, and a picture of `pixels` fits in it.
pub(crate) fn prepare_replace(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    token: u64,
    pixels: [u32; 2],
) -> Result<Image, Failure> {
    let raw = RawPage::load(document, page)?;
    let before = named(&raw, index, token)?;
    let Some(old) = raw.object(index) else {
        return stale();
    };
    if raw.in_layer(old) {
        return refused(
            "the picture is part of a layer that can be switched off, and a new picture would not be",
        );
    }
    if fit(before.matrix, pixels).is_none() {
        return refused("the picture has no size to put the new one in");
    }
    Ok(before)
}

/// Writes the page of a copy again with one of its pictures marked as changed and nothing else
/// different, as a change does (PDFium rewrites the stream that holds a changed object), to see
/// whether the page comes out as it went in.
pub(crate) fn touch(document: &PdfDocument<'_>, page: u32, index: u32) -> Result<(), Failure> {
    let raw = RawPage::load(document, page)?;
    let Some(object) = raw.object(index) else {
        return refused("the picture is not on the page");
    };
    // SAFETY: the object belongs to the loaded page.
    if unsafe { raw.b.FPDFPageObj_GetType(object) } != OBJ_IMAGE {
        return refused("the picture is not on the page");
    }
    // The same call a move makes, with a transform that moves nothing: PDFium marks the object as
    // changed, and writes the content it belongs to again.
    raw.transform(object, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    raw.regenerate()
}

/// What to do to a picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Change {
    /// A shift in the page's own coordinates.
    Move([f64; 2]),
    /// The new box `[left, bottom, right, top]` in the page's own coordinates.
    Place([f64; 4]),
}

/// The transform (a, b, c, d, e, f) that a change makes to the page space, given the box the
/// picture has now (`[left, bottom, right, top]`).
fn transform_of(change: Change, bounds: [f32; 4]) -> Result<[f64; 6], Failure> {
    match change {
        Change::Move([dx, dy]) => {
            if !(dx.is_finite() && dy.is_finite() && dx.abs() <= MAX_PLACE && dy.abs() <= MAX_PLACE)
            {
                return refused("the picture cannot be moved that far");
            }
            Ok([1.0, 0.0, 0.0, 1.0, dx, dy])
        }
        Change::Place(p) => {
            let (l, bo, r, t) = (
                f64::from(bounds[0]),
                f64::from(bounds[1]),
                f64::from(bounds[2]),
                f64::from(bounds[3]),
            );
            let (wo, ho) = (r - l, t - bo);
            if !(wo > 1.0e-3 && ho > 1.0e-3) {
                return refused("the picture has no size to change");
            }
            let (wn, hn) = (p[2] - p[0], p[3] - p[1]);
            let (min, max) = (f64::from(MIN_OBJECT_SIDE), f64::from(MAX_OBJECT_SIDE));
            if !(wn >= min && wn <= max && hn >= min && hn <= max) {
                return refused(format!(
                    "a picture must be between {MIN_OBJECT_SIDE} and {MAX_OBJECT_SIDE} points on each side"
                ));
            }
            if p.iter().any(|v| !v.is_finite() || v.abs() > MAX_PLACE) {
                return refused("the picture cannot be put there");
            }
            let (sx, sy) = (wn / wo, hn / ho);
            Ok([sx, 0.0, 0.0, sy, p[0] - l * sx, p[1] - bo * sy])
        }
    }
}

impl RawPage<'_> {
    fn transform(&self, object: FPDF_PAGEOBJECT, t: [f64; 6]) {
        // SAFETY: the object belongs to the loaded page. The picture and its clip move together, so
        // that a picture that is cropped by a clip stays cropped by the same part of it.
        unsafe {
            self.b
                .FPDFPageObj_Transform(object, t[0], t[1], t[2], t[3], t[4], t[5]);
            self.b
                .FPDFPageObj_TransformClipPath(object, t[0], t[1], t[2], t[3], t[4], t[5]);
        }
    }

    fn set_matrix(&self, object: FPDF_PAGEOBJECT, m: [f32; 6]) -> bool {
        let matrix = FS_MATRIX {
            a: m[0],
            b: m[1],
            c: m[2],
            d: m[3],
            e: m[4],
            f: m[5],
        };
        // SAFETY: the object belongs to the loaded page.
        unsafe { self.b.FPDFPageObj_SetMatrix(object, &matrix) != 0 }
    }
}

/// Moves or resizes the picture at `index` (the one with this token) and writes the page again.
/// Returns what the picture was before, for the check and for taking the change back.
pub(crate) fn change(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    token: u64,
    change: Change,
) -> Result<Image, Failure> {
    let raw = RawPage::load(document, page)?;
    let before = named(&raw, index, token)?;
    let t = transform_of(change, before.bounds)?;
    let Some(object) = raw.object(index) else {
        return stale();
    };
    raw.transform(object, t);
    raw.regenerate()?;
    Ok(before)
}

/// Takes the picture at `index` (the one with this token) off the page and writes the page again.
pub(crate) fn delete(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    token: u64,
) -> Result<Image, Failure> {
    let raw = RawPage::load(document, page)?;
    let before = named(&raw, index, token)?;
    let Some(object) = raw.object(index) else {
        return stale();
    };
    // SAFETY: the object belongs to the loaded page; ownership passes to us when it is removed, and
    // it is destroyed once.
    unsafe {
        if raw.b.FPDFPage_RemoveObject(raw.page, object) == 0 {
            return refused("PDFium could not take the picture off the page");
        }
        raw.b.FPDFPageObj_Destroy(object);
    }
    raw.regenerate()?;
    Ok(before)
}

/// The matrix of a replacement: the new picture (a unit square, `pixels` big) fitted whole inside
/// the box of the old one, centred, with the proportions of the new picture. `old` is the matrix of
/// the old picture.
pub(crate) fn fit(old: [f32; 6], pixels: [u32; 2]) -> Option<[f32; 6]> {
    let [a, b, c, d, e, f] = old.map(f64::from);
    let width = a.hypot(b);
    let height = c.hypot(d);
    if !(width > 1.0e-6 && height > 1.0e-6 && pixels[0] > 0 && pixels[1] > 0) {
        return None;
    }
    // On the unit square of the old picture the new one takes (sx, sy) of it, so that it is as
    // wide, in points, as it is high times its own proportions.
    let k = f64::from(pixels[0]) / f64::from(pixels[1]) * height / width;
    let (sx, sy) = if k >= 1.0 { (1.0, 1.0 / k) } else { (k, 1.0) };
    let (x0, y0) = ((1.0 - sx) / 2.0, (1.0 - sy) / 2.0);
    let out = [
        a * sx,
        b * sx,
        c * sy,
        d * sy,
        a * x0 + c * y0 + e,
        b * x0 + d * y0 + f,
    ];
    out.iter()
        .all(|v| v.is_finite())
        .then(|| out.map(|v| v as f32))
}

/// A JPEG read from memory by PDFium.
struct Memory<'a>(&'a [u8]);

unsafe extern "C" fn read_block(
    param: *mut c_void,
    position: c_ulong,
    buffer: *mut u8,
    size: c_ulong,
) -> c_int {
    if param.is_null() || buffer.is_null() {
        return 0;
    }
    // SAFETY: `param` is the pointer to the `Memory` that `replace` made, which lives for the
    // whole of the call that PDFium reads in.
    let data = unsafe { (*param.cast::<Memory<'_>>()).0 };
    let (position, size) = (position as usize, size as usize);
    match position.checked_add(size) {
        Some(end) if end <= data.len() => {
            // SAFETY: PDFium hands a buffer of `size` bytes, and the range is inside the data.
            unsafe { ptr::copy_nonoverlapping(data.as_ptr().add(position), buffer, size) };
            1
        }
        _ => 0,
    }
}

/// Puts a JPEG in the place of the picture at `index` (the one with this token): a new picture
/// object with the JPEG, at the same place of the list, in the box of the old one (see [`fit`]);
/// the old object goes. The JPEG has passed `jpeg::check` and its size is `pixels`.
pub(crate) fn replace(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    token: u64,
    jpeg: &[u8],
    pixels: [u32; 2],
) -> Result<Image, Failure> {
    let raw = RawPage::load(document, page)?;
    let before = named(&raw, index, token)?;
    let Some(old) = raw.object(index) else {
        return stale();
    };
    if raw.in_layer(old) {
        return refused(
            "the picture is part of a layer that can be switched off, and a new picture would not be",
        );
    }
    let Some(matrix) = fit(before.matrix, pixels) else {
        return refused("the picture has no size to put the new one in");
    };
    let Some(handle) = crate::annots::raw_document(document) else {
        return refused("the document cannot be reached");
    };
    let b = raw.b;
    // SAFETY: the handle is the live document's.
    let object = unsafe { b.FPDFPageObj_NewImageObj(handle) };
    if object.is_null() {
        return refused("PDFium could not make a new picture");
    }
    let mut memory = Memory(jpeg);
    let mut access = FPDF_FILEACCESS {
        m_FileLen: jpeg.len() as c_ulong,
        m_GetBlock: Some(read_block),
        m_Param: ptr::addr_of_mut!(memory).cast(),
    };
    // SAFETY: `access` and `memory` live until the call returns, and PDFium keeps neither (the
    // inline load copies the bytes). No pages are named: the new object is not on any.
    let loaded =
        unsafe { b.FPDFImageObj_LoadJpegFileInline(ptr::null_mut(), 0, object, &mut access) };
    if loaded == 0 || !raw.set_matrix(object, matrix) {
        // SAFETY: the new object is not on a page, so it is ours to destroy.
        unsafe { b.FPDFPageObj_Destroy(object) };
        return refused("PDFium could not read the JPEG");
    }
    // The new object goes in front of the old one, and the old one (now one place later) goes. When
    // any step fails the page is as it was: the new object comes off again.
    // SAFETY: both objects belong to the loaded page after the insert; an object that is removed is
    // destroyed once.
    unsafe {
        if b.FPDFPage_InsertObjectAtIndex(raw.page, object, index as usize) == 0 {
            b.FPDFPageObj_Destroy(object);
            return refused("PDFium could not put the new picture on the page");
        }
        let Some(old) = raw.object(index + 1) else {
            b.FPDFPage_RemoveObject(raw.page, object);
            b.FPDFPageObj_Destroy(object);
            return refused("the old picture is not where it was");
        };
        if b.FPDFPage_RemoveObject(raw.page, old) == 0 {
            b.FPDFPage_RemoveObject(raw.page, object);
            b.FPDFPageObj_Destroy(object);
            return refused("PDFium could not take the old picture off the page");
        }
        b.FPDFPageObj_Destroy(old);
    }
    raw.regenerate()?;
    Ok(before)
}

/// Reads the picture at `index` of a page freshly loaded (no token needed): for the checks that
/// follow a change.
pub(crate) fn read(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
) -> Result<(Image, ObjectInfo), Failure> {
    let raw = RawPage::load(document, page)?;
    match raw.image(index, &mut Budget::default())? {
        Some(image) => {
            let info = raw.info(&image, object_ability::ALL);
            Ok((image, info))
        }
        None => refused("the picture is not on the page after the change"),
    }
}

/// The frame of a page, for the code that turns the boxes of the window into the page's own.
pub(crate) fn frame_of(document: &PdfDocument<'_>, page: u32) -> Result<Frame, Failure> {
    Ok(RawPage::load(document, page)?.frame)
}

/// SHA-256 of bytes, in the form [`Image::data`] has.
pub(crate) fn sha_of(bytes: &[u8]) -> [u8; 32] {
    sha(&[bytes])
}

/// The box (`[left, bottom, right, top]`, page's own coordinates) a picture with the box `bounds`
/// has after `change`.
pub(crate) fn expected_bounds(change: Change, bounds: [f32; 4]) -> Result<[f64; 4], Failure> {
    let t = transform_of(change, bounds)?;
    Ok([
        t[0] * f64::from(bounds[0]) + t[4],
        t[3] * f64::from(bounds[1]) + t[5],
        t[0] * f64::from(bounds[2]) + t[4],
        t[3] * f64::from(bounds[3]) + t[5],
    ])
}

/// What a test makes a change do besides what it was asked to (test builds only).
#[cfg(debug_assertions)]
pub(crate) fn spoil(document: &PdfDocument<'_>, page: u32, index: u32, kind: super::Spoil) {
    let Ok(raw) = RawPage::load(document, page) else {
        return;
    };
    let other = (0..raw.count() as u32).find(|i| *i != index);
    // SAFETY: the objects belong to the loaded page; a removed object is destroyed once.
    unsafe {
        match kind {
            super::Spoil::MoveTarget => {
                if let Some(o) = raw.object(index) {
                    raw.b.FPDFPageObj_Transform(o, 1.0, 0.0, 0.0, 1.0, 7.0, 0.0);
                }
            }
            super::Spoil::MoveOther => {
                if let Some(o) = other.and_then(|i| raw.object(i)) {
                    raw.b.FPDFPageObj_Transform(o, 1.0, 0.0, 0.0, 1.0, 5.0, 5.0);
                }
            }
            super::Spoil::DashOther => {
                let path = (0..raw.count() as u32)
                    .filter(|i| *i != index)
                    .filter_map(|i| raw.object(i))
                    .find(|o| raw.b.FPDFPageObj_GetType(*o) == 2);
                if let Some(o) = path {
                    let dashes: [c_float; 2] = [1.0, 40.0];
                    raw.b.FPDFPageObj_SetDashArray(o, dashes.as_ptr(), 2, 0.0);
                }
            }
            super::Spoil::BlendOther => {
                let path = (0..raw.count() as u32)
                    .filter(|i| *i != index)
                    .filter_map(|i| raw.object(i))
                    .find(|o| raw.b.FPDFPageObj_GetType(*o) == 2);
                if let Some(o) = path {
                    raw.b.FPDFPageObj_SetBlendMode(o, "Multiply");
                }
            }
            super::Spoil::DeleteOther => {
                if let Some(o) = other.and_then(|i| raw.object(i)) {
                    if raw.b.FPDFPage_RemoveObject(raw.page, o) != 0 {
                        raw.b.FPDFPageObj_Destroy(o);
                    }
                }
            }
        }
    }
    let _ = raw.regenerate();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(l: [[f64; 2]; 2], t: [f64; 2]) -> Frame {
        Frame { l, t }
    }

    #[test]
    fn a_frame_is_found_from_three_probes_in_each_of_the_eight_ways() {
        // An upright 600 by 800 page: x goes right, y goes up, so on the drawn page y is 800 - y.
        let f = Frame::from_probes([0.0, 800.0], [1.0, 800.0], [0.0, 799.0]).unwrap();
        assert_eq!(f, frame([[1.0, 0.0], [0.0, -1.0]], [0.0, 800.0]));
        assert_eq!(f.drawn(100.0, 700.0), [100.0, 100.0]);
        assert_eq!(f.page(100.0, 100.0), [100.0, 700.0]);
        // Turned a quarter: x of the page goes down the drawn page.
        let f = Frame::from_probes([0.0, 0.0], [0.0, 1.0], [1.0, 0.0]).unwrap();
        assert_eq!(f.drawn(5.0, 7.0), [7.0, 5.0]);
        assert_eq!(f.page(7.0, 5.0), [5.0, 7.0]);
        // A little off from the whole numbers is rounded; a lot is not a frame.
        assert!(Frame::from_probes([0.0, 800.0], [1.003, 800.0], [0.0, 799.0]).is_some());
        assert!(Frame::from_probes([0.0, 800.0], [1.5, 800.0], [0.0, 799.0]).is_none());
        // Two columns that are the same line is not one either.
        assert!(Frame::from_probes([0.0, 0.0], [1.0, 0.0], [1.0, 0.0]).is_none());
        // Nor is a scale.
        assert!(Frame::from_probes([0.0, 0.0], [2.0, 0.0], [0.0, 2.0]).is_none());
    }

    #[test]
    fn a_frame_that_is_a_turn_and_not_a_mirror_turns_back_the_same_way() {
        // A page turned a quarter and not mirrored: x goes to y, y to minus x. The inverse is the
        // transpose, not the matrix itself (the eight ways are not all their own inverses).
        let f = frame([[0.0, 1.0], [-1.0, 0.0]], [10.0, 20.0]);
        assert_eq!(f.drawn(3.0, 5.0), [15.0, 17.0]);
        assert_eq!(f.page(15.0, 17.0), [3.0, 5.0]);
        assert_eq!(f.page_vector(2.0, 4.0), [-4.0, 2.0]);
        assert_eq!(f.drawn_rect([0.0, 0.0, 4.0, 2.0]), [10.0, 16.0, 12.0, 20.0]);
        assert_eq!(f.page_rect([10.0, 16.0, 12.0, 20.0]), [0.0, 0.0, 4.0, 2.0]);
        // A shear is not a frame, though its determinant is one.
        assert!(Frame::from_probes([0.0, 0.0], [2.0, 1.0], [1.0, 1.0]).is_none());
    }

    #[test]
    fn the_boxes_of_the_page_and_of_the_window_map_to_each_other() {
        let f = frame([[1.0, 0.0], [0.0, -1.0]], [0.0, 800.0]);
        let drawn = f.drawn_rect([100.0, 600.0, 300.0, 700.0]);
        assert_eq!(drawn, [100.0, 100.0, 300.0, 200.0]);
        assert_eq!(f.page_rect(drawn), [100.0, 600.0, 300.0, 700.0]);
        // A vector goes through the linear part only.
        assert_eq!(f.page_vector(10.0, 20.0), [10.0, -20.0]);
    }

    #[test]
    fn a_move_and_a_resize_are_shifts_and_scales_of_the_page() {
        assert_eq!(
            transform_of(Change::Move([5.0, -3.0]), [0.0; 4]).unwrap(),
            [1.0, 0.0, 0.0, 1.0, 5.0, -3.0]
        );
        // Twice as wide, half as high, with the new left and bottom at 20 and 30: the old box
        // (100, 200, 200, 300) lands on (20, 30, 220, 80).
        let t = transform_of(
            Change::Place([20.0, 30.0, 220.0, 80.0]),
            [100.0, 200.0, 200.0, 300.0],
        )
        .unwrap();
        assert_eq!(t, [2.0, 0.0, 0.0, 0.5, -180.0, -70.0]);
        assert_eq!(t[0] * 100.0 + t[4], 20.0);
        assert_eq!(t[3] * 200.0 + t[5], 30.0);
        assert_eq!(t[0] * 200.0 + t[4], 220.0);
        assert_eq!(t[3] * 300.0 + t[5], 80.0);
    }

    #[test]
    fn sides_and_places_outside_the_limits_are_refused() {
        let old = [0.0, 0.0, 100.0, 100.0];
        for p in [
            [0.0, 0.0, 0.5, 100.0],
            [0.0, 0.0, 100.0, 0.5],
            [0.0, 0.0, 14_401.0, 100.0],
            [0.0, 0.0, 100.0, 14_401.0],
            [0.0, 0.0, f64::NAN, 100.0],
            [100.0, 0.0, 0.0, 100.0],
        ] {
            assert!(transform_of(Change::Place(p), old).is_err(), "{p:?}");
        }
        assert!(transform_of(Change::Place([0.0, 0.0, 1.0, 1.0]), old).is_ok());
        assert!(transform_of(Change::Place([0.0, 0.0, 14_400.0, 14_400.0]), old).is_ok());
        assert!(transform_of(Change::Move([2.0e6, 0.0]), old).is_err());
        assert!(transform_of(Change::Move([f64::NAN, 0.0]), old).is_err());
        // A picture with no size has nothing to scale.
        assert!(transform_of(Change::Place([0.0, 0.0, 10.0, 10.0]), [5.0, 5.0, 5.0, 9.0]).is_err());
    }

    #[test]
    fn a_box_the_protocol_can_carry_is_finite_and_within_the_limit() {
        assert!(rect_fits([0.0, 0.0, 612.0, 792.0]));
        assert!(rect_fits([-1.0e6, -1.0e6, 1.0e6, 1.0e6]));
        assert!(!rect_fits([0.0, 0.0, 1_000_000.1, 10.0]));
        assert!(!rect_fits([-1_000_000.1, 0.0, 10.0, 10.0]));
        assert!(!rect_fits([0.0, -1_000_001.0, 10.0, 10.0]));
        assert!(!rect_fits([0.0, 0.0, 10.0, 2.0e6]));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for at in 0..4 {
                let mut r = [0.0, 0.0, 10.0, 10.0];
                r[at] = bad;
                assert!(!rect_fits(r), "{bad} at {at}");
            }
        }
    }

    #[test]
    fn a_replacement_fits_whole_inside_the_old_box_and_is_centred() {
        // An old picture 200 wide and 100 high at (50, 60), upright: matrix [200 0 0 100 50 60].
        let old = [200.0, 0.0, 0.0, 100.0, 50.0, 60.0];
        // A wide new picture (4:1) is as wide as the box and a half as high: 200 by 50.
        let m = fit(old, [400, 100]).unwrap();
        assert_eq!(m, [200.0, 0.0, 0.0, 50.0, 50.0, 85.0]);
        // A tall one (1:2) is as high as the box: 50 by 100, centred across.
        let m = fit(old, [100, 200]).unwrap();
        assert_eq!(m, [50.0, 0.0, 0.0, 100.0, 125.0, 60.0]);
        // The same proportions as the box: the box.
        assert_eq!(fit(old, [20, 10]).unwrap(), old);
        // A picture drawn upside down (a negative d): the new one is as well.
        let flipped = [200.0, 0.0, 0.0, -100.0, 50.0, 160.0];
        let m = fit(flipped, [400, 100]).unwrap();
        assert_eq!(m, [200.0, 0.0, 0.0, -50.0, 50.0, 135.0]);
        // A picture turned a quarter, 100 wide on the page and 200 high.
        let turned = [0.0, 100.0, -200.0, 0.0, 300.0, 50.0];
        let m = fit(turned, [400, 100]).unwrap();
        let (w, h) = (
            f64::from(m[0]).hypot(f64::from(m[1])),
            f64::from(m[2]).hypot(f64::from(m[3])),
        );
        assert!((w / h - 4.0).abs() < 1e-4, "{w} by {h}");
        assert!(w <= 100.0 + 1e-3 && h <= 200.0 + 1e-3);
    }

    #[test]
    fn a_replacement_in_a_box_with_no_size_has_no_matrix() {
        assert!(fit([0.0, 0.0, 0.0, 0.0, 1.0, 1.0], [10, 10]).is_none());
        assert!(fit([10.0, 0.0, 0.0, 10.0, 1.0, 1.0], [0, 10]).is_none());
        assert!(fit([f32::NAN, 0.0, 0.0, 10.0, 1.0, 1.0], [10, 10]).is_none());
    }

    #[test]
    fn the_token_depends_on_every_part_of_what_it_names() {
        let base = Image {
            index: 3,
            matrix: [100.0, 0.0, 0.0, 50.0, 10.0, 20.0],
            bounds: [10.0, 20.0, 110.0, 70.0],
            pixels: [64, 32],
            format: ImageFormat::Jpeg,
            data_len: 900,
            data: [7; 32],
            clip: [1; 32],
            clip_shape: [2; 32],
        };
        let t = token_of(&base);
        assert_eq!(t, token_of(&base.clone()));
        let mut variants: Vec<Image> = Vec::new();
        let mut v = base.clone();
        v.index = 4;
        variants.push(v);
        for part in 0..6 {
            let mut v = base.clone();
            v.matrix[part] += 0.5;
            variants.push(v);
        }
        let mut v = base.clone();
        v.pixels[0] = 65;
        variants.push(v);
        let mut v = base.clone();
        v.pixels[1] = 33;
        variants.push(v);
        let mut v = base.clone();
        v.format = ImageFormat::Flate;
        variants.push(v);
        let mut v = base.clone();
        v.data_len = 901;
        variants.push(v);
        let mut v = base.clone();
        v.data[31] ^= 1;
        variants.push(v);
        let mut v = base.clone();
        v.clip[0] ^= 1;
        variants.push(v);
        for (i, v) in variants.iter().enumerate() {
            assert_ne!(token_of(v), t, "variant {i} has the same token");
        }
        // The clip's make is not in the token: only the numbers of the clip are.
        let mut v = base.clone();
        v.clip_shape[0] ^= 1;
        assert_eq!(token_of(&v), t);
    }
}
