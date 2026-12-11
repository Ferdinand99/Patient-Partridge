//! The region check: given the rectangles that were redacted, find out whether anything can still
//! be seen inside them, or be seen again. The contract with the redaction engine: once the box is
//! taken away, neither renderer draws anything inside the region, no text that Poppler extracts lies
//! in it, every sample of an image under it has the fill colour (and an image may stay under it only
//! like a page background), and no annotation over it has text that a viewer shows. First the
//! tool's own reading of the file is held against qpdf's and Poppler's ([`crate::authority`]). Then
//! there are five checks, and a region must pass all.
//!
//! 1. The render. The page as it is is drawn by Poppler (`pdftoppm`) at [`RENDER_DPI`]. Every
//!    device pixel whose whole square lies inside the region, less a margin of [`RENDER_MARGIN`]
//!    pixels at the edge (anti-aliasing), must have the fill colour of the region, or, if the spec
//!    names none, the middle colour of the region: the box is there.
//! 2. The images. The images drawn over the region (page content, forms, every state of every
//!    annotation appearance, the icons of widgets, soft mask groups, Type 3 glyphs), also when they
//!    are turned, are decoded with their soft mask and stencil mask, and every sample whose square
//!    overlaps the region less the edge that the x-ray render leaves out ([`XRAY_MARGIN`]) must have
//!    the fill colour of the region (within a tolerance for a lossy codec); the masks must be one
//!    value. A sample under the region that cannot be compared (no fill named, a colour space that
//!    is not `DeviceGray` or `DeviceRGB`, a block of a JPEG that the edge cuts) is a problem: the
//!    image is not covered. A placement is like a page background when its square holds the region,
//!    no clip cuts into the region, no soft mask is set and no sample differs; the x-ray copy leaves
//!    out only such placements, and draws every other image as ink over its square.
//! 3. The walk ([`crate::walk`]): where the images are, which paint carries nothing about a region
//!    (the x-ray copy leaves it out), which shadings can reach one, which annotations a viewer draws
//!    from their own entries, which forms are drawn where, and what is outside the strict profile
//!    ([`crate::profile`]).
//! 4. The x-ray render: the x-ray copy ([`crate::xray`]) drawn by Poppler and by PDFium (a helper
//!    program). A pixel inside the region, less [`XRAY_MARGIN`], that is not white in either is a
//!    leak. Poppler is the judge and PDFium a veto: a render that fails, from either, is a problem,
//!    and a clean PDFium render never stands in for a Poppler render that is missing.
//! 5. The text positions: Poppler (`pdftotext -bbox`) reads the region pages of the x-ray copy and
//!    of the file as it is, and a word whose box overlaps a region, less [`XRAY_MARGIN`], is a
//!    leak, ink or not. A word of the file that the x-ray copy does not have at the same place,
//!    positions that cannot be read, and a page that shows more than [`MAX_PAGE_GLYPHS`] glyphs
//!    with an advance under 3 points are problems.
//!
//! An annotation that is not a widget, lies over a region and has text that a viewer shows on a
//! hover or a click (`/Contents`, `/RC`, `/T`, `/Subj`, a pop-up) is a leak, whatever its
//! appearance draws.
//!
//! Where the check cannot be done (a codec that is not decoded, a mask that cannot be read, a
//! region too small to leave a pixel after the margin, a render that fails, content that the walk
//! or the x-ray copy does not fully understand, a walk that needs more steps or time than its
//! budget) it is a problem.
//!
//! A JPEG changes the pixels near the edge of what was blanked. A block of samples that the edge of
//! the region cuts (8 x 8 samples, 16 x 16 with subsampled colour) has the ringing of the codec all
//! over it, and the colour of its samples spreads into the samples next to it. A sample is compared
//! only when every block that its colour comes from lies wholly inside the region; the samples
//! under the region in the other blocks are not covered, so such a region is "could not check". The
//! compared samples may differ from one value by what the quantisation of a flat block allows, from
//! the tables that the components of the image use (see [`JPEG_TOLERANCE_CAP`]). The blocks are in
//! the grid of the image, so a turned image is looked at the same way as one that is not.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::Path;

use crate::carve;
use crate::content::apply;
use crate::layers::Ctx;
use crate::pdfobj::{Doc, Entry, Obj};
use crate::profile::exact_numbers;
use crate::tools;
use crate::walk::{
    bounds, invert, matrix_of, overlaps, union, Budget, Marks, Placement, Source, Target, Walker, M,
};
use crate::xray;
use crate::{Hit, Layer, Region, Report, Result, Subject, RENDER_DPI, RENDER_MARGIN, XRAY_MARGIN};

/// The most device pixels one render may have.
const MAX_RENDER_PIXELS: usize = 80_000_000;
/// The most samples of one image that the check keeps track of.
const MAX_IMAGE_SAMPLES: usize = 40_000_000;

/// The decoded content of a page (its streams, one after the other), or why it cannot be read.
pub(crate) fn contents(doc: &Doc, page: &Entry) -> std::result::Result<Vec<u8>, String> {
    let Some(c) = page.value.get("Contents") else {
        return Err("the page has no content".to_owned());
    };
    let mut data = Vec::new();
    let mut why: Option<String> = None;
    let mut add = |o: &Obj| match o {
        Obj::Ref(n) => match doc.latest(*n).and_then(|e| doc.stream_data(e)) {
            Some(d) => {
                if let Some(p) = &d.problem {
                    why.get_or_insert(format!("content stream {n}: {p}"));
                }
                if let Some(s) = &d.stopped_at {
                    why.get_or_insert(format!(
                        "content stream {n} has the filter {s}, which is not decoded"
                    ));
                }
                data.extend_from_slice(&d.data);
                data.push(b'\n');
            }
            None => {
                why.get_or_insert(format!(
                    "the page names object {n} as its content, and the check cannot read that object as a stream"
                ));
            }
        },
        Obj::Null => {}
        _ => {
            why.get_or_insert("the page has a /Contents entry that is not a stream".to_owned());
        }
    };
    match c {
        Obj::Array(a) => a.iter().for_each(&mut add),
        Obj::Ref(n) => match doc.latest(*n).map(|e| &e.value) {
            Some(Obj::Array(a)) => a.iter().for_each(&mut add),
            _ => add(c),
        },
        other => add(other),
    }
    match why {
        Some(w) => Err(w),
        None => Ok(data),
    }
}

// ---------------------------------------------------------------------------------------------
// Decoding images.

/// What a JPEG says about the error that it makes in a flat block, and the blocks it works in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Lossy {
    /// How far a flat block may be from its value in one component after decoding.
    tolerance: u8,
    /// The size of a block of samples that the codec codes together, and how many samples the
    /// colour of a block spreads into its neighbours.
    mcu: (usize, usize),
    spread: (usize, usize),
}

/// A decoded image: 8-bit samples, `ncomp` per pixel, rows without padding.
struct Pixels {
    w: usize,
    h: usize,
    ncomp: usize,
    data: Vec<u8>,
    lossy: Option<Lossy>,
}

/// The most that the check lets a JPEG be off in a flat block, in levels of 255. A flat block is
/// off by at most half a quantisation step of its DC coefficient divided by 8, widened for the
/// colour conversion and the rounding (see [`jpeg_lossy`]). 12 stands for a DC step of 57, about
/// quality 15 of libjpeg: a scan coarser than that is too coarse for any check to separate what
/// was there from what the codec made of it. Faint text, 8 levels below white, in a scan of
/// quality 10 decodes to within 16 levels, so a cap of 16 let it pass. The JPEG images of the
/// corpus that the tests draw on (1962 of them) need at most 5, so the cap leaves them alone. A
/// JPEG that needs more is "could not check".
const JPEG_TOLERANCE_CAP: u8 = 12;

/// The tolerance and the blocks of a JPEG, from the first value of the quantisation tables that
/// its components use and the largest sampling factors in the markers of the file. A table that no
/// component uses says nothing about the image and is not read. The error is from the file under
/// test, so it is capped at [`JPEG_TOLERANCE_CAP`]: a JPEG that would need more is refused, with
/// the reason.
fn jpeg_lossy(data: &[u8]) -> std::result::Result<Lossy, String> {
    if data.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err("it does not start like a JPEG".to_owned());
    }
    let unreadable = || {
        "its marker segments cannot be read, so its quantisation tables are not known".to_owned()
    };
    let mut i = 2;
    // The first (DC) entry of each table, by table number; a table that is defined twice counts
    // with the larger one.
    let mut steps: [Option<u16>; 4] = [None; 4];
    let (mut hmax, mut vmax) = (1usize, 1usize);
    // The tables that the components select.
    let mut used: Vec<usize> = Vec::new();
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = data[i + 1];
        if m == 0xFF {
            i += 1;
            continue;
        }
        // Markers without a segment, and the bytes of the entropy coded data that look like one.
        if m == 0x00 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
            i += 2;
            continue;
        }
        if m == 0xD9 {
            break;
        }
        let len = usize::from(data[i + 2]) << 8 | usize::from(data[i + 3]);
        if len < 2 {
            return Err(unreadable());
        }
        let seg = data.get(i + 4..i + 2 + len).ok_or_else(unreadable)?;
        match m {
            0xDB => {
                let mut p = 0;
                while p < seg.len() {
                    let wide = seg[p] >> 4 != 0;
                    let id = usize::from(seg[p] & 15);
                    p += 1;
                    let size = if wide { 2 } else { 1 };
                    if p + 64 * size > seg.len() || id > 3 {
                        return Err(unreadable());
                    }
                    let first = if wide {
                        u16::from(seg[p]) << 8 | u16::from(seg[p + 1])
                    } else {
                        u16::from(seg[p])
                    };
                    steps[id] = Some(steps[id].map_or(first, |s| s.max(first)));
                    p += 64 * size;
                }
            }
            0xC0..=0xC2 => {
                let n = usize::from(*seg.get(5).ok_or_else(unreadable)?);
                for c in 0..n {
                    let hv = *seg.get(6 + c * 3 + 1).ok_or_else(unreadable)?;
                    let table = usize::from(*seg.get(6 + c * 3 + 2).ok_or_else(unreadable)?);
                    hmax = hmax.max(usize::from(hv >> 4));
                    vmax = vmax.max(usize::from(hv & 15));
                    if !used.contains(&table) {
                        used.push(table);
                    }
                }
            }
            _ => {}
        }
        i += 2 + len;
    }
    if used.is_empty() {
        return Err("it has no frame header, so its quantisation tables are not known".to_owned());
    }
    let mut step = 0u16;
    for t in used {
        match steps.get(t).copied().flatten() {
            Some(s) => step = step.max(s),
            None => {
                return Err(format!(
                    "a component uses the quantisation table {t}, which it does not define"
                ))
            }
        }
    }
    // A flat block has one coefficient, the DC value; quantising it is off by half a step, and the
    // pixel value is one eighth of the coefficient. The colour conversion adds the error of the
    // colour components to the one of the luma (a factor of 1.8 at most), and 2 more levels are
    // rounding.
    let tolerance = (f64::from(step) / 16.0 * 2.8 + 2.0).ceil();
    if tolerance > f64::from(JPEG_TOLERANCE_CAP) {
        return Err(format!(
            "its quantisation tables are so coarse that a flat block may be off by {tolerance} levels, more than the {JPEG_TOLERANCE_CAP} that can be told from content"
        ));
    }
    let (hmax, vmax) = (hmax.clamp(1, 4), vmax.clamp(1, 4));
    Ok(Lossy {
        tolerance: tolerance as u8,
        mcu: (8 * hmax, 8 * vmax),
        spread: (
            if hmax > 1 { hmax } else { 0 },
            if vmax > 1 { vmax } else { 0 },
        ),
    })
}

fn components(doc: &Doc, cs: &Obj) -> std::result::Result<usize, String> {
    match doc.resolve(cs) {
        Obj::Name(n) => match n.as_str() {
            "DeviceGray" | "G" | "CalGray" => Ok(1),
            "DeviceRGB" | "RGB" | "CalRGB" => Ok(3),
            "DeviceCMYK" | "CMYK" => Ok(4),
            other => Err(format!("colour space {other}")),
        },
        Obj::Array(a) => match a.first().map(|x| doc.resolve(x)) {
            Some(Obj::Name(n)) => match n.as_str() {
                "Indexed" | "I" | "Separation" => Ok(1),
                "CalGray" => Ok(1),
                "CalRGB" | "Lab" => Ok(3),
                "ICCBased" => a
                    .get(1)
                    .map(|s| doc.resolve(s))
                    .and_then(|s| doc.dget(s, "N").int())
                    .map(|n| n as usize)
                    .ok_or_else(|| "an ICC profile without /N".to_owned()),
                "DeviceN" => a
                    .get(1)
                    .and_then(|x| doc.resolve(x).array())
                    .map(<[Obj]>::len)
                    .ok_or_else(|| "a DeviceN colour space without names".to_owned()),
                other => Err(format!("colour space {other}")),
            },
            _ => Err("a colour space that cannot be read".to_owned()),
        },
        _ => Err("an image without a colour space".to_owned()),
    }
}

fn unpack(
    raw: &[u8],
    w: usize,
    h: usize,
    ncomp: usize,
    bits: usize,
) -> std::result::Result<Vec<u8>, String> {
    if ![1usize, 2, 4, 8, 16].contains(&bits) {
        return Err(format!("{bits} bits per component"));
    }
    let row = (w * ncomp * bits).div_ceil(8);
    if row == 0 || raw.len() < row * h {
        return Err(format!(
            "the image data is shorter than the image ({} of {} bytes)",
            raw.len(),
            row * h
        ));
    }
    let mut out = Vec::with_capacity(w * h * ncomp);
    for y in 0..h {
        let line = &raw[y * row..(y + 1) * row];
        for i in 0..w * ncomp {
            let v = match bits {
                8 => line[i],
                // A sample of 16 bits is compared at its full depth: it is a value of 8 bits only
                // when its low byte repeats its high byte (v * 257). Any other sample has no value
                // of 8 bits that it equals, so the image cannot be compared with a colour.
                16 if line[i * 2] == line[i * 2 + 1] => line[i * 2],
                16 => {
                    return Err(
                        "samples of 16 bits that are not a value of 8 bits (the low byte is not the high byte), which cannot be compared at their full depth"
                            .to_owned(),
                    )
                }
                b => {
                    let per = 8 / b;
                    let byte = line[i / per];
                    let shift = 8 - b * (i % per + 1);
                    let max = (1u16 << b) - 1;
                    ((u16::from(byte >> shift) & max) * 255 / max) as u8
                }
            };
            out.push(v);
        }
    }
    Ok(out)
}

fn decode_image(
    doc: &Doc,
    dict: &Obj,
    decoded: &carve::Decoded,
) -> std::result::Result<Pixels, String> {
    let w = doc
        .dget(dict, "Width")
        .int()
        .or_else(|| doc.dget(dict, "W").int())
        .ok_or("an image without /Width")?;
    let h = doc
        .dget(dict, "Height")
        .int()
        .or_else(|| doc.dget(dict, "H").int())
        .ok_or("an image without /Height")?;
    if w <= 0 || h <= 0 || w > 100_000 || h > 100_000 || w * h > 100_000_000 {
        return Err(format!("an image of {w} x {h} pixels"));
    }
    let (w, h) = (w as usize, h as usize);
    if let Some(stop) = &decoded.stopped_at {
        return match stop.as_str() {
            "DCTDecode" | "DCT" => {
                // The header first, and the decode held to the size the image says it has (at
                // most four components), so that a small JPEG that declares a huge image is
                // refused before it is decoded.
                let mut dec = jpeg_decoder::Decoder::new(decoded.data.as_slice());
                dec.read_info().map_err(|e| format!("the JPEG data: {e}"))?;
                let info = dec.info().ok_or("a JPEG without a header")?;
                if usize::from(info.width) != w || usize::from(info.height) != h {
                    return Err("the JPEG size differs from the image size".to_owned());
                }
                dec.set_max_decoding_buffer_size(w.saturating_mul(h).saturating_mul(4));
                let px = dec.decode().map_err(|e| format!("the JPEG data: {e}"))?;
                let (ncomp, data) =
                    match info.pixel_format {
                        jpeg_decoder::PixelFormat::L8 => (1, px),
                        jpeg_decoder::PixelFormat::L16 => return Err(
                            "a JPEG of 16 bits per sample, which is not compared at its full depth"
                                .to_owned(),
                        ),
                        jpeg_decoder::PixelFormat::RGB24 => (3, px),
                        jpeg_decoder::PixelFormat::CMYK32 => (4, px),
                    };
                if data.len() < w * h * ncomp {
                    return Err("the JPEG data is shorter than the image".to_owned());
                }
                // A JPEG whose tables cannot be read, or whose tables are too coarse, cannot be
                // judged: it is refused, with the reason.
                let lossy = jpeg_lossy(&decoded.data)?;
                Ok(Pixels {
                    w,
                    h,
                    ncomp,
                    data,
                    lossy: Some(lossy),
                })
            }
            other => Err(format!("the filter {other} is not decoded")),
        };
    }
    if let Some(p) = &decoded.problem {
        return Err(p.clone());
    }
    let is_mask = matches!(doc.dget(dict, "ImageMask"), Obj::Bool(true))
        || matches!(doc.dget(dict, "IM"), Obj::Bool(true));
    let (ncomp, bits) = if is_mask {
        (1, 1)
    } else {
        let cs = dict.get("ColorSpace").or_else(|| dict.get("CS"));
        let ncomp = components(doc, cs.unwrap_or(&Obj::Null))?;
        let bits = doc
            .dget(dict, "BitsPerComponent")
            .int()
            .or_else(|| doc.dget(dict, "BPC").int())
            .unwrap_or(8) as usize;
        (ncomp, bits)
    };
    Ok(Pixels {
        w,
        h,
        ncomp,
        data: unpack(&decoded.data, w, h, ncomp, bits)?,
        lossy: None,
    })
}

/// The soft mask or the stencil mask of an image, decoded like an image. `None` when there is
/// none (or a colour key, which is a function of the samples that are checked anyway).
fn decode_mask(doc: &Doc, dict: &Obj, key: &str) -> Option<std::result::Result<Pixels, String>> {
    let v = dict.get(key)?;
    match doc.resolve(v) {
        Obj::Array(_) => return None,
        Obj::Null => return Some(Err(format!("its /{key} points to nothing"))),
        _ => {}
    }
    let Obj::Ref(n) = v else {
        return Some(Err(format!("its /{key} is not a stream")));
    };
    let Some(e) = doc.latest(*n) else {
        return Some(Err(format!("its /{key} points to nothing")));
    };
    let Some(d) = doc.stream_data(e) else {
        return Some(Err(format!("its /{key} is not a stream")));
    };
    Some(decode_image(doc, &e.value, &d).map_err(|why| format!("its /{key} ({why})")))
}

// ---------------------------------------------------------------------------------------------
// The image check.

/// The samples of a lossy image that were compared: the blocks that lie wholly inside the region.
/// The render check leaves out the rest of the image, where the codec has changed the pixels near
/// the edge of what was blanked.
struct Checked {
    /// Nothing of the image was compared (it could not be decoded): the render check leaves out
    /// all of it, and the problem that was reported says so.
    none: bool,
    /// The window of the image that the region can touch.
    col0: usize,
    row0: usize,
    cols: usize,
    rows: usize,
    bits: Vec<bool>,
}

impl Checked {
    /// Whether the sample was compared. A sample outside the window is under no pixel of the
    /// region, so it is not left out.
    fn has(&self, col: usize, row: usize) -> bool {
        if self.none {
            return false;
        }
        if col < self.col0 || row < self.row0 {
            return true;
        }
        let (c, r) = (col - self.col0, row - self.row0);
        c >= self.cols || r >= self.rows || self.bits[r * self.cols + c]
    }
}

/// A lossy image under a region, for the render check: where it is, which of its samples were
/// compared, and how far a rendered pixel of it may be from the others.
struct Zone {
    ctm: M,
    w: usize,
    h: usize,
    checked: Checked,
    tolerance: u8,
}

/// The result of looking at one set of samples under a region.
struct Scan {
    covered: usize,
    /// Samples under the region that could not be compared: the samples of a lossy image in a
    /// block that the edge of the region cuts.
    uncovered: usize,
    /// The image is drawn with a matrix that collapses it, so where its samples are is not known.
    degenerate: bool,
    differing: usize,
    /// The region is over more samples than the check keeps track of.
    too_large: bool,
    /// For a lossy image: the part that was looked at.
    checked: Option<Checked>,
}

/// The middle value of each component of the samples.
fn median(samples: &[&[u8]], ncomp: usize) -> Vec<u8> {
    (0..ncomp)
        .map(|c| {
            let mut v: Vec<u8> = samples.iter().map(|s| s[c]).collect();
            let mid = v.len() / 2;
            *v.select_nth_unstable(mid).1
        })
        .collect()
}

/// Whether the square of a sample, drawn on the page as the parallelogram `quad`, overlaps the
/// rectangle `r` with positive area (separating axes: the two of the rectangle and the two of the
/// parallelogram).
fn quad_overlaps(quad: &[(f64, f64); 4], r: &[f64; 4]) -> bool {
    let eps = 1e-6;
    let b = bounds(quad);
    if b[2] <= r[0] + eps || b[0] >= r[2] - eps || b[3] <= r[1] + eps || b[1] >= r[3] - eps {
        return false;
    }
    let corners = [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])];
    for i in 0..2 {
        let (a, c) = (quad[0], quad[if i == 0 { 1 } else { 2 }]);
        let (nx, ny) = (-(c.1 - a.1), c.0 - a.0);
        let len = nx.hypot(ny);
        if len < 1e-12 {
            continue;
        }
        let proj = |p: &(f64, f64)| (p.0 * nx + p.1 * ny) / len;
        let (qlo, qhi) = quad
            .iter()
            .map(proj)
            .fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(v), h.max(v)));
        let (rlo, rhi) = corners
            .iter()
            .map(proj)
            .fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(v), h.max(v)));
        if qhi <= rlo + eps || qlo >= rhi - eps {
            return false;
        }
    }
    true
}

/// The samples of `px` (drawn with `ctm`, which may turn it) whose square overlaps `rect` less the
/// edge that the x-ray render leaves out ([`XRAY_MARGIN`] device pixels at [`RENDER_DPI`], so a
/// sample that the region covers only at its very edge is left out), and how many of them differ
/// from the others by more than `tolerance`: from `expected` (the fill colour of the region, as
/// samples of the image), or, for a mask, from the middle value of all of them. A JPEG is compared
/// only where a whole block, with
/// the samples that take colour from it, lies under the region; the samples under the region in a
/// block that its edge cuts are counted as not covered.
fn scan(px: &Pixels, ctm: &M, rect: [f64; 4], tolerance: u8, expected: Option<&[u8]>) -> Scan {
    let [rx0, ry0, rx1, ry1] = rect;
    let mut out = Scan {
        covered: 0,
        uncovered: 0,
        degenerate: false,
        differing: 0,
        too_large: false,
        checked: None,
    };
    let Some(inv) = invert(ctm) else {
        out.degenerate = true;
        return out;
    };
    let edge = XRAY_MARGIN as f64 * 72.0 / f64::from(RENDER_DPI);
    let inner = [rx0 + edge, ry0 + edge, rx1 - edge, ry1 - edge];
    let uv: Vec<(f64, f64)> = [(rx0, ry0), (rx1, ry0), (rx0, ry1), (rx1, ry1)]
        .iter()
        .map(|(x, y)| apply(&inv, *x, *y))
        .collect();
    let [u0, v0, u1, v1] = bounds(&uv);
    let (w, h) = (px.w as f64, px.h as f64);
    let col0 = ((u0 * w).floor().max(0.0)) as usize;
    let col1 = (((u1 * w).ceil().min(w)) as usize).min(px.w);
    let row0 = (((1.0 - v1) * h).floor().max(0.0)) as usize;
    let row1 = (((1.0 - v0) * h).ceil().min(h) as usize).min(px.h);
    if col1 <= col0 || row1 <= row0 {
        return out;
    }
    let (cols, rows) = (col1 - col0, row1 - row0);
    if cols.saturating_mul(rows) > MAX_IMAGE_SAMPLES {
        out.too_large = true;
        return out;
    }
    let inside = |col: usize, row: usize| -> bool {
        if inner[2] <= inner[0] || inner[3] <= inner[1] {
            return false;
        }
        let (cx0, cx1) = (col as f64 / w, (col + 1) as f64 / w);
        let (cy0, cy1) = (1.0 - (row + 1) as f64 / h, 1.0 - row as f64 / h);
        // The corners in order round the square: (0, 1) and (0, 2) are its two sides.
        let quad = [
            apply(ctm, cx0, cy0),
            apply(ctm, cx1, cy0),
            apply(ctm, cx0, cy1),
            apply(ctm, cx1, cy1),
        ];
        quad_overlaps(&quad, &inner)
    };
    let mut ins = vec![false; cols * rows];
    for r in 0..rows {
        for c in 0..cols {
            ins[r * cols + c] = inside(col0 + c, row0 + r);
        }
    }
    let under = ins.iter().filter(|b| **b).count();
    let mut tol = i32::from(tolerance);
    let sel: Vec<bool> = match &px.lossy {
        None => ins,
        Some(l) => {
            // The blocks that lie wholly inside the region, with the samples next to them that
            // take colour from them (at the edge of the image there is no neighbour). The blocks
            // are in the grid of the image, so a turned image is looked at the same way.
            let stride = cols + 1;
            let mut sum = vec![0u32; stride * (rows + 1)];
            for r in 0..rows {
                for c in 0..cols {
                    sum[(r + 1) * stride + c + 1] = u32::from(ins[r * cols + c])
                        + sum[r * stride + c + 1]
                        + sum[(r + 1) * stride + c]
                        - sum[r * stride + c];
                }
            }
            let count = |x0: usize, y0: usize, x1: usize, y1: usize| -> usize {
                // The samples of the window in [x0, x1) x [y0, y1), image coordinates.
                let (a, b, c, d) = (x0 - col0, y0 - row0, x1 - col0, y1 - row0);
                (sum[d * stride + c] + sum[b * stride + a]
                    - sum[b * stride + c]
                    - sum[d * stride + a]) as usize
            };
            let (mw, mh) = l.mcu;
            let (sx, sy) = l.spread;
            // A block is clean when all of it lies inside the region. A block that the edge of
            // the region cuts has the ringing of the codec all over it, and the colour of its
            // samples spreads into the samples next to it.
            let (blocks_x, blocks_y) = (px.w.div_ceil(mw), px.h.div_ceil(mh));
            let (first_bx, first_by) = (col0 / mw, row0 / mh);
            let (nbx, nby) = (
                (col1 - 1) / mw + 1 - first_bx,
                (row1 - 1) / mh + 1 - first_by,
            );
            let mut clean = vec![false; nbx * nby];
            for j in 0..nby {
                for i in 0..nbx {
                    let (bx, by) = (first_bx + i, first_by + j);
                    let (x0, x1) = (bx * mw, ((bx + 1) * mw).min(px.w));
                    let (y0, y1) = (by * mh, ((by + 1) * mh).min(px.h));
                    clean[j * nbx + i] = x0 >= col0
                        && y0 >= row0
                        && x1 <= col1
                        && y1 <= row1
                        && count(x0, y0, x1, y1) == (x1 - x0) * (y1 - y0);
                }
            }
            let is_clean = |bx: usize, by: usize| -> bool {
                if bx >= blocks_x || by >= blocks_y {
                    return true;
                }
                bx >= first_bx
                    && by >= first_by
                    && bx - first_bx < nbx
                    && by - first_by < nby
                    && clean[(by - first_by) * nbx + bx - first_bx]
            };
            let mut sel = vec![false; cols * rows];
            for r in 0..rows {
                for c in 0..cols {
                    let (x, y) = (col0 + c, row0 + r);
                    let (bx, by) = (x / mw, y / mh);
                    if !is_clean(bx, by) {
                        continue;
                    }
                    // Every block that the colour of this sample comes from must be clean.
                    let (bx0, bx1) = (x.saturating_sub(sx) / mw, (x + sx).min(px.w - 1) / mw);
                    let (by0, by1) = (y.saturating_sub(sy) / mh, (y + sy).min(px.h - 1) / mh);
                    sel[r * cols + c] = (by0..=by1).all(|j| (bx0..=bx1).all(|i| is_clean(i, j)));
                }
            }
            tol = tol.max(i32::from(l.tolerance));
            sel
        }
    };
    let mut samples: Vec<&[u8]> = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            if sel[r * cols + c] {
                samples.push(&px.data[((row0 + r) * px.w + col0 + c) * px.ncomp..][..px.ncomp]);
            }
        }
    }
    out.covered = samples.len();
    out.uncovered = under.saturating_sub(out.covered);
    if px.lossy.is_some() {
        out.checked = Some(Checked {
            none: false,
            col0,
            row0,
            cols,
            rows,
            bits: sel,
        });
    }
    if samples.is_empty() {
        return out;
    }
    let reference = expected.map_or_else(|| median(&samples, px.ncomp), <[u8]>::to_vec);
    out.differing = samples
        .iter()
        .filter(|s| {
            reference
                .iter()
                .zip(**s)
                .any(|(a, b)| i32::from(a.abs_diff(*b)) > tol)
        })
        .count();
    out
}

/// The size of an image that is stored as a JPEG.
fn jpeg_size(doc: &Doc, image: &Source, dict: Option<&Obj>) -> Option<(usize, usize)> {
    let Source::Object(_) = image else {
        return None;
    };
    let dict = dict?;
    let filter = match doc.dget(dict, "Filter") {
        Obj::Name(n) => Some(n.as_str()),
        Obj::Array(a) => a.last().and_then(|x| doc.resolve(x).name()),
        _ => None,
    };
    if !matches!(filter, Some("DCTDecode" | "DCT")) {
        return None;
    }
    let w = usize::try_from(doc.dget(dict, "Width").int()?).ok()?;
    let h = usize::try_from(doc.dget(dict, "Height").int()?).ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

/// The fill colour of a region as samples of an image in a device colour space: `Ok(None)` when the
/// image cannot have that colour (a gray image and a fill that is not gray), `Err` when the colour
/// space of the image is not one whose samples can be compared with a colour (a calibrated or ICC
/// colour space, an index, a separation, a `/Decode` array that maps the samples elsewhere).
fn fill_as_samples(
    doc: &Doc,
    dict: &Obj,
    px: &Pixels,
    fill: [u8; 3],
) -> std::result::Result<Option<Vec<u8>>, String> {
    let gray = |f: [u8; 3]| (f[0] == f[1] && f[1] == f[2]).then(|| vec![f[0]]);
    if px.lossy.is_some() {
        // A JPEG: the decoder gives gray or RGB samples.
        return match px.ncomp {
            1 => Ok(gray(fill)),
            3 => Ok(Some(fill.to_vec())),
            n => Err(format!("a JPEG of {n} colour components")),
        };
    }
    if let Some(d) = dict.get("Decode").or_else(|| dict.get("D")) {
        let plain = doc
            .resolve(d)
            .array()
            .is_some_and(|a| {
                a.chunks(2).all(|p| {
                    matches!(p, [lo, hi] if doc.resolve(lo).num() == Some(0.0) && doc.resolve(hi).num() == Some(1.0))
                })
            });
        if !plain {
            return Err("a /Decode array that maps its samples to other colours".to_owned());
        }
    }
    let cs = dict.get("ColorSpace").or_else(|| dict.get("CS"));
    // Samples of fewer than 8 bits are scaled to 0..255 exactly; a fill between their values is
    // one that no sample can have.
    let bits = doc
        .dget(dict, "BitsPerComponent")
        .int()
        .or_else(|| doc.dget(dict, "BPC").int())
        .unwrap_or(8);
    if (1..8).contains(&bits) {
        let max = (1u32 << bits) - 1;
        if fill
            .iter()
            .any(|v| !(u32::from(*v) * max).is_multiple_of(255))
        {
            return Err(format!(
                "samples of {bits} bit(s), which cannot have the fill colour of the region"
            ));
        }
    }
    match cs.map(|c| doc.resolve(c)) {
        Some(Obj::Name(n)) if matches!(n.as_str(), "DeviceGray" | "G") && px.ncomp == 1 => {
            Ok(gray(fill))
        }
        // PDFium writes a gray image that the engine blanks as an index into a ramp of grays
        // (`[/Indexed /DeviceRGB 255 <00 00 00 01 01 01 ...>]`): the index is the gray value.
        Some(a @ Obj::Array(_)) if px.ncomp == 1 && is_gray_ramp(doc, a) => Ok(gray(fill)),
        Some(Obj::Name(n)) if matches!(n.as_str(), "DeviceRGB" | "RGB") && px.ncomp == 3 => {
            Ok(Some(fill.to_vec()))
        }
        Some(Obj::Name(n)) => Err(format!("the colour space {n}")),
        Some(Obj::Array(a)) => Err(format!(
            "the colour space {}",
            a.first()
                .and_then(|x| doc.resolve(x).name())
                .unwrap_or("that cannot be read")
        )),
        _ => Err("no colour space that can be read".to_owned()),
    }
}

pub(crate) use partridge_pdftext::canon::is_gray_ramp;

/// Whether the unit square of an image drawn with `ctm` holds the rectangle `r`, give or take
/// [`crate::walk::BOX_TOLERANCE`].
fn square_holds(ctm: &M, r: &[f64; 4]) -> bool {
    let Some(inv) = invert(ctm) else {
        return false;
    };
    let t = crate::walk::BOX_TOLERANCE;
    let eps = 1e-9;
    [
        (r[0] + t, r[1] + t),
        (r[2] - t, r[1] + t),
        (r[0] + t, r[3] - t),
        (r[2] - t, r[3] - t),
    ]
    .iter()
    .all(|(x, y)| {
        let (u, v) = apply(&inv, *x, *y);
        (-eps..=1.0 + eps).contains(&u) && (-eps..=1.0 + eps).contains(&v)
    })
}

/// What the check of one placement under one region found.
struct PlacementCheck {
    /// The lossy images, for the render check to leave out the pixels that their codec changed
    /// near the edge.
    zones: Vec<Zone>,
    /// The square of the image meets the region (less the edge of the x-ray render).
    meets: bool,
    /// The placement is like a page background: its square holds the whole region, it is drawn
    /// with no clip that cuts into the region and no soft mask, and no sample under the region
    /// differs (from the fill colour; for a stencil mask and the masks of the image, from one
    /// value). Only such a placement is left out of the x-ray copy; every other one is ink over its
    /// square. A placement whose samples could not all be compared is left out too when its
    /// geometry is like that: the problem that was reported makes the result "could not check",
    /// and the x-ray ink would only turn that into a leak that was not seen.
    background: bool,
}

/// Looks at the image of a placement and its masks under one region.
fn check_placement(
    doc: &Doc,
    region: &Region,
    ri: usize,
    pl: &Placement,
    rep: &mut Report,
) -> PlacementCheck {
    let mut out = PlacementCheck {
        zones: Vec::new(),
        meets: false,
        background: false,
    };
    let [rx0, ry0, rx1, ry1] = region.rect;
    let rect = [rx0.min(rx1), ry0.min(ry1), rx0.max(rx1), ry0.max(ry1)];
    let corners = [
        apply(&pl.ctm, 0.0, 0.0),
        apply(&pl.ctm, 1.0, 0.0),
        apply(&pl.ctm, 0.0, 1.0),
        apply(&pl.ctm, 1.0, 1.0),
    ];
    let bbox = bounds(&corners);
    if bbox[2] <= rect[0] || bbox[0] >= rect[2] || bbox[3] <= rect[1] || bbox[1] >= rect[3] {
        return out;
    }
    let edge = XRAY_MARGIN as f64 * 72.0 / f64::from(RENDER_DPI);
    let inner = [
        rect[0] + edge,
        rect[1] + edge,
        rect[2] - edge,
        rect[3] - edge,
    ];
    out.meets = inner[2] > inner[0]
        && inner[3] > inner[1]
        && quad_overlaps(&[corners[0], corners[1], corners[2], corners[3]], &inner);
    // Nothing about where it is drawn gives it a shape in the region.
    out.background = !pl.smask
        && pl.clip.1
        && crate::walk::holds(&pl.clip.0, &rect, crate::walk::BOX_TOLERANCE)
        && square_holds(&pl.ctm, &rect);
    let who = match &pl.image {
        Source::Object(n) => format!("image object {n}"),
        Source::Inline(..) => "an inline image".to_owned(),
    };
    let place = format!("page {}, region {}, {who}", region.page, ri + 1);
    let mut image_dict: Option<Obj> = None;
    let decoded = match &pl.image {
        Source::Object(n) => {
            let Some(e) = doc.latest(*n) else {
                rep.problems.push(format!(
                    "images: {place}: the image object is not in the file"
                ));
                return out;
            };
            let Some(d) = doc.stream_data(e) else {
                rep.problems
                    .push(format!("images: {place}: the image has no data"));
                return out;
            };
            image_dict = Some(e.value.clone());
            decode_image(doc, &e.value, &d)
        }
        Source::Inline(dict, data) => {
            let text = [b"<< ".as_slice(), dict, b" >>"].concat();
            match crate::pdfobj::parse(&text, 0) {
                // A mask named in an inline image is not looked at here, so such an image is not
                // covered.
                Some((d, _))
                    if ["Mask", "SMask", "SMaskInData", "SM"]
                        .iter()
                        .any(|k| d.get(k).is_some()) =>
                {
                    Err("an inline image with a mask".to_owned())
                }
                Some((d, _)) if d.get("F").is_none() && d.get("Filter").is_none() => {
                    let d = expand_inline(&d);
                    image_dict = Some(d.clone());
                    decode_image(
                        doc,
                        &d,
                        &carve::decode_spec(data, &carve::FilterSpec::default()),
                    )
                }
                _ => Err("an inline image with a filter".to_owned()),
            }
        }
    };
    let px = match decoded {
        Ok(p) => p,
        Err(why) => {
            rep.problems.push(format!(
                "images: {place} lies over a redaction region and could not be checked: {why}"
            ));
            // A JPEG that cannot be judged is reported once, as "could not check": the render
            // check leaves out its pixels, which the codec has changed by an amount that is not
            // known.
            if let Some((w, h)) = jpeg_size(doc, &pl.image, image_dict.as_ref()) {
                out.zones.push(Zone {
                    ctm: pl.ctm,
                    w,
                    h,
                    checked: Checked {
                        none: true,
                        col0: 0,
                        row0: 0,
                        cols: 0,
                        rows: 0,
                        bits: Vec::new(),
                    },
                    tolerance: 0,
                });
            }
            return out;
        }
    };
    let dict = image_dict.unwrap_or(Obj::Null);
    let stencil = matches!(doc.dget(&dict, "ImageMask"), Obj::Bool(true))
        || matches!(doc.dget(&dict, "IM"), Obj::Bool(true));
    // A stencil mask paints the colour of the moment through its shape, and that colour can be a
    // pattern or a shading that draws a picture. It is never like a page background: it is ink in
    // the x-ray copy, and one that meets a region is "could not check" (the engine leaves no
    // stencil mask under a region).
    if stencil {
        out.background = false;
        if out.meets {
            rep.problem(format!(
                "images: {place}: a stencil mask (/ImageMask) meets the region; it paints the colour of the moment (a pattern or a shading can draw a picture through it), so what it draws there is not known"
            ));
        }
    }
    // The colour that every sample under the region must have: the fill of the region. A stencil
    // mask has no colour of its own (it paints the colour of the moment): its samples must be of
    // one value.
    let expected: Option<Vec<u8>> = if stencil {
        None
    } else {
        match region.fill {
            None => {
                rep.problem(format!(
                    "images: {place}: the image lies under the region and the region names no fill colour, so its samples cannot be compared with the colour that a redaction leaves; name the fill colour of the region"
                ));
                None
            }
            Some(f) => match fill_as_samples(doc, &dict, &px, f) {
                Ok(Some(v)) => Some(v),
                Ok(None) => {
                    rep.problem(format!(
                        "images: {place} lies over a redaction region and is gray, and the fill colour of the region is not, so its samples cannot be compared with it"
                    ));
                    None
                }
                Err(why) => {
                    rep.problem(format!(
                        "images: {place} lies over a redaction region and its samples cannot be compared with the fill colour of the region: {why}"
                    ));
                    None
                }
            },
        }
    };
    let mut sets: Vec<(&str, Pixels)> = vec![("the image", px)];
    if let Obj::Dict(_) = dict {
        for (key, name) in [("SMask", "its soft mask"), ("Mask", "its mask")] {
            match decode_mask(doc, &dict, key) {
                None => {}
                Some(Ok(m)) => sets.push((name, m)),
                Some(Err(why)) => {
                    rep.problems.push(format!(
                        "images: {place} lies over a redaction region and could not be checked: {why}"
                    ));
                    return out;
                }
            }
        }
    }
    let own = region.tolerance.unwrap_or(0);
    for (name, p) in sets {
        // The image is compared with the fill; a mask holds opacities, which must be one value.
        let reference = if name == "the image" {
            expected.as_deref()
        } else {
            None
        };
        let r = scan(&p, &pl.ctm, rect, own, reference);
        if r.degenerate {
            rep.problems.push(format!(
                "images: {place}: {name} is drawn with a matrix that collapses it, so where its samples are is not known"
            ));
            continue;
        }
        if r.uncovered > 0 {
            // A sample under the region that is not compared here is not checked at all.
            rep.problems.push(format!(
                "images: {place}: {} sample(s) of {name} under the region could not be compared one by one (a lossy codec changes the blocks that the edge of the region cuts), so the image is not covered; make the region cover whole blocks, or store the image without loss",
                r.uncovered
            ));
        }
        if r.too_large {
            rep.problems.push(format!(
                "images: {place}: the region is over more than {MAX_IMAGE_SAMPLES} samples of {name}, which is more than the check keeps track of"
            ));
            continue;
        }
        if let Some(l) = &p.lossy {
            // A JPEG is compared only where a whole block lies inside the region, and what
            // lies outside those blocks is left out of the render check: with no block inside,
            // nothing of it is checked.
            if r.covered == 0 {
                rep.problems.push(format!(
                    "images: {place}: {name} is a JPEG that lies over the region, and no whole block of it ({} x {} samples, with the neighbours that take colour from it) lies inside the region, so it cannot be told from the rounding of the codec; make the region cover whole blocks, or store the image without loss",
                    l.mcu.0, l.mcu.1
                ));
            }
        }
        if r.differing > 0 {
            out.background = false;
            let what = if reference.is_some() {
                "do not have the fill colour of the region"
            } else {
                "differ from the others"
            };
            rep.hits.push(Hit {
                layer: Layer::Images,
                subject: Subject::Rule(format!(
                    "{name} inside a redaction region is not blank ({} of {} samples {what})",
                    r.differing, r.covered
                )),
                offset: None,
                location: place.clone(),
                form: None,
            });
        }
        if let (Some(l), Some(checked)) = (&p.lossy, r.checked) {
            out.zones.push(Zone {
                ctm: pl.ctm,
                w: p.w,
                h: p.h,
                checked,
                tolerance: l.tolerance,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The render check.

/// A page drawn by Poppler: RGB, 8 bits, rows without padding.
struct Rendered {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

/// The size and samples of a binary PPM (P6) file.
fn parse_ppm(b: &[u8]) -> Option<Rendered> {
    let mut pos = 0usize;
    let mut token = || -> Option<&[u8]> {
        loop {
            while pos < b.len() && b[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if b.get(pos) == Some(&b'#') {
                while pos < b.len() && b[pos] != b'\n' {
                    pos += 1;
                }
            } else {
                break;
            }
        }
        let s = pos;
        while pos < b.len() && !b[pos].is_ascii_whitespace() {
            pos += 1;
        }
        (pos > s).then(|| &b[s..pos])
    };
    if token()? != b"P6" {
        return None;
    }
    let num = |t: &[u8]| std::str::from_utf8(t).ok()?.parse::<usize>().ok();
    let w = num(token()?)?;
    let h = num(token()?)?;
    if num(token()?)? != 255 {
        return None;
    }
    // One white-space byte separates the header from the samples.
    let rgb = b.get(pos + 1..)?;
    let size = w.checked_mul(h)?.checked_mul(3)?;
    (w > 0 && h > 0 && rgb.len() >= size).then(|| Rendered {
        w,
        h,
        rgb: rgb[..size].to_vec(),
    })
}

/// Page `page` of the file `path`, drawn by Poppler. The x-ray copy has no password.
fn render_page(ctx: &Ctx, path: &Path, page: usize) -> std::result::Result<Rendered, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let prefix = dir.path().join("page");
    let n = page.to_string();
    let dpi = RENDER_DPI.to_string();
    let mut args: Vec<OsString> = ["-r", dpi.as_str(), "-f", n.as_str(), "-l", n.as_str()]
        .iter()
        .map(OsString::from)
        .collect();
    if path == ctx.path {
        args.extend(ctx.poppler_password());
    }
    args.push(path.as_os_str().to_owned());
    args.push(prefix.as_os_str().to_owned());
    let refs: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    let out = tools::pdftoppm(&refs).map_err(|e| e.0)?;
    let first = out
        .stderr
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    if out.status != 0 {
        return Err(format!("pdftoppm failed (exit {}): {first}", out.status));
    }
    // Poppler says what it could not read on stderr and still exits with 0.
    if let Some(l) = out.stderr.lines().find(|l| l.contains("Error")) {
        return Err(format!("pdftoppm reported: {}", l.trim()));
    }
    let file = std::fs::read_dir(dir.path())
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "ppm"))
        .ok_or("pdftoppm wrote no image")?;
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    parse_ppm(&bytes).ok_or_else(|| "the image that pdftoppm wrote cannot be read".to_owned())
}

/// The box of a page as a reader shows it, in its default user space: its crop box within its media
/// box (the media box when it has no crop box, or one that does not meet it), as PDFium and Poppler
/// take it. `None` without a media box of four numbers.
fn page_box(doc: &Doc, page: &Entry) -> Option<[f64; 4]> {
    let media = normalised(
        exact_numbers(inherited(doc, page, "MediaBox"), doc, 4)
            .map(|m| [m[0], m[1], m[2], m[3]])?,
    );
    let Some(crop) = exact_numbers(inherited(doc, page, "CropBox"), doc, 4) else {
        return Some(media);
    };
    let cut = on_page(normalised([crop[0], crop[1], crop[2], crop[3]]), media);
    Some(if cut[0] < cut[2] && cut[1] < cut[3] {
        cut
    } else {
        media
    })
}

/// The part of the box `r` inside the box `page` (both `[x0, y0, x1, y1]` in order); empty (`x0 >=
/// x1` or `y0 >= y1`) when they do not overlap.
pub(crate) fn on_page(r: [f64; 4], page: [f64; 4]) -> [f64; 4] {
    [
        r[0].max(page[0]),
        r[1].max(page[1]),
        r[2].min(page[2]),
        r[3].min(page[3]),
    ]
}

/// The value of an inheritable page attribute.
fn inherited<'d>(doc: &'d Doc, page: &'d Entry, key: &str) -> &'d Obj {
    let mut cur = &page.value;
    for _ in 0..40 {
        if let Some(v) = cur.get(key) {
            return doc.resolve(v);
        }
        match cur.get("Parent") {
            Some(p) => cur = doc.resolve(p),
            None => break,
        }
    }
    &crate::pdfobj::NULL
}

/// The box of a page in units of its default user space (y up), how it is turned, and its
/// `/UserUnit` (the size of one unit in points). The regions, the content and the walk are all in
/// units of the default user space; only a renderer may draw a page at its size in points (the unit
/// times the box). A render or text positions of either size are placed by what they are.
struct Geometry {
    media: [f64; 4],
    rotate: i64,
    unit: f64,
}

fn geometry(doc: &Doc, page: &Entry) -> std::result::Result<Geometry, String> {
    let Some(mb) = exact_numbers(inherited(doc, page, "MediaBox"), doc, 4) else {
        return Err("the page has no MediaBox of four numbers".to_owned());
    };
    let media = [
        mb[0].min(mb[2]),
        mb[1].min(mb[3]),
        mb[0].max(mb[2]),
        mb[1].max(mb[3]),
    ];
    let rotate = inherited(doc, page, "Rotate")
        .int()
        .unwrap_or(0)
        .rem_euclid(360);
    if rotate % 90 != 0 {
        return Err(format!("the page is turned by {rotate} degrees"));
    }
    let unit = match inherited(doc, page, "UserUnit") {
        Obj::Null => 1.0,
        u => match u.num() {
            Some(v) if v.is_finite() && v > 0.0 => v,
            _ => return Err("the page has a /UserUnit that is not a positive number".to_owned()),
        },
    };
    Ok(Geometry {
        media,
        rotate,
        unit,
    })
}

impl Geometry {
    /// Where a point of the page (in points, y up) is on a render of `w` x `h` pixels. An error
    /// if the render is not the size of the page.
    fn mapper(
        &self,
        w: usize,
        h: usize,
    ) -> std::result::Result<impl Fn(f64, f64) -> (f64, f64), String> {
        let (pw, ph) = (self.media[2] - self.media[0], self.media[3] - self.media[1]);
        let (rw, rh) = if self.rotate % 180 == 0 {
            (pw, ph)
        } else {
            (ph, pw)
        };
        let s = f64::from(RENDER_DPI) / 72.0;
        // A renderer that ignores /UserUnit draws one unit as one point; one that follows it draws
        // the page `unit` times as large. Either is placed by its own size; any other is refused.
        let fits =
            |k: f64| (rw * s * k - w as f64).abs() <= 2.0 && (rh * s * k - h as f64).abs() <= 2.0;
        if !fits(1.0) && !fits(self.unit) {
            return Err(format!(
                "the render is {w} x {h} pixels, and a page of {rw:.1} x {rh:.1} units at {RENDER_DPI} dpi should be about {:.0} x {:.0}",
                rw * s,
                rh * s
            ));
        }
        let (sx, sy) = (w as f64 / rw, h as f64 / rh);
        let (media, rotate) = (self.media, self.rotate);
        Ok(move |x: f64, y: f64| {
            // From the top left of the page, in points, before the page is turned.
            let (u, v) = (x - media[0], media[3] - y);
            let (u, v) = match rotate {
                90 => (ph - v, u),
                180 => (pw - u, ph - v),
                270 => (v, pw - u),
                _ => (u, v),
            };
            (u * sx, v * sy)
        })
    }
}

type Cache = HashMap<usize, std::result::Result<Rendered, String>>;

/// Checks the rendered pixels inside one region.
#[allow(clippy::too_many_arguments)]
fn check_render(
    ctx: &Ctx,
    doc: &Doc,
    page_no: usize,
    page: &Entry,
    region: &Region,
    ri: usize,
    zones: &[Zone],
    cache: &mut Cache,
    rep: &mut Report,
) {
    let place = format!("page {page_no}, region {}", ri + 1);
    let geo = match geometry(doc, page) {
        Ok(g) => g,
        Err(why) => {
            rep.problems.push(format!(
                "images: {place}: the render check could not place the region: {why}"
            ));
            return;
        }
    };
    let rendered = cache.entry(page_no).or_insert_with(|| {
        let (pw, ph) = (geo.media[2] - geo.media[0], geo.media[3] - geo.media[1]);
        let s = f64::from(RENDER_DPI) / 72.0;
        if pw * s * ph * s > MAX_RENDER_PIXELS as f64 {
            return Err("the page is too large to render for the region check".to_owned());
        }
        render_page(ctx, ctx.path, page_no)
    });
    let img = match rendered {
        Ok(i) => i,
        Err(why) => {
            rep.problem(format!(
                "images: {place}: the render check could not be done: {why}"
            ));
            return;
        }
    };
    let map = match geo.mapper(img.w, img.h) {
        Ok(m) => m,
        Err(why) => {
            rep.problems.push(format!(
                "images: {place}: the render check could not place the region: {why}"
            ));
            return;
        }
    };
    let [x0, y0, x1, y1] = region.rect;
    let rect = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
    let dev = |r: [f64; 4]| {
        bounds(&[
            map(r[0], r[1]),
            map(r[2], r[1]),
            map(r[0], r[3]),
            map(r[2], r[3]),
        ])
    };
    let [dx0, dy0, dx1, dy1] = dev(rect);
    let margin = RENDER_MARGIN as i64;
    let lo_x = (dx0.ceil() as i64 + margin).max(0);
    let hi_x = (dx1.floor() as i64 - margin).min(img.w as i64);
    let lo_y = (dy0.ceil() as i64 + margin).max(0);
    let hi_y = (dy1.floor() as i64 - margin).min(img.h as i64);
    if hi_x <= lo_x || hi_y <= lo_y {
        rep.problems.push(format!(
            "images: {place}: the region is smaller than {} device pixels at {RENDER_DPI} dpi (or outside the page), so no pixel is left to check after the edge of {RENDER_MARGIN} pixels is left out",
            2 * RENDER_MARGIN + 1
        ));
        return;
    }
    let (lo_x, hi_x, lo_y, hi_y) = (lo_x as usize, hi_x as usize, lo_y as usize, hi_y as usize);
    // Where each lossy image is in the render: device pixel -> position in the unit square of the
    // image.
    let to_unit: Vec<Option<M>> = zones
        .iter()
        .map(|z| {
            let at = |u: f64, v: f64| {
                let (x, y) = apply(&z.ctm, u, v);
                map(x, y)
            };
            let (o, ex, ey) = (at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0));
            invert(&[ex.0 - o.0, ex.1 - o.1, ey.0 - o.0, ey.1 - o.1, o.0, o.1])
        })
        .collect();
    let own = region.tolerance.map_or(0, i32::from);
    // The pixels to compare, and how far each may be from the others: a pixel of a JPEG may be off
    // by what its codec makes of a flat block, and a pixel of anything else by the tolerance of the
    // region. The pixels of a JPEG outside the blocks that were compared (the codec changes those
    // near the edge of what was blanked) are left out.
    let mut kept: Vec<(usize, usize, i32)> = Vec::new();
    for y in lo_y..hi_y {
        for x in lo_x..hi_x {
            let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
            let mut tol = own;
            let mut left_out = false;
            for (z, inv) in zones.iter().zip(&to_unit) {
                let Some(inv) = inv else { continue };
                let (u, v) = apply(inv, cx, cy);
                if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                    continue;
                }
                let col = ((u * z.w as f64) as usize).min(z.w - 1);
                let row = (((1.0 - v) * z.h as f64) as usize).min(z.h - 1);
                if z.checked.has(col, row) {
                    tol = tol.max(i32::from(z.tolerance));
                } else {
                    left_out = true;
                }
            }
            if !left_out {
                kept.push((x, y, tol));
            }
        }
    }
    if kept.is_empty() {
        rep.problems.push(format!(
            "images: {place}: the region lies over a JPEG image whose blocks all straddle its edge, so no pixel of it can be told from the rounding of the codec"
        ));
        return;
    }
    let reference: [u8; 3] = region.fill.unwrap_or_else(|| {
        let mut channels: [Vec<u8>; 3] = Default::default();
        for &(x, y, _) in &kept {
            let p = &img.rgb[(y * img.w + x) * 3..][..3];
            for (c, v) in channels.iter_mut().zip(p) {
                c.push(*v);
            }
        }
        let mid = |v: &mut Vec<u8>| {
            let m = v.len() / 2;
            *v.select_nth_unstable(m).1
        };
        let [r, g, b] = &mut channels;
        [mid(r), mid(g), mid(b)]
    });
    let (mut differing, mut first_bad) = (0usize, None);
    for &(x, y, tol) in &kept {
        let px = &img.rgb[(y * img.w + x) * 3..][..3];
        if reference
            .iter()
            .zip(px)
            .any(|(a, b)| i32::from(a.abs_diff(*b)) > tol)
        {
            differing += 1;
            first_bad.get_or_insert((x, y));
        }
    }
    let checked = kept.len();
    if differing > 0 {
        let what = if region.fill.is_some() {
            "the fill colour"
        } else {
            "of one colour"
        };
        let (bx, by) = first_bad.unwrap_or((0, 0));
        rep.hits.push(Hit {
            layer: Layer::Images,
            subject: Subject::Rule(format!(
                "rendered pixels inside a redaction region are not {what} ({differing} of {checked} differ)"
            )),
            offset: None,
            location: format!(
                "{place}, drawn by pdftoppm at {RENDER_DPI} dpi, first at pixel ({bx}, {by})"
            ),
            form: None,
        });
    }
}

/// Merges what one walk learned about the operators into what all walks learned.
fn merge(into: &mut Marks, from: Marks) {
    for (k, (free, kept)) in from.paint {
        let e = into.paint.entry(k).or_insert((false, false));
        e.0 |= free;
        e.1 |= kept;
    }
    for (k, v) in from.sh {
        *into.sh.entry(k).or_insert(false) |= v;
    }
    for (k, b) in from.form_reach {
        let e = into.form_reach.entry(k).or_insert(b);
        *e = union(e, &b);
    }
    for (k, (free, kept)) in from.images {
        let e = into.images.entry(k).or_insert((false, false));
        e.0 |= free;
        e.1 |= kept;
    }
    for (k, objects) in from.drawn {
        into.drawn.entry(k).or_default().extend(objects);
    }
}

/// The most small glyphs on a page whose text positions Poppler gives in full: past 50 000
/// characters whose advance is under 3 points across and down, its text extraction drops every
/// further one (`TextPage::addChar`).
pub const MAX_PAGE_GLYPHS: u64 = 50_000;

/// Checks the regions against the pages of the normalised copy of a file. `bytes` is that copy.
pub fn check(ctx: &Ctx, bytes: &[u8], rep: &mut Report) -> Result<()> {
    let doc = Doc::scan(bytes);
    let pages = doc.pages();
    if pages.is_empty() {
        rep.problems
            .push("images: no pages were found, so the regions were not checked".into());
        return Ok(());
    }
    crate::authority::check(ctx, bytes, &doc, &pages, rep)?;
    let mut cache: Cache = HashMap::new();
    let mut budget = Budget::new(ctx.opts.walk_steps, ctx.opts.walk_budget);
    let acro = acroform(&doc);
    // Each region cut to the box of its page (the crop box within the media box, as a reader shows
    // the page): what lies outside it is shown by no reader, and an image that fills the page holds
    // the part of a region on it. A region with nothing on the page is no region to look at.
    let regions: Vec<Region> = ctx
        .spec
        .regions
        .iter()
        .map(|r| {
            let shown = r
                .page
                .checked_sub(1)
                .and_then(|i| pages.get(i))
                .and_then(|(page, _)| page_box(&doc, page))
                .map_or(r.rect, |b| on_page(normalised(r.rect), b));
            Region {
                rect: shown,
                ..r.clone()
            }
        })
        .collect();
    let regions = &regions;
    // The regions of each page, in the order of the spec: a page is walked once.
    let mut by_page: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (ri, region) in regions.iter().enumerate() {
        if region
            .page
            .checked_sub(1)
            .and_then(|i| pages.get(i))
            .is_none()
        {
            rep.problems.push(format!(
                "images: region {} names page {}, the file has {} pages",
                ri + 1,
                region.page,
                pages.len()
            ));
            continue;
        }
        let r = region.rect;
        if !(r[0] < r[2] && r[1] < r[3]) {
            // Wholly off the page: nothing of it is shown.
            continue;
        }
        by_page.entry(region.page).or_default().push(ri);
    }
    // What the x-ray copy needs: the content of the pages, and what the walks found about it.
    let mut marks = Marks::default();
    let mut contents_of: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    let mut appearances: BTreeMap<u32, Vec<(u32, M, Obj)>> = BTreeMap::new();
    let mut xray_ok = true;
    for (page_no, ris) in &by_page {
        let page_no = *page_no;
        let (page, res) = &pages[page_no - 1];
        // Nothing is painted outside the media box.
        let container = match exact_numbers(inherited(&doc, page, "MediaBox"), &doc, 4) {
            Some(media) => [
                media[0].min(media[2]),
                media[1].min(media[3]),
                media[0].max(media[2]),
                media[1].max(media[3]),
            ],
            None => {
                rep.problems.push(format!(
                    "images: page {page_no}: the page has no MediaBox of four numbers, so where it paints is not known"
                ));
                xray_ok = false;
                [f64::MIN, f64::MIN, f64::MAX, f64::MAX]
            }
        };
        let targets: Vec<Target> = ris
            .iter()
            .map(|ri| {
                let r = &regions[*ri];
                Target {
                    rect: normalised(r.rect),
                    fill: r.fill,
                }
            })
            .collect();
        let mut w = Walker::new(&doc, container, targets, budget);
        match contents(&doc, page) {
            Ok(data) => {
                w.page(page.num, &data, &doc.resolve(res).clone());
                contents_of.insert(page.num, data);
            }
            Err(why) => {
                w.problem(why);
                xray_ok = false;
            }
        }
        let (notes, over) = annotations(&mut w, page, container, &doc.resolve(res).clone(), &acro);
        budget = w.budget;
        if w.small_glyphs > MAX_PAGE_GLYPHS {
            rep.problem(format!(
                "images: page {page_no}: the page shows {} glyphs with an advance under 3 points, and Poppler's text extraction drops such glyphs after the first {MAX_PAGE_GLYPHS}, so the text positions in the regions are not known in full",
                w.small_glyphs
            ));
        }
        if w.aborted() {
            xray_ok = false;
        }
        for p in w.problems.drain(..) {
            rep.problems.push(format!("images: page {page_no}: {p}"));
        }
        for ri in ris {
            let region = &regions[*ri];
            let rect = normalised(region.rect);
            let mut zones: Vec<Zone> = Vec::new();
            for pl in &w.out {
                let c = check_placement(&doc, region, *ri, pl, rep);
                zones.extend(c.zones);
                // The x-ray copy leaves out an image only where every run of it that meets a
                // region is like a page background.
                if let (true, Some(at)) = (c.meets, pl.at) {
                    let m = w.marks.images.entry(at).or_insert((false, false));
                    if c.background {
                        m.0 = true;
                    } else {
                        m.1 = true;
                    }
                }
            }
            for (r, sub) in &w.bare_text {
                if overlaps(r, &rect) {
                    rep.hits.push(Hit {
                        layer: Layer::Images,
                        subject: Subject::Rule(format!(
                            "painted geometry inside a redaction region: the text of a {sub} annotation with no appearance stream lies over the region; a viewer draws that text from the entries of the annotation (/Contents, /RC, /V)"
                        )),
                        offset: None,
                        location: format!("page {}, region {}", region.page, ri + 1),
                        form: None,
                    });
                }
            }
            for (r, sub) in &notes {
                if overlaps(r, &rect) {
                    rep.hits.push(Hit {
                        layer: Layer::Images,
                        subject: Subject::Rule(format!(
                            "text of an annotation over a redaction region: a {sub} annotation with text (/Contents, /RC, /T, /Subj) or a pop-up lies over the region, and a viewer shows that text on a hover or a click, whatever its appearance draws"
                        )),
                        offset: None,
                        location: format!("page {}, region {}", region.page, ri + 1),
                        form: None,
                    });
                }
            }
            for (r, verdict) in &over {
                if !overlaps(r, &rect) {
                    continue;
                }
                match verdict {
                    Over::Leak(why) => rep.hits.push(Hit {
                        layer: Layer::Images,
                        subject: Subject::Rule(format!(
                            "an annotation over a redaction region shows text: {why}"
                        )),
                        offset: None,
                        location: format!("page {}, region {}", region.page, ri + 1),
                        form: None,
                    }),
                    Over::Unsure(why) => rep.problem(format!(
                        "images: page {}, region {}: {why}",
                        region.page,
                        ri + 1
                    )),
                }
            }
            for (r, sub) in &w.bare {
                if overlaps(r, &rect) {
                    rep.problem(format!(
                        "images: page {}, region {}: a {sub} annotation with no appearance stream lies over the region; a viewer draws it from its own entries, which this check does not place, so what it draws was not checked",
                        region.page,
                        ri + 1
                    ));
                }
            }
            check_render(
                ctx,
                &doc,
                region.page,
                page,
                region,
                *ri,
                &zones,
                &mut cache,
                rep,
            );
        }
        merge(&mut marks, std::mem::take(&mut w.marks));
        appearances.insert(page.num, std::mem::take(&mut w.appearances));
    }
    if !xray_ok {
        rep.problem(
            "images: the x-ray copy was not made, because the walk over the pages could not be completed, so what is drawn under the regions was not checked in a render of it"
                .to_owned(),
        );
        return Ok(());
    }
    let plan = xray::Plan {
        pages: &contents_of,
        marks: &marks,
        appearances: &appearances,
    };
    xray_check(ctx, regions, &doc, &by_page, &plan, rep);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The x-ray render: the authority for what is drawn inside a region.

/// A page drawn by PDFium: the helper program writes a PPM, like `pdftoppm`.
fn render_pdfium(
    ctx: &Ctx,
    path: &Path,
    page: usize,
    w: usize,
    h: usize,
) -> std::result::Result<Rendered, String> {
    let Some(dir) = ctx
        .opts
        .pdfium_dir
        .clone()
        .or_else(tools::default_pdfium_dir)
    else {
        return Err("no PDFium library was found (--pdfium-dir, the variable VERIFIER_PDFIUM_DIR or vendor/pdfium in the repository)".to_owned());
    };
    let out_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let out = out_dir.path().join("page.ppm");
    let (n, ws, hs) = (page.to_string(), w.to_string(), h.to_string());
    let args: [&OsStr; 12] = [
        OsStr::new("--dir"),
        dir.as_os_str(),
        OsStr::new("--pdf"),
        path.as_os_str(),
        OsStr::new("--page"),
        OsStr::new(&n),
        OsStr::new("--width"),
        OsStr::new(&ws),
        OsStr::new("--height"),
        OsStr::new(&hs),
        OsStr::new("--out"),
        out.as_os_str(),
    ];
    let o = tools::pdfium_render(&args).map_err(|e| e.0)?;
    if o.status != 0 {
        let first = o
            .stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        return Err(format!(
            "the PDFium helper failed (exit {}): {first}",
            o.status
        ));
    }
    let bytes = std::fs::read(&out).map_err(|e| e.to_string())?;
    parse_ppm(&bytes).ok_or_else(|| "the image that PDFium drew cannot be read".to_owned())
}

/// How many pixels of the rectangle `[x0, x1) x [y0, y1)` are not white, and the first of them.
fn ink(
    img: &Rendered,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> (usize, Option<(usize, usize)>) {
    let (mut n, mut first) = (0usize, None);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = &img.rgb[(y * img.w + x) * 3..][..3];
            if p != [255, 255, 255] {
                n += 1;
                first.get_or_insert((x, y));
            }
        }
    }
    (n, first)
}

/// Writes the x-ray copy, draws each page of the regions with Poppler and with PDFium, and reports
/// every pixel inside a region that is not the colour of the page. Both renders must be clean.
fn xray_check(
    ctx: &Ctx,
    regions: &[Region],
    doc: &Doc,
    by_page: &BTreeMap<usize, Vec<usize>>,
    plan: &xray::Plan,
    rep: &mut Report,
) {
    let bytes = match xray::build(doc, plan) {
        Ok(b) => b,
        Err(problems) => {
            for p in problems {
                rep.problem(format!(
                    "images: the x-ray copy of the file could not be made, so what is drawn under the regions was not checked in a render of it: {p}"
                ));
            }
            return;
        }
    };
    let dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            rep.problem(format!("images: the x-ray copy could not be written: {e}"));
            return;
        }
    };
    let path = dir.path().join("xray.pdf");
    if let Err(e) = std::fs::write(&path, &bytes) {
        rep.problem(format!("images: the x-ray copy could not be written: {e}"));
        return;
    }
    let pages = doc.pages();
    for (page_no, ris) in by_page {
        let page_no = *page_no;
        let page = pages[page_no - 1].0;
        let place = format!("page {page_no}");
        let geo = match geometry(doc, page) {
            Ok(g) => g,
            Err(why) => {
                rep.problem(format!(
                    "images: {place}: the x-ray render could not place the regions: {why}"
                ));
                continue;
            }
        };
        // The text that a reader can copy, wherever it is drawn and whether it draws ink or not:
        // in the x-ray copy, and in the file as it is (Poppler's reading of it, which no parser
        // of the check stands between).
        let seen = text_in_regions(ctx, regions, &path, page_no, &geo, ris, rep);
        let original = text_in_regions(ctx, regions, ctx.path, page_no, &geo, ris, rep);
        if let (Some(seen), Some(original)) = (seen, original) {
            same_page(&seen, &original, page_no, rep);
        }
        let (pw, ph) = (geo.media[2] - geo.media[0], geo.media[3] - geo.media[1]);
        let s = f64::from(RENDER_DPI) / 72.0;
        if pw * s * ph * s > MAX_RENDER_PIXELS as f64 {
            rep.problem(format!(
                "images: {place}: the page is too large to render for the x-ray check"
            ));
            continue;
        }
        let poppler = match render_page(ctx, &path, page_no) {
            Ok(r) => r,
            Err(why) => {
                rep.problem(format!(
                    "images: {place}: the x-ray render by pdftoppm could not be done: {why}"
                ));
                continue;
            }
        };
        let pdfium = match render_pdfium(ctx, &path, page_no, poppler.w, poppler.h) {
            Ok(r) => r,
            Err(why) => {
                rep.problem(format!(
                    "images: {place}: the x-ray render by PDFium could not be done: {why}"
                ));
                continue;
            }
        };
        if (pdfium.w, pdfium.h) != (poppler.w, poppler.h) {
            rep.problem(format!(
                "images: {place}: the x-ray renders are not the same size (pdftoppm {} x {}, PDFium {} x {} pixels)",
                poppler.w, poppler.h, pdfium.w, pdfium.h
            ));
            continue;
        }
        let map = match geo.mapper(poppler.w, poppler.h) {
            Ok(m) => m,
            Err(why) => {
                rep.problem(format!(
                    "images: {place}: the x-ray render could not place the regions: {why}"
                ));
                continue;
            }
        };
        for ri in ris {
            let region = &regions[*ri];
            let rect = normalised(region.rect);
            let c = bounds(&[
                map(rect[0], rect[1]),
                map(rect[2], rect[1]),
                map(rect[0], rect[3]),
                map(rect[2], rect[3]),
            ]);
            let margin = XRAY_MARGIN as i64;
            let lo_x = (c[0].ceil() as i64 + margin).max(0);
            let hi_x = (c[2].floor() as i64 - margin).min(poppler.w as i64);
            let lo_y = (c[1].ceil() as i64 + margin).max(0);
            let hi_y = (c[3].floor() as i64 - margin).min(poppler.h as i64);
            if hi_x <= lo_x || hi_y <= lo_y {
                rep.problem(format!(
                    "images: {place}, region {}: the region is smaller than {} device pixels at {RENDER_DPI} dpi (or outside the page), so no pixel is left to check in the x-ray render after the edge of {XRAY_MARGIN} pixel is left out",
                    ri + 1,
                    2 * XRAY_MARGIN + 1
                ));
                continue;
            }
            let (lo_x, hi_x, lo_y, hi_y) =
                (lo_x as usize, hi_x as usize, lo_y as usize, hi_y as usize);
            for (name, img) in [("pdftoppm", &poppler), ("PDFium", &pdfium)] {
                let (n, first) = ink(img, lo_x, hi_x, lo_y, hi_y);
                if let Some((bx, by)) = first {
                    rep.hits.push(Hit {
                        layer: Layer::Images,
                        subject: Subject::Rule(format!(
                            "x-ray render: {n} of {} pixels inside a redaction region are not the colour of the page when everything that could hide content is taken away and the box is left out; something is drawn there",
                            (hi_x - lo_x) * (hi_y - lo_y)
                        )),
                        offset: None,
                        location: format!(
                            "{place}, region {}, drawn by {name} at {RENDER_DPI} dpi, first at pixel ({bx}, {by})",
                            ri + 1
                        ),
                        form: None,
                    });
                }
            }
        }
    }
}

/// The words of one page as `pdftotext -bbox` gives them: the size of the page before it is
/// turned, and the box of each word, in points from the top left of the page as it is shown
/// (turned).
struct Words {
    width: f64,
    height: f64,
    boxes: Vec<[f64; 4]>,
}

/// The value of an attribute `name="..."` in a tag.
fn attr(tag: &str, name: &str) -> Option<f64> {
    let key = format!("{name}=\"");
    let at = tag.find(&key)? + key.len();
    let end = tag[at..].find('"')? + at;
    tag[at..end].parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Reads the output of `pdftotext -bbox` for one page. An error when it is not what Poppler writes:
/// no page, a word whose box cannot be read.
fn parse_words(html: &str) -> std::result::Result<Words, String> {
    let page = html
        .find("<page ")
        .map(|i| &html[i..i + html[i..].find('>').unwrap_or(0)])
        .ok_or("no <page> element")?;
    let (Some(width), Some(height)) = (attr(page, "width"), attr(page, "height")) else {
        return Err("a <page> element without its size".to_owned());
    };
    let mut boxes = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("<word") {
        let tail = &rest[i..];
        let Some(end) = tail.find('>') else {
            return Err("a <word> element that does not end".to_owned());
        };
        let tag = &tail[..end];
        match (
            attr(tag, "xMin"),
            attr(tag, "yMin"),
            attr(tag, "xMax"),
            attr(tag, "yMax"),
        ) {
            (Some(a), Some(b), Some(c), Some(d)) => boxes.push([a, b, c, d]),
            _ => return Err("a word without a box of four numbers".to_owned()),
        }
        rest = &tail[end..];
    }
    Ok(Words {
        width,
        height,
        boxes,
    })
}

/// Every word that Poppler reads on a page of the file lies inside a word that it reads at the same
/// place on the page of the x-ray copy (which only adds: every layer on, every appearance state,
/// the groups of soft masks, the forms without their boxes). A word of the file that the x-ray copy
/// does not have means that the page the check looked at is not the page that Poppler shows (a page
/// tree read in another way, an object or a stream the check did not read): "could not check".
fn same_page(xray: &Words, file: &Words, page_no: usize, rep: &mut Report) {
    let tol = 1.0;
    let missing = file
        .boxes
        .iter()
        .filter(|b| {
            !xray.boxes.iter().any(|x| {
                x[0] <= b[0] + tol && x[1] <= b[1] + tol && x[2] >= b[2] - tol && x[3] >= b[3] - tol
            })
        })
        .count();
    if missing > 0 {
        rep.problem(format!(
            "images: page {page_no}: Poppler reads {missing} word(s) on the page of the file that it does not read at the same place on the page of the x-ray copy, so the page that the check looked at may not be the page that a viewer shows"
        ));
    }
}

/// The text positions of the region check: `pdftotext -bbox` reads page `page_no` of the x-ray copy
/// (the boxes of forms are wide there, every layer is on, every appearance state is there), or of
/// the file as it is, and a word whose box overlaps a region, less the edge of [`XRAY_MARGIN`]
/// pixel, is a leak. That holds for text that draws no ink: invisible text, white text, glyphs with
/// empty outlines, text that a clip hides, text in the group of a soft mask. Where Poppler cannot
/// read the page, or gives no position, it is "could not check". Returns the words, in points.
fn text_in_regions(
    ctx: &Ctx,
    regions: &[Region],
    path: &Path,
    page_no: usize,
    geo: &Geometry,
    ris: &[usize],
    rep: &mut Report,
) -> Option<Words> {
    let of_file = path == ctx.path;
    let source = if of_file {
        "the file"
    } else {
        "the x-ray copy"
    };
    let place = format!("page {page_no} of {source}");
    let n = page_no.to_string();
    let mut args: Vec<OsString> = ["-bbox", "-f", n.as_str(), "-l", n.as_str()]
        .iter()
        .map(OsString::from)
        .collect();
    if of_file {
        args.extend(ctx.poppler_password());
    }
    args.push(path.as_os_str().to_owned());
    args.push(OsString::from("-"));
    let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    let out = match tools::pdftotext(&args) {
        Ok(o) => o,
        Err(e) => {
            rep.problem(format!(
                "images: {place}: the text positions in the regions were not read: {}",
                e.0
            ));
            return None;
        }
    };
    let first = out
        .stderr
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    if out.status != 0 {
        rep.problem(format!(
            "images: {place}: the text positions in the regions were not read: pdftotext -bbox failed (exit {}): {first}",
            out.status
        ));
        return None;
    }
    if let Some(l) = out.stderr.lines().find(|l| l.contains("Error")) {
        rep.problem(format!(
            "images: {place}: the text positions in the regions were not read: pdftotext -bbox reported: {}",
            l.trim()
        ));
        return None;
    }
    let words = match parse_words(&String::from_utf8_lossy(&out.stdout)) {
        Ok(w) => w,
        Err(why) => {
            rep.problem(format!(
                "images: {place}: the text positions in the regions were not read: the output of pdftotext -bbox has {why}"
            ));
            return None;
        }
    };
    // The page in points, as a render of one pixel per point would have it.
    let s = f64::from(RENDER_DPI) / 72.0;
    let (pw, ph) = (geo.media[2] - geo.media[0], geo.media[3] - geo.media[1]);
    let (rw, rh) = if geo.rotate % 180 == 0 {
        (pw, ph)
    } else {
        (ph, pw)
    };
    // Poppler gives the size of the page before it is turned, and the boxes of the words on the
    // page as it is shown. A Poppler that follows /UserUnit gives both in points: they are taken
    // back to units.
    let mut words = words;
    let scaled = geo.unit != 1.0
        && (words.width - pw * geo.unit).abs() <= 1.0
        && (words.height - ph * geo.unit).abs() <= 1.0;
    if scaled {
        words.width /= geo.unit;
        words.height /= geo.unit;
        for b in &mut words.boxes {
            for v in b.iter_mut() {
                *v /= geo.unit;
            }
        }
    }
    if (words.width - pw).abs() > 1.0 || (words.height - ph).abs() > 1.0 {
        rep.problem(format!(
            "images: {place}: the text positions in the regions were not read: pdftotext gives a page of {:.1} x {:.1} points, and the page is {pw:.1} x {ph:.1}",
            words.width, words.height
        ));
        return None;
    }
    let map = match geo.mapper((rw * s).round() as usize, (rh * s).round() as usize) {
        Ok(m) => m,
        Err(why) => {
            rep.problem(format!(
                "images: {place}: the text positions could not be placed: {why}"
            ));
            return None;
        }
    };
    let edge = XRAY_MARGIN as f64;
    for ri in ris {
        let rect = normalised(regions[*ri].rect);
        let c = bounds(&[
            map(rect[0], rect[1]),
            map(rect[2], rect[1]),
            map(rect[0], rect[3]),
            map(rect[2], rect[3]),
        ]);
        let inner = [c[0] + edge, c[1] + edge, c[2] - edge, c[3] - edge];
        if inner[2] <= inner[0] || inner[3] <= inner[1] {
            continue;
        }
        let hit = words
            .boxes
            .iter()
            .filter(|b| overlaps(&[b[0] * s, b[1] * s, b[2] * s, b[3] * s], &inner))
            .count();
        if hit > 0 {
            rep.hits.push(Hit {
                layer: Layer::Images,
                subject: Subject::Rule(format!(
                    "text inside a redaction region: {hit} word(s) that pdftotext reads lie in the region, whether or not they draw ink (invisible text, white text, glyphs with no outline, text that a clip or a soft mask hides)"
                )),
                offset: None,
                location: format!("page {page_no}, region {}, read from {source}", ri + 1),
                form: None,
            });
        }
    }
    Some(words)
}

fn normalised(r: [f64; 4]) -> [f64; 4] {
    [
        r[0].min(r[2]),
        r[1].min(r[3]),
        r[0].max(r[2]),
        r[1].max(r[3]),
    ]
}

/// The streams of an appearance, in every state: `/N`, `/R` and `/D` hold a stream or a dictionary
/// of streams (one per state, nested as deep as a file makes it).
pub(crate) fn appearance_streams(doc: &Doc, v: &Obj, out: &mut Vec<u32>, depth: usize) {
    if depth > 4 {
        return;
    }
    match v {
        Obj::Ref(n) => match doc.latest(*n) {
            Some(e) if e.stream.is_some() => {
                if !out.contains(n) {
                    out.push(*n);
                }
            }
            Some(e) => appearance_streams(doc, &e.value, out, depth + 1),
            None => {}
        },
        Obj::Dict(d) => d
            .iter()
            .for_each(|(_, x)| appearance_streams(doc, x, out, depth + 1)),
        Obj::Array(a) => a
            .iter()
            .for_each(|x| appearance_streams(doc, x, out, depth + 1)),
        _ => {}
    }
}

/// Every form that a viewer can draw for an annotation: all states of the normal, rollover and
/// down appearances, and the icons of a widget (`/MK /I`, `/RI`, `/IX`).
pub(crate) fn all_appearance_streams(doc: &Doc, ad: &Obj, out: &mut Vec<u32>) {
    if let Some(ap) = ad.get("AP").map(|x| doc.resolve(x)) {
        for state in ["N", "R", "D"] {
            if let Some(s) = ap.get(state) {
                appearance_streams(doc, s, out, 0);
            }
        }
    }
    if let Some(mk) = ad.get("MK").map(|x| doc.resolve(x)) {
        for icon in ["I", "RI", "IX"] {
            if let Some(s) = mk.get(icon) {
                appearance_streams(doc, s, out, 0);
            }
        }
    }
}

/// The annotations that draw something of their own, and that a viewer draws from their entries
/// (`/InkList`, `/L`, `/Vertices`, `/QuadPoints`, `/Contents`, the value of a field) when they
/// have no appearance stream.
const DRAWN_BY_VIEWER: [&str; 17] = [
    "Ink",
    "Line",
    "Square",
    "Circle",
    "Polygon",
    "PolyLine",
    "Stamp",
    "Highlight",
    "Underline",
    "Squiggly",
    "StrikeOut",
    "Caret",
    "FreeText",
    "Widget",
    "Text",
    "FileAttachment",
    "Popup",
];

/// The entries that a viewer draws text from.
const TEXT_KEYS: [&str; 3] = ["Contents", "RC", "V"];

/// Whether an annotation has text in the entries that a viewer draws it from. A pop-up shows the
/// text of the annotation that it belongs to.
fn has_entry_text(doc: &Doc, ad: &Obj, depth: usize) -> bool {
    let text = |o: &Obj| has_text(doc, o);
    // The caption of a button is text too.
    let caption = ad
        .get("MK")
        .and_then(|m| doc.resolve(m).get("CA"))
        .is_some_and(text);
    if caption || TEXT_KEYS.iter().any(|k| ad.get(k).is_some_and(text)) {
        return true;
    }
    depth < 2
        && ad
            .get("Parent")
            .is_some_and(|p| has_entry_text(doc, doc.resolve(p), depth + 1))
}

/// Whether a value holds text: a string that is not blank, a name other than the off state (a
/// name is text: PDFium reads a field name, a tooltip or a value that is a name as the text of the
/// name, `#xx` escapes undone), or a stream (rich text) or anything else that is not empty.
fn has_text(doc: &Doc, o: &Obj) -> bool {
    match doc.resolve(o) {
        Obj::Str(s) => s.iter().any(|b| !crate::strings::is_space(*b)),
        Obj::Name(n) => n != "Off" && n.chars().any(|c| !c.is_whitespace()),
        Obj::Null | Obj::Bool(_) | Obj::Int(_) | Obj::Real(_) => false,
        Obj::Array(a) => !a.is_empty(),
        Obj::Dict(_) | Obj::Ref(_) => true,
    }
}

/// The entries of an annotation that a viewer shows as text in a note, a tooltip or a pop-up,
/// whatever its appearance draws: the contents, the rich text, the author and the subject.
const NOTE_KEYS: [&str; 4] = ["Contents", "RC", "T", "Subj"];

/// Whether an annotation that is not a widget has text that a viewer shows on a hover or a click
/// (a note, a tooltip, a pop-up), or a pop-up of its own. A pop-up shows the text of its parent.
fn shows_note(doc: &Doc, ad: &Obj) -> bool {
    let own = |a: &Obj| {
        NOTE_KEYS
            .iter()
            .any(|k| a.get(k).is_some_and(|v| has_text(doc, v)))
    };
    own(ad)
        || ad.get("Popup").is_some()
        || (doc.dget(ad, "Subtype").name() == Some("Popup")
            && ad.get("Parent").is_some_and(|p| own(doc.resolve(p))))
}

/// The form of the document (`/AcroForm` of the catalog), or null.
fn acroform(doc: &Doc) -> Obj {
    let root = doc
        .trailers()
        .iter()
        .rev()
        .find_map(|t| match t.get("Root") {
            Some(Obj::Ref(n)) => Some(*n),
            _ => None,
        })
        .and_then(|n| doc.latest(n));
    root.map(|r| doc.dget(&r.value, "AcroForm").clone())
        .unwrap_or(Obj::Null)
}

/// Whether a stream holds no content at all (an appearance that draws nothing).
fn blank_form(doc: &Doc, n: u32) -> bool {
    doc.latest(n)
        .and_then(|e| doc.stream_data(e))
        .is_some_and(|d| d.problem.is_none() && d.data.iter().all(|b| crate::strings::is_space(*b)))
}

/// Walks every form that a viewer can draw for an annotation: all states of the normal, rollover
/// and down appearances, and the icons of a widget (`/MK /I`, `/RI`, `/IX`), each fitted to the
/// rectangle of the annotation as a viewer does. A form with no resources of its own uses those of
/// the page, and then the default resources of the document form.
///
/// A widget that a viewer draws again from its value (the form says `/NeedAppearances true`, or the
/// widget has no appearance, or an empty one) has the text of its value drawn in its rectangle: a
/// leak when it has text and meets a region, "could not check" when it has none.
///
/// Returns the annotations that are not widgets and have text that a viewer shows on a hover or a
/// click (see [`shows_note`]), with their rectangles: such text over a region is a leak, whatever
/// the appearance draws.
#[allow(clippy::type_complexity)]
fn annotations(
    w: &mut Walker,
    page: &Entry,
    container: [f64; 4],
    page_res: &Obj,
    acro: &Obj,
) -> (Vec<([f64; 4], String)>, Vec<([f64; 4], Over)>) {
    let doc = w.doc();
    let mut notes = Vec::new();
    let mut over = Vec::new();
    let Obj::Array(annots) = doc.dget(&page.value, "Annots") else {
        return (notes, over);
    };
    let page_rotate = inherited(doc, page, "Rotate")
        .int()
        .unwrap_or(0)
        .rem_euclid(360);
    let need_app = matches!(doc.dget(acro, "NeedAppearances"), Obj::Bool(true));
    let fallback = if page_res.is_dict() && !page_res.entries().is_empty() {
        page_res.clone()
    } else {
        doc.dget(acro, "DR").clone()
    };
    for a in annots {
        let ad = doc.resolve(a);
        let mut forms: Vec<u32> = Vec::new();
        all_appearance_streams(doc, ad, &mut forms);
        let rect = match ad.get("Rect") {
            None => Vec::new(),
            Some(r) => {
                let Some(v) = exact_numbers(r, doc, 4) else {
                    w.problem("an annotation has a /Rect that is not four numbers, so where a viewer draws it is not known".to_owned());
                    continue;
                };
                v
            }
        };
        let sub = doc.dget(ad, "Subtype").name().unwrap_or("");
        let note = sub != "Widget" && shows_note(doc, ad);
        if note {
            match rect.as_slice() {
                [a, b, c, d] => notes.push((normalised([*a, *b, *c, *d]), sub.to_owned())),
                _ => w.problem(format!(
                    "a {sub} annotation with text has no /Rect, so where a viewer shows its text is not known"
                )),
            }
        }
        if let ([a, b, c, d], Some(v)) = (rect.as_slice(), over_region(doc, ad, sub, note)) {
            over.push((normalised([*a, *b, *c, *d]), v));
        }
        // An annotation with the NoRotate flag is drawn turned back against the page, about a
        // corner of its rectangle, and where that is, is not placed: it is "could not check" when
        // the rectangle widened by its longer side on every side meets a region (the appearance
        // lies inside it however it is turned).
        if doc.dget(ad, "F").int().unwrap_or(0) & 16 != 0
            && page_rotate != 0
            && (!forms.is_empty() || DRAWN_BY_VIEWER.contains(&sub))
        {
            let near = match rect.as_slice() {
                [a, b, c, d] => {
                    let r = normalised([*a, *b, *c, *d]);
                    let m = (r[2] - r[0]).max(r[3] - r[1]);
                    let reach = [r[0] - m, r[1] - m, r[2] + m, r[3] + m];
                    w.targets.iter().any(|t| overlaps(&reach, &t.rect))
                }
                _ => true,
            };
            if near {
                w.problem(format!(
                    "a {sub} annotation with the NoRotate flag lies near a redaction region on a page that is turned by {page_rotate} degrees, and a viewer turns it back about a corner of its rectangle, so where it is drawn is not known"
                ));
                continue;
            }
        }
        let text = has_entry_text(doc, ad, 0);
        // The appearance that Poppler draws: the normal one, or the state of /AS in it. When there
        // is none, a viewer draws the annotation from its own entries, whatever other streams the
        // appearance dictionary holds (they are still walked, below).
        let picked = picked_normal(doc, ad);
        let has_ap = picked.is_some();
        // A widget that a viewer draws again from its value.
        let blank = picked.is_none_or(|n| blank_form(doc, n));
        let redrawn = sub == "Widget" && (need_app || blank);
        if redrawn && !rect.is_empty() {
            if rect.len() != 4 {
                w.problem("a widget that is drawn again from its value has no usable /Rect, so where its text is drawn is not known".to_owned());
                continue;
            }
            let r = normalised([rect[0], rect[1], rect[2], rect[3]]);
            if text {
                w.bare_text.push((r, sub.to_owned()));
            } else if need_app || !has_ap {
                w.bare.push((r, sub.to_owned()));
            }
        }
        if !has_ap {
            // No appearance stream: a viewer draws these from their own entries.
            if DRAWN_BY_VIEWER.contains(&sub) && !(redrawn && !rect.is_empty()) {
                if rect.len() != 4 {
                    w.problem(format!(
                        "a {sub} annotation with no appearance stream has no /Rect, so where a viewer draws it is not known"
                    ));
                    continue;
                }
                let r = normalised([rect[0], rect[1], rect[2], rect[3]]);
                if text {
                    w.bare_text.push((r, sub.to_owned()));
                } else {
                    w.bare.push((r, sub.to_owned()));
                }
            }
            if forms.is_empty() {
                continue;
            }
        }
        if rect.len() != 4 {
            w.problem("an annotation with an appearance has no /Rect, so where a viewer draws it is not known".to_owned());
            continue;
        }
        for n in forms {
            let Some(e) = doc.latest(n) else { continue };
            let Some(bbox) = e.value.get("BBox").and_then(|b| exact_numbers(b, doc, 4)) else {
                w.problem(format!(
                    "the appearance form {n} has no /BBox of four numbers, so where a viewer draws it is not known"
                ));
                continue;
            };
            let m = match e.value.get("Matrix") {
                None => crate::content::IDENTITY,
                Some(m) => {
                    let Some(m) = matrix_of(m, doc) else {
                        w.problem(format!(
                            "the appearance form {n} has a /Matrix that is not six numbers, so where a viewer draws it is not known"
                        ));
                        continue;
                    };
                    m
                }
            };
            let pts = [
                apply(&m, bbox[0], bbox[1]),
                apply(&m, bbox[2], bbox[1]),
                apply(&m, bbox[0], bbox[3]),
                apply(&m, bbox[2], bbox[3]),
            ];
            let [tx0, ty0, tx1, ty1] = bounds(&pts);
            let (rx0, rx1) = (rect[0].min(rect[2]), rect[0].max(rect[2]));
            let (ry0, ry1) = (rect[1].min(rect[3]), rect[1].max(rect[3]));
            let sx = if tx1 - tx0 > 1e-9 {
                (rx1 - rx0) / (tx1 - tx0)
            } else {
                1.0
            };
            let sy = if ty1 - ty0 > 1e-9 {
                (ry1 - ry0) / (ty1 - ty0)
            } else {
                1.0
            };
            let a_m: M = [sx, 0.0, 0.0, sy, rx0 - tx0 * sx, ry0 - ty0 * sy];
            let res = e
                .value
                .get("Resources")
                .map(|r| doc.resolve(r).clone())
                .unwrap_or_else(|| fallback.clone());
            w.appearance(n, &res, a_m, container);
        }
    }
    (notes, over)
}

/// What an annotation that lies over a region is, beyond what it draws.
enum Over {
    /// It shows text on a hover or a click (a URI, a tooltip, a value, a script).
    Leak(String),
    /// It is not an empty widget: the engine removes every annotation that meets a region, and
    /// the check does not judge what else it holds.
    Unsure(String),
}

/// The entries of a widget, own or inherited from its field, that a viewer shows or hands on as
/// text: the value, the default value, the tooltip, the export name, the field name, the
/// contents, the rich text and rich value, and the options of a choice field (strings, or pairs
/// of an export value and a shown text, which a viewer lists when the field is opened). A name is
/// text in each of them (see [`has_text`]).
const WIDGET_TEXT: [&str; 9] = ["V", "DV", "TU", "TM", "T", "Contents", "RC", "RV", "Opt"];

/// The verdict on an annotation over a region: only a widget whose entries that carry text are
/// all empty, and that has no action, may lie over a region. `note` says that the annotation
/// already counts as a leak for its note text (see [`shows_note`]).
fn over_region(doc: &Doc, ad: &Obj, sub: &str, note: bool) -> Option<Over> {
    // An action that carries text a viewer shows or acts on: a URI, a script, a file or a URL.
    let telling = |a: &Obj| -> Option<&'static str> {
        let a = doc.resolve(a);
        match doc.dget(a, "S").name() {
            Some("URI") if has_text(doc, doc.dget(a, "URI")) => Some("a URI that a viewer shows"),
            Some("JavaScript") => Some("a script"),
            Some("Launch" | "GoToR" | "GoToE" | "SubmitForm" | "ImportData") => {
                Some("an action that names a file or a URL")
            }
            _ => None,
        }
    };
    let mut actions: Vec<&Obj> = ad.get("A").into_iter().collect();
    if let Some(aa) = ad.get("AA") {
        actions.extend(doc.resolve(aa).entries().iter().map(|(_, a)| a));
    }
    let acts = actions.iter().find_map(|a| telling(a));
    let any_action = !actions.is_empty();
    if sub == "Widget" {
        let mut cur = ad;
        for _ in 0..8 {
            if let Some(k) = WIDGET_TEXT
                .iter()
                .find(|k| cur.get(k).is_some_and(|v| has_text(doc, v)))
            {
                return Some(Over::Leak(format!(
                    "a Widget annotation has text in /{k} (its value, tooltip, name, contents or options), which a viewer shows on a hover or hands on with the form"
                )));
            }
            match cur.get("Parent") {
                Some(p) => cur = doc.resolve(p),
                None => break,
            }
        }
        let caption = ad.get("MK").map(|m| doc.resolve(m)).is_some_and(|m| {
            ["CA", "RC", "AC"]
                .iter()
                .any(|k| m.get(k).is_some_and(|v| has_text(doc, v)))
        });
        if caption {
            return Some(Over::Leak(
                "a Widget annotation has a caption (/MK), which a viewer shows".to_owned(),
            ));
        }
        if let Some(a) = acts {
            return Some(Over::Leak(format!("a Widget annotation has {a}")));
        }
        return any_action.then(|| {
            Over::Unsure(
                "a Widget annotation over the region has an action, which the check does not judge"
                    .to_owned(),
            )
        });
    }
    if let Some(a) = acts {
        return Some(Over::Leak(format!("a {sub} annotation has {a}")));
    }
    if note {
        return None;
    }
    Some(Over::Unsure(format!(
        "a {} annotation lies over the region; only a widget with no text and no action may lie over a region (the engine removes every annotation that meets one), so it was not judged",
        if sub.is_empty() { "untyped" } else { sub }
    )))
}

/// The normal appearance that Poppler draws for an annotation: `/N` when it is a stream, else the
/// entry of `/N` that `/AS` names, or the only entry when there is no `/AS`. `None` when there is
/// none (a viewer draws the annotation from its own entries then).
fn picked_normal(doc: &Doc, ad: &Obj) -> Option<u32> {
    let ap = doc.dget(ad, "AP");
    let n = ap.get("N")?;
    let stream = |o: &Obj| match o {
        Obj::Ref(r) if doc.latest(*r).is_some_and(|e| e.stream.is_some()) => Some(*r),
        _ => None,
    };
    if let Some(r) = stream(n) {
        return Some(r);
    }
    let states = doc.resolve(n);
    if !states.is_dict() {
        return None;
    }
    match doc.dget(ad, "AS").name() {
        Some(state) => states.get(state).and_then(stream),
        None => match states.entries() {
            [(_, only)] => stream(only),
            _ => None,
        },
    }
}

/// The abbreviated keys of an inline image dictionary, as the full ones.
fn expand_inline(d: &Obj) -> Obj {
    fn full(k: &str) -> &str {
        match k {
            "W" => "Width",
            "H" => "Height",
            "BPC" => "BitsPerComponent",
            "CS" => "ColorSpace",
            "IM" => "ImageMask",
            other => other,
        }
    }
    let cs = |v: &Obj| match v {
        Obj::Name(n) => Obj::Name(
            match n.as_str() {
                "G" => "DeviceGray",
                "RGB" => "DeviceRGB",
                "CMYK" => "DeviceCMYK",
                other => other,
            }
            .to_owned(),
        ),
        other => other.clone(),
    };
    Obj::Dict(
        d.entries()
            .iter()
            .map(|(k, v)| {
                let key = full(k).to_owned();
                let val = if key == "ColorSpace" {
                    cs(v)
                } else {
                    v.clone()
                };
                (key, val)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{mul, IDENTITY};

    #[test]
    fn a_matrix_and_its_inverse_cancel() {
        let m: M = [2.0, 0.5, -1.0, 3.0, 10.0, 20.0];
        let i = invert(&m).unwrap();
        let id = mul(&m, &i);
        for (a, b) in id.iter().zip(IDENTITY) {
            assert!((a - b).abs() < 1e-9, "{id:?}");
        }
        assert!(invert(&[1.0, 2.0, 2.0, 4.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn samples_of_few_bits_are_scaled_to_eight() {
        // Four 2-bit samples in one byte, then 1-bit samples.
        assert_eq!(
            unpack(&[0b00_01_10_11], 4, 1, 1, 2).unwrap(),
            [0, 85, 170, 255]
        );
        assert_eq!(
            unpack(&[0b1010_0000], 4, 1, 1, 1).unwrap(),
            [255, 0, 255, 0]
        );
        assert!(unpack(&[1], 4, 4, 1, 8).is_err());
    }

    #[test]
    fn samples_of_sixteen_bits_are_compared_at_their_full_depth() {
        // 0x0101 and 0x0303 are the 8-bit values 1 and 3; 0x00FF is between two of them, so the
        // image cannot be compared with a colour of 8 bits (re-review 8, I49: a picture in the low
        // bytes under high bytes of the fill).
        assert_eq!(unpack(&[1, 1, 3, 3], 2, 1, 1, 16).unwrap(), [1, 3]);
        assert!(unpack(&[0, 0xFF, 0, 0], 2, 1, 1, 16).is_err());
    }

    /// The marker segments of a JPEG with one quantisation table (first value `q0`) and three
    /// components, the first with the sampling factor `hv`.
    fn jpeg_head(q0: u8, hv: u8) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x43, 0x00, q0];
        v.extend([1u8; 63]);
        v.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10, 0x03]);
        v.extend([1, hv, 0, 2, 0x11, 0, 3, 0x11, 0]);
        v.extend([0xFF, 0xDA]);
        v
    }

    #[test]
    fn the_quantisation_tables_give_the_tolerance_and_the_blocks() {
        let l = jpeg_lossy(&jpeg_head(8, 0x22)).unwrap();
        assert_eq!((l.mcu, l.spread), ((16, 16), (2, 2)));
        // 8 / 16 * 2.8 + 2, rounded up.
        assert_eq!(l.tolerance, 4);
        let l = jpeg_lossy(&jpeg_head(3, 0x11)).unwrap();
        assert_eq!((l.mcu, l.spread), ((8, 8), (0, 0)));
        assert_eq!(l.tolerance, 3);
        // A coarser table allows more.
        assert!(jpeg_lossy(&jpeg_head(50, 0x22)).unwrap().tolerance > 10);
        assert!(jpeg_lossy(b"not a jpeg").is_err());
    }

    /// A DQT segment for the table `id` with this first value, 8 or 16 bits wide.
    fn dqt(id: u8, first: u16, wide: bool) -> Vec<u8> {
        let mut seg = vec![id | if wide { 0x10 } else { 0 }];
        for i in 0..64 {
            let v = if i == 0 { first } else { 1 };
            if wide {
                seg.extend(v.to_be_bytes());
            } else {
                seg.push(v as u8);
            }
        }
        let mut out = vec![0xFF, 0xDB];
        out.extend(u16::try_from(seg.len() + 2).unwrap().to_be_bytes());
        out.extend(seg);
        out
    }

    #[test]
    fn only_the_tables_that_a_component_uses_count() {
        let head = jpeg_head(8, 0x11);
        let base = jpeg_lossy(&head).unwrap().tolerance;
        for table in [dqt(3, 255, false), dqt(3, 65535, true), dqt(1, 255, false)] {
            let mut v = head[..2].to_vec();
            v.extend(&table);
            v.extend(&head[2..]);
            assert_eq!(jpeg_lossy(&v).unwrap().tolerance, base);
        }
        // A table that a component uses and the file does not define.
        let mut v = head[..2].to_vec();
        v.extend(&head[2 + 69..]);
        assert!(jpeg_lossy(&v).unwrap_err().contains("does not define"));
        // The table that is used decides, 16 bits or not, and a later definition of it counts.
        let mut v = head[..2].to_vec();
        v.extend(dqt(0, 40, true));
        v.extend(&head[2 + 69..]);
        assert_eq!(jpeg_lossy(&v).unwrap().tolerance, 9);
        // A scan header, some entropy coded bytes, and then the definition.
        let mut late = head[..head.len() - 2].to_vec();
        late.extend([
            0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x12, 0x34,
        ]);
        late.extend(dqt(0, 40, false));
        assert_eq!(jpeg_lossy(&late).unwrap().tolerance, 9);
    }

    #[test]
    fn a_tolerance_above_the_cap_is_refused() {
        let at = |q0: u8| {
            let mut v = vec![0xFF, 0xD8];
            v.extend(dqt(0, u16::from(q0), false));
            v.extend(&jpeg_head(0, 0x11)[2 + 69..]);
            jpeg_lossy(&v)
        };
        // 57 / 16 * 2.8 + 2 = 12: the most that is accepted.
        assert_eq!(at(57).unwrap().tolerance, JPEG_TOLERANCE_CAP);
        assert!(at(58).unwrap_err().contains("so coarse"));
        assert!(at(255).is_err());
    }

    #[test]
    fn a_ppm_is_read_and_a_broken_one_is_not() {
        let mut f = b"P6\n# c\n2 1\n255\n".to_vec();
        f.extend([1, 2, 3, 4, 5, 6]);
        let r = parse_ppm(&f).unwrap();
        assert_eq!((r.w, r.h, r.rgb.len()), (2, 1, 6));
        assert!(parse_ppm(b"P6\n2 1\n255\n\x01").is_none());
        assert!(parse_ppm(b"P5\n1 1\n255\n\x01").is_none());
    }

    #[test]
    fn a_turned_page_maps_the_corner_of_the_page_to_the_corner_of_the_render() {
        // 100 x 200 points; the render at 144 dpi is 200 x 400, or 400 x 200 when turned.
        let g = |rotate| Geometry {
            media: [0.0, 0.0, 100.0, 200.0],
            rotate,
            unit: 1.0,
        };
        let m = g(0).mapper(200, 400).unwrap();
        assert_eq!(m(0.0, 200.0), (0.0, 0.0));
        assert_eq!(m(100.0, 0.0), (200.0, 400.0));
        // Turned 90 degrees clockwise: the top left of the page goes to the top right.
        let m = g(90).mapper(400, 200).unwrap();
        assert_eq!(m(0.0, 200.0), (400.0, 0.0));
        assert_eq!(m(0.0, 0.0), (0.0, 0.0));
        let m = g(180).mapper(200, 400).unwrap();
        assert_eq!(m(0.0, 200.0), (200.0, 400.0));
        let m = g(270).mapper(400, 200).unwrap();
        assert_eq!(m(0.0, 200.0), (0.0, 200.0));
        // A render of another size is refused.
        assert!(g(0).mapper(300, 400).is_err());
    }

    #[test]
    fn a_render_at_the_size_of_the_user_unit_is_placed_by_its_size() {
        // 100 x 200 units of 2 points: a renderer that ignores /UserUnit draws 200 x 400 pixels at
        // 144 dpi, one that follows it 400 x 800. A point of the page lands on the same place of
        // the page in both, turned or not; a size that is neither is refused.
        for rotate in [0, 90, 180, 270] {
            let g = Geometry {
                media: [0.0, 0.0, 100.0, 200.0],
                rotate,
                unit: 2.0,
            };
            let (w, h) = if rotate % 180 == 0 {
                (200, 400)
            } else {
                (400, 200)
            };
            let small = g.mapper(w, h).unwrap();
            let large = g.mapper(w * 2, h * 2).unwrap();
            for (x, y) in [(0.0, 0.0), (72.0, 150.0), (100.0, 200.0)] {
                let (a, b) = (small(x, y), large(x, y));
                assert_eq!(
                    (a.0 * 2.0, a.1 * 2.0),
                    b,
                    "turned {rotate}, point ({x}, {y})"
                );
            }
            assert!(g.mapper(w * 3, h * 3).is_err());
        }
        let one = Geometry {
            media: [0.0, 0.0, 100.0, 200.0],
            rotate: 0,
            unit: 1.0,
        };
        assert!(one.mapper(400, 800).is_err());
    }
}
