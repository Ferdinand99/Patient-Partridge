//! Making pages flat: each named page becomes an image of itself as it is shown (with its
//! annotations and form fields drawn), and nothing else. Its text, drawings, images, annotations,
//! links and the form fields only it shows are gone from the file, not covered.
//!
//! The work, for a document that is changed in place:
//!
//! 1. PDFium draws each page at the resolution asked for (100, 150 or 300 dpi; a page too big for
//!    the limit of a drawing is drawn at a lower one, never below 72 dpi, or the flatten is
//!    refused). The bitmap is asked for in BGRA, with PDFium's reversal of the byte order turned
//!    off, and read as such: the order is set here, never taken from a default. The boxes to burn
//!    are filled into the pixels then, over every pixel whose square meets the box grown by 1 pt
//!    (and one pixel more, for the smoothing of a reader that draws the image). Each page is
//!    compressed as it is drawn, a row at a time, and the memory the work takes is counted before
//!    anything is drawn (see [`memory`]): over [`FLATTEN_MEMORY`], the flatten is refused.
//! 2. The document is written out as a save writes it, and the scrub writes it again (see
//!    [`crate::scrub::apply_flat`]): the places the document is held to and those every scrub
//!    takes, and each flat page with one image as its content and its resources, its boxes and its
//!    rotation as they were, and no annotation; the annotations only those pages listed and the
//!    fields whose every widget was on them go.
//! 3. The result is checked before it takes the place of the document: each flat page must hold
//!    exactly one object, an image of the size drawn, no text and no annotation (read by PDFium),
//!    and the self-check of the result (with the scrub and the burned boxes) must be clean.
//!    Anything else, and nothing changes.
//!
//! A new document of the images of every page (`into_new`) is the one way to a flat copy of an
//! encrypted document (V7): it is built from nothing but the images, so no part of the old file
//! is in it, and it has no password (the app asks the person before).

use partridge_protocol::{
    CheckRegion, CheckSpec, ErrorCode, FlattenReport, FlattenShared, FlattenSpec, RedactResponse,
    ResponseBody, ScrubSet, Verdict, FLATTEN_MIN_DPI, MAX_RENDER_PIXELS, MAX_RENDER_SIDE,
};
use pdfium_render::prelude::*;

use crate::scrub::{self, FlatPage};
use crate::{pages, save, selfcheck, Engine, Failure};

fn failed(message: &str) -> Failure {
    (ErrorCode::FlattenFailed, message.to_string())
}

/// The size of the image of a page `width` by `height` points (as it is shown) at `dpi`.
pub fn pixels(width: f32, height: f32, dpi: u16) -> (u32, u32) {
    let side = |pt: f32| (f64::from(pt) * f64::from(dpi) / 72.0).ceil().max(1.0) as u32;
    (side(width), side(height))
}

/// The resolution a page `width` by `height` points (as it is shown) is drawn at: the one asked
/// for, or the highest lower one whose image is within the limits of a drawing; `None` when even
/// [`FLATTEN_MIN_DPI`] is over them.
pub fn resolution(width: f32, height: f32, asked: u16) -> Option<(u16, u32, u32)> {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    (FLATTEN_MIN_DPI..=asked.max(FLATTEN_MIN_DPI))
        .rev()
        .find_map(|dpi| {
            let (w, h) = pixels(width, height, dpi);
            (w <= MAX_RENDER_SIDE
                && h <= MAX_RENDER_SIDE
                && u64::from(w) * u64::from(h) <= MAX_RENDER_PIXELS)
                .then_some((dpi, w, h))
        })
}

/// The matrix that draws the unit square of an image on the visible box `b` of a page (in its
/// default user space) turned `turns` quarters clockwise, so that the image is upright once the
/// page's rotation is applied: the image of the page as it is shown, put back where it was.
pub fn matrix(b: [f32; 4], turns: u8) -> [f64; 6] {
    let [x0, y0, x1, y1] = b.map(f64::from);
    let (w, h) = (x1 - x0, y1 - y0);
    match turns % 4 {
        0 => [w, 0.0, 0.0, h, x0, y0],
        1 => [0.0, h, -w, 0.0, x1, y0],
        2 => [-w, 0.0, 0.0, -h, x1, y1],
        _ => [0.0, -h, w, 0.0, x0, y1],
    }
}

/// A point of the page's default user space where the page as it is shown has it: from the left
/// and from the bottom of the visible box `b` turned `turns` quarters clockwise.
fn shown(b: [f32; 4], turns: u8, x: f32, y: f32) -> (f32, f32) {
    let [x0, y0, x1, y1] = b;
    match turns % 4 {
        0 => (x - x0, y - y0),
        1 => (y - y0, x1 - x),
        2 => (x1 - x, y1 - y),
        _ => (y1 - y, x - x0),
    }
}

/// The pixels (columns and rows, from the top left, end not included) of an image `w` by `h` of
/// the visible box `b` turned `turns` that the box `r` covers once grown by 1 pt and one pixel:
/// every pixel whose square meets the grown box.
pub fn burned_pixels(b: [f32; 4], turns: u8, w: u32, h: u32, r: [f32; 4]) -> Option<[u32; 4]> {
    let (sw, sh) = if turns.is_multiple_of(2) {
        (b[2] - b[0], b[3] - b[1])
    } else {
        (b[3] - b[1], b[2] - b[0])
    };
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let grown = [r[0] - 1.0, r[1] - 1.0, r[2] + 1.0, r[3] + 1.0];
    let (ax, ay) = shown(b, turns, grown[0], grown[1]);
    let (bx, by) = shown(b, turns, grown[2], grown[3]);
    let (kx, ky) = (f64::from(w) / f64::from(sw), f64::from(h) / f64::from(sh));
    let left = (f64::from(ax.min(bx)) * kx).floor() - 1.0;
    let right = (f64::from(ax.max(bx)) * kx).ceil() + 1.0;
    let top = ((f64::from(sh) - f64::from(ay.max(by))) * ky).floor() - 1.0;
    let bottom = ((f64::from(sh) - f64::from(ay.min(by))) * ky).ceil() + 1.0;
    let clamp = |v: f64, max: u32| v.clamp(0.0, f64::from(max)) as u32;
    let out = [
        clamp(left, w),
        clamp(top, h),
        clamp(right, w),
        clamp(bottom, h),
    ];
    (out[0] < out[2] && out[1] < out[3]).then_some(out)
}

/// Calls `row` with each row (from the top) of the samples of a page drawn in BGRA (`bgra`, four
/// bytes a pixel, rows from the top), with the boxes of `burns` filled, as eight-bit RGB or grey.
fn rows(
    bgra: &[u8],
    w: u32,
    h: u32,
    gray: bool,
    burns: &[([u32; 4], [u8; 3])],
    row: &mut dyn FnMut(&[u8]),
) {
    let per = if gray { 1 } else { 3 };
    if w == 0 {
        return;
    }
    let fills: Vec<([u32; 4], Vec<u8>)> = burns
        .iter()
        .map(|(rect, fill)| {
            let value = if gray {
                vec![luma(fill[0], fill[1], fill[2])]
            } else {
                fill.to_vec()
            };
            (*rect, value)
        })
        .collect();
    let mut line = vec![0u8; w as usize * per];
    for (y, pixels) in bgra
        .chunks_exact(w as usize * 4)
        .take(h as usize)
        .enumerate()
    {
        for (x, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
            // BGRA: blue first, red third (PDFium's own order, which it was told not to reverse).
            let (b, g, r) = (px[0], px[1], px[2]);
            if gray {
                line[x] = luma(r, g, b);
            } else {
                line[x * 3..x * 3 + 3].copy_from_slice(&[r, g, b]);
            }
        }
        let y = y as u32;
        for (rect, value) in &fills {
            if rect[1] <= y && y < rect[3].min(h) {
                for x in rect[0]..rect[2].min(w) {
                    let at = x as usize * per;
                    line[at..at + per].copy_from_slice(value);
                }
            }
        }
        row(&line);
    }
}

/// The samples of a page drawn in BGRA (see [`rows`]), all of them.
pub fn samples(bgra: &[u8], w: u32, h: u32, gray: bool, burns: &[([u32; 4], [u8; 3])]) -> Vec<u8> {
    let per = if gray { 1 } else { 3 };
    let mut out = Vec::with_capacity(w as usize * h as usize * per);
    rows(bgra, w, h, gray, burns, &mut |r| out.extend_from_slice(r));
    out
}

/// The samples of a page drawn in BGRA (see [`rows`]) compressed with Flate, a row at a time: the
/// samples of the page are never held whole.
pub fn compressed(
    bgra: &[u8],
    w: u32,
    h: u32,
    gray: bool,
    burns: &[([u32; 4], [u8; 3])],
) -> Vec<u8> {
    let mut e = scrub::deflater();
    rows(bgra, w, h, gray, burns, &mut |r| {
        // Writing to a vector does not fail.
        let _ = std::io::Write::write_all(&mut e, r);
    });
    e.finish().unwrap_or_default()
}

/// The most memory a flatten plans to take for the images of its pages and the copies of the
/// document it works with (the engine itself may take 3 GiB): a flatten that would need more is
/// refused before anything changes.
pub const FLATTEN_MEMORY: u64 = 2 << 30;

/// What a flatten of pages drawn at these sizes (`(width, height)` in pixels) takes at most of
/// memory, for a document whose serialised bytes are `document` long: the samples of every page
/// (as many bytes compressed, at worst) and what does not grow with the number of pages (see
/// [`fixed`]).
pub fn memory(sizes: &[(u32, u32)], gray: bool, document: u64) -> u64 {
    let per: u64 = if gray { 1 } else { 3 };
    let samples: u64 = sizes
        .iter()
        .map(|&(w, h)| u64::from(w) * u64::from(h) * per)
        .sum();
    samples.saturating_add(fixed(sizes, gray, document))
}

/// What a flatten takes besides the images it holds, counted high: the drawing of the biggest page
/// (PDFium's bitmap and the copy of its bytes); six times the document (PDFium's open document and
/// its caches, twice; its bytes, the objects read from them, the result, and PDFium's reading of
/// the result); and the self-check of the result (the biggest image it inflates, with the data it
/// inflates it from, and a page drawn for the boxes burned, with its copy).
pub fn fixed(sizes: &[(u32, u32)], gray: bool, document: u64) -> u64 {
    let per: u64 = if gray { 1 } else { 3 };
    let biggest = sizes
        .iter()
        .map(|&(w, h)| u64::from(w) * u64::from(h) * per)
        .max()
        .unwrap_or(0)
        .min(crate::selfcheck::MAX_DECODED as u64);
    let check = biggest
        .saturating_mul(2)
        .saturating_add(crate::selfcheck::RENDER_PIXELS as u64 * 8);
    drawing(sizes)
        .saturating_add(document.saturating_mul(6))
        .saturating_add(check)
}

/// What the drawing of the biggest of these pages takes: PDFium's bitmap and the copy of its bytes.
fn drawing(sizes: &[(u32, u32)]) -> u64 {
    sizes
        .iter()
        .map(|&(w, h)| u64::from(w) * u64::from(h) * 8)
        .max()
        .unwrap_or(0)
}

/// Whether a flatten that holds `held` bytes of compressed images (for pages drawn at `sizes`, of a
/// document of `document` bytes) is within [`FLATTEN_MEMORY`]: the images are held until they are
/// written, and written once more into the result, beside what [`fixed`] counts.
pub fn holds(held: u64, sizes: &[(u32, u32)], gray: bool, document: u64) -> bool {
    held.saturating_mul(2)
        .saturating_add(fixed(sizes, gray, document))
        <= FLATTEN_MEMORY
}

fn too_large() -> Failure {
    (
        ErrorCode::FlattenTooLarge,
        "the pages do not fit in the memory a flatten may take at this resolution; make fewer pages flat at once, or choose a lower resolution"
            .to_string(),
    )
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) + 500) / 1000) as u8
}

/// A page drawn for a flatten, and what PDFium tells of it.
pub(crate) struct Drawn {
    pub(crate) flat: FlatPage,
    dpi: u16,
    text: bool,
    links: u32,
    annotations: u32,
    fields: u32,
}

/// How a page is drawn: its place, the resolution and the size of its image, its visible box and
/// its turns.
pub(crate) struct Plan {
    index: u32,
    dpi: u16,
    pub(crate) w: u32,
    pub(crate) h: u32,
    visible: [f32; 4],
    turns: u8,
}

/// How page `index` of `document` is drawn for a flatten.
pub(crate) fn plan(
    document: &PdfDocument<'_>,
    index: u32,
    spec: &FlattenSpec,
) -> Result<Plan, Failure> {
    let page = document
        .pages()
        .get(index as PdfPageIndex)
        .map_err(|_| failed("a page could not be read"))?;
    let visible = pages::visible_box(&page).ok_or_else(|| failed("a page has no box"))?;
    let turns = pages::turns_of(page.rotation().unwrap_or(PdfPageRenderRotation::None));
    let (sw, sh) = if turns.is_multiple_of(2) {
        (visible[2] - visible[0], visible[3] - visible[1])
    } else {
        (visible[3] - visible[1], visible[2] - visible[0])
    };
    let (dpi, w, h) = resolution(sw, sh, spec.dpi).ok_or((
        ErrorCode::FlattenTooLarge,
        "a page is too big to be made flat, even at 72 dpi".to_string(),
    ))?;
    Ok(Plan {
        index,
        dpi,
        w,
        h,
        visible,
        turns,
    })
}

/// Draws a page of `document` for a flatten, as `plan` says.
pub(crate) fn draw(
    document: &PdfDocument<'_>,
    plan: &Plan,
    spec: &FlattenSpec,
    burn: &[CheckRegion],
) -> Result<Drawn, Failure> {
    let Plan {
        index,
        dpi,
        w,
        h,
        visible,
        turns,
    } = *plan;
    let page = document
        .pages()
        .get(index as PdfPageIndex)
        .map_err(|_| failed("a page could not be read"))?;
    let config = PdfRenderConfig::new()
        .set_target_size(w as Pixels, h as Pixels)
        .set_format(PdfBitmapFormat::BGRA)
        .set_reverse_byte_order(false)
        .set_clear_color(PdfColor::WHITE)
        .render_annotations(true)
        .render_form_data(true);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|_| failed("a page could not be drawn"))?;
    if bitmap.width() as u32 != w
        || bitmap.height() as u32 != h
        || bitmap.format().ok() != Some(PdfBitmapFormat::BGRA)
    {
        return Err(failed(
            "a page was drawn at a wrong size or in a wrong format",
        ));
    }
    let bgra = bitmap.as_raw_bytes();
    drop(bitmap);
    if bgra.len() as u64 != u64::from(w) * u64::from(h) * 4 {
        return Err(failed("a page was drawn at a wrong size"));
    }
    let burns: Vec<([u32; 4], [u8; 3])> = burn
        .iter()
        .filter(|r| r.page == index)
        .filter_map(|r| burned_pixels(visible, turns, w, h, r.rect).map(|p| (p, r.fill)))
        .collect();
    let data = compressed(&bgra, w, h, spec.gray, &burns);
    drop(bgra);
    let text = crate::text::page_chars(&page, false)
        .map_err(|_| failed("the text of a page could not be read"))?
        .iter()
        .any(|c| !c.ch.is_whitespace());
    let (mut links, mut annotations, mut fields) = (0, 0, 0);
    for a in page.annotations().iter() {
        match a.annotation_type() {
            PdfPageAnnotationType::Link => links += 1,
            PdfPageAnnotationType::Widget | PdfPageAnnotationType::XfaWidget => fields += 1,
            _ => annotations += 1,
        }
    }
    Ok(Drawn {
        flat: FlatPage {
            index: index as usize,
            width: w,
            height: h,
            gray: spec.gray,
            data,
            matrix: matrix(visible, turns),
        },
        dpi,
        text,
        links,
        annotations,
        fields,
    })
}

/// The size of a user space unit (`/UserUnit`) of each page of `document`, read out of the bytes
/// PDFium writes for it (PDFium itself does not read the key): numbers are never encrypted, so
/// this reads an encrypted document too. 1 for a page without the key; every page 1 when the
/// document cannot be written or its tree cannot be read (then the copy is drawn in default units,
/// as PDFium draws it). A page whose value is not a number from 0.01 to 75 000 refuses the copy
/// ([`ErrorCode::FlattenUserUnit`]): readers take such a page in sizes of their own. The bytes never
/// leave the engine. Also gives the size of the written document (0 when it could not be written).
fn user_units(
    pdfium: &Pdfium,
    document: &PdfDocument<'_>,
    password: Option<&str>,
    count: usize,
    progress: &mut dyn FnMut(u32),
) -> Result<(Vec<f32>, u64), Failure> {
    let Ok(bytes) = save::serialise_clean_in_engine(pdfium, document, password, progress) else {
        return Ok((vec![1.0; count], 0));
    };
    let size = bytes.len() as u64;
    let units = crate::pagetree::read(&bytes, count, false)
        .and_then(|tree| crate::pagetree::user_units(&bytes, &tree))
        .ok()
        .filter(|u| u.len() == count)
        .unwrap_or_else(|| vec![Some(1.0); count]);
    let units = units
        .into_iter()
        .enumerate()
        .map(|(i, u)| {
            u.ok_or((
                ErrorCode::FlattenUserUnit,
                format!(
                    "page {} has a size of its user space unit (/UserUnit) that is not a number from 0.01 to 75000, so no flat copy was made",
                    i + 1
                ),
            ))
        })
        .collect::<Result<Vec<f32>, Failure>>()?;
    Ok((units, size))
}

/// A document of blank pages with these visible boxes, turns and user space units (for a new
/// document of images): built here, from nothing of the old file.
fn blank_document(pages: &[([f32; 4], u8, f32)]) -> Vec<u8> {
    let mut objs: Vec<String> = Vec::new();
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 3 + 2 * i))
        .collect();
    objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_owned());
    objs.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        pages.len()
    ));
    for (i, (b, turns, unit)) in pages.iter().enumerate() {
        let unit = if *unit != 1.0 {
            format!(" /UserUnit {unit}")
        } else {
            String::new()
        };
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{} {} {} {}] /Rotate {}{unit} /Resources << >> /Contents {} 0 R >>",
            b[0],
            b[1],
            b[2],
            b[3],
            u32::from(*turns % 4) * 90,
            4 + 2 * i
        ));
        objs.push("<< /Length 0 >>\nstream\n\nendstream".to_owned());
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// The check of a flattened file: each flat page holds one object, an image of the size drawn, no
/// text and no annotation, as PDFium reads it.
pub fn check_flat(pdfium: &Pdfium, bytes: &[u8], flats: &[FlatPage]) -> Result<(), Failure> {
    let doc = pdfium
        .load_pdf_from_byte_slice(bytes, None)
        .map_err(|_| failed("the flat document could not be read back"))?;
    let list = doc.pages();
    for f in flats {
        let page = list
            .get(f.index as PdfPageIndex)
            .map_err(|_| failed("a flat page could not be read back"))?;
        let objects = page.objects();
        if objects.len() != 1 {
            return Err(failed("a flat page holds more than its image"));
        }
        let object = objects
            .get(0)
            .map_err(|_| failed("a flat page could not be read back"))?;
        let Some(image) = object.as_image_object() else {
            return Err(failed("a flat page holds something that is not its image"));
        };
        let size = (image.width().ok(), image.height().ok());
        if size != (Some(f.width as Pixels), Some(f.height as Pixels)) {
            return Err(failed("the image of a flat page is not the one drawn"));
        }
        if !page.annotations().is_empty() {
            return Err(failed("a flat page still has an annotation"));
        }
        let chars = crate::text::page_chars(&page, false)
            .map_err(|_| failed("the text of a flat page could not be read"))?;
        if !chars.is_empty() {
            return Err(failed("a flat page still has text"));
        }
    }
    Ok(())
}

/// Makes the pages of `spec` flat in document `doc` (see the module).
pub(crate) fn run(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    doc: u32,
    spec: FlattenSpec,
    progress: &mut dyn FnMut(u32),
) -> Result<ResponseBody, Failure> {
    if !spec.is_valid() {
        return Err((
            ErrorCode::InvalidRequest,
            "the pages, the resolution or the boxes to make flat cannot be used".to_string(),
        ));
    }
    let document = engine.document(doc)?;
    crate::pages::content_writable(document, ErrorCode::FlattenFailed)?;
    let count = document.pages().len() as u32;
    let indices: Vec<u32> = if spec.into_new {
        (0..count).collect()
    } else {
        spec.pages.clone()
    };
    if indices.iter().any(|p| *p >= count) || spec.burn.iter().any(|r| r.page >= count) {
        return Err((
            ErrorCode::PageOutOfRange,
            "a page to make flat does not exist".to_string(),
        ));
    }
    if !spec.into_new && save::security_revision(document) != 0 {
        return Err((
            ErrorCode::ScrubEncrypted,
            "the document is encrypted, so its pages cannot be made flat in it; make a flat copy instead"
                .to_string(),
        ));
    }
    #[cfg(debug_assertions)]
    let skip_burn = std::mem::take(&mut engine.skip_burn);
    #[cfg(not(debug_assertions))]
    let skip_burn = false;
    let burn: &[CheckRegion] = if skip_burn { &[] } else { &spec.burn };
    engine.check_source(progress)?;
    let document = engine.document(doc)?;
    let plans = indices
        .iter()
        .map(|&i| plan(document, i, &spec))
        .collect::<Result<Vec<Plan>, Failure>>()?;
    // The document the pages are written into: the document itself as a save writes it, or (for
    // a new document of images) blank pages of the same boxes, turns and units.
    let password = engine.passwords.get(&doc).map(|s| s.0.as_str());
    let (bytes, size) = if spec.into_new {
        let (units, size) = user_units(pdfium, document, password, count as usize, progress)?;
        let boxes: Vec<([f32; 4], u8, f32)> = plans
            .iter()
            .map(|p| (p.visible, p.turns, units[p.index as usize]))
            .collect();
        (blank_document(&boxes), size)
    } else {
        let bytes = save::serialise_clean(pdfium, document, password, progress)?;
        engine.check_source(progress)?;
        let size = bytes.len() as u64;
        (bytes, size)
    };
    // The memory the work takes, before anything is drawn: the samples of every page at worst,
    // the biggest drawing, and the copies of the document.
    let sizes: Vec<(u32, u32)> = plans.iter().map(|p| (p.w, p.h)).collect();
    if memory(&sizes, spec.gray, size) > FLATTEN_MEMORY {
        return Err(too_large());
    }
    let document = engine.document(doc)?;
    let mut drawn: Vec<Drawn> = Vec::with_capacity(plans.len());
    let mut held: u64 = 0;
    for (done, p) in plans.iter().enumerate() {
        let d = draw(document, p, &spec, burn)?;
        // The images are held until they are written, and written once more into the result.
        held += d.flat.data.len() as u64;
        if !holds(held, &sizes, spec.gray, size) {
            return Err(too_large());
        }
        drawn.push(d);
        progress(done as u32 + 1);
    }
    let mut report = FlattenReport {
        pages: drawn.len() as u32,
        lowest_dpi: spec.dpi,
        ..FlattenReport::default()
    };
    for d in &drawn {
        report.lowered += u32::from(d.dpi < spec.dpi);
        report.lowest_dpi = report.lowest_dpi.min(d.dpi);
        report.text_pages += u32::from(d.text);
        report.links += d.links;
        report.annotations += d.annotations;
        report.fields += d.fields;
    }
    let mut flats: Vec<FlatPage> = drawn.into_iter().map(|d| d.flat).collect();
    let set = engine
        .scrubs
        .get(&doc)
        .copied()
        .unwrap_or_default()
        .union(ScrubSet::REQUIRED);
    let flat = scrub::apply_flat_with(
        &bytes,
        set,
        &flats,
        Some(count as usize),
        spec.drop_shared,
        progress,
    );
    let (out, scrubbed, drops) = match flat {
        Ok(done) => done,
        // Pages that stay (or annotations on them) draw what the pages drew: nothing changes, and
        // the answer names them, so that they can be made flat too (or the annotations go).
        Err(scrub::ScrubError::Shared {
            pages,
            annotation_pages,
        }) => {
            return Ok(ResponseBody::Redact(RedactResponse::FlattenShared(
                FlattenShared {
                    pages,
                    annotation_pages,
                },
            )))
        }
        // What the scrub that comes with a flatten cannot make checkable is outside the pages
        // (they are images now): removing hidden data first takes it out.
        Err(scrub::ScrubError::Unchecked(_)) => {
            return Err((
                ErrorCode::FlattenNeedsScrub,
                "the document holds something outside its pages that the check does not read; remove hidden data first, then make the pages flat"
                    .to_string(),
            ))
        }
        Err(e) => return Err(e.into_failure()),
    };
    let set = if drops.structure {
        set.union(ScrubSet::STRUCTURE)
    } else {
        set
    };
    report.structure = drops.structure;
    report.annotations += drops.shared;
    drop(bytes);
    // The images are in the result now; the check needs only their sizes.
    for f in &mut flats {
        f.data = Vec::new();
    }
    check_flat(pdfium, &out, &flats)?;
    let check = CheckSpec {
        scrub: set,
        needles: Vec::new(),
        regions: spec.burn.clone(),
    };
    if selfcheck::check(pdfium, &out, &check, progress) != Verdict::Clean {
        return Err(failed("the flat pages did not pass the check"));
    }
    drop(flats);
    pages::replace_document(engine, pdfium, doc, None, out)?;
    if spec.into_new {
        engine.passwords.remove(&doc);
    }
    engine.tools.entry(doc).or_default().forget_snapshots();
    engine.annots.remove(&doc);
    engine.author_bytes.remove(&doc);
    engine.fill_snapshots.remove(&doc);
    engine.scrubs.insert(doc, set);
    report.scrub = scrubbed;
    Ok(ResponseBody::Redact(RedactResponse::Flattened(report)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resolution_is_the_one_asked_until_the_limit_and_never_below_72() {
        // A4 at 150 dpi.
        assert_eq!(resolution(595.0, 842.0, 150), Some((150, 1240, 1755)));
        // A giant page (about 1 m by 1 m): lowered to what fits.
        assert_eq!(resolution(3000.0, 3000.0, 300), Some((117, 4875, 4875)));
        // Too big even at 72 dpi: refused.
        assert_eq!(resolution(6000.0, 6000.0, 150), None);
        assert_eq!(resolution(240_000.0, 10.0, 150), None);
        assert_eq!(resolution(0.0, 10.0, 150), None);
        assert_eq!(resolution(f32::NAN, 10.0, 150), None);
    }

    #[test]
    fn the_image_is_put_back_where_the_page_was_for_every_rotation() {
        let b = [10.0, 20.0, 110.0, 220.0];
        // Each corner (s, t) of the image lands on the point of the page that is shown there.
        let at =
            |m: [f64; 6], s: f64, t: f64| (m[0] * s + m[2] * t + m[4], m[1] * s + m[3] * t + m[5]);
        for turns in 0..4u8 {
            let m = matrix(b, turns);
            let (sw, sh) = if turns.is_multiple_of(2) {
                (100.0, 200.0)
            } else {
                (200.0, 100.0)
            };
            for (s, t) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let (x, y) = at(m, s, t);
                let (dx, dy) = shown(b, turns, x as f32, y as f32);
                assert!((f64::from(dx) - s * sw).abs() < 1e-3, "{turns} {s} {t}");
                assert!((f64::from(dy) - t * sh).abs() < 1e-3, "{turns} {s} {t}");
            }
        }
    }

    #[test]
    fn a_burned_box_covers_every_pixel_it_meets_and_a_margin() {
        // A page of 100 by 100 points at 72 dpi: one pixel a point.
        let b = [0.0, 0.0, 100.0, 100.0];
        // Grown by 1 pt: x 9..21, y 79..91 (from the top 9..21), and one pixel more each way.
        assert_eq!(
            burned_pixels(b, 0, 100, 100, [10.0, 80.0, 20.0, 90.0]),
            Some([8, 8, 22, 22])
        );
        // Clamped to the image.
        assert_eq!(
            burned_pixels(b, 0, 100, 100, [-50.0, -50.0, 5.0, 5.0]),
            Some([0, 93, 7, 100])
        );
        // Off the page: nothing.
        assert_eq!(
            burned_pixels(b, 0, 100, 100, [200.0, 200.0, 300.0, 300.0]),
            None
        );
        // A page turned a quarter: a box at the bottom left of the page in user space shows at
        // the top left.
        assert_eq!(
            burned_pixels([0.0, 0.0, 100.0, 50.0], 1, 50, 100, [0.0, 0.0, 10.0, 10.0]),
            Some([0, 0, 12, 12])
        );
    }

    #[test]
    fn the_memory_of_a_flatten_counts_every_page_the_biggest_drawing_and_the_document() {
        // The self-check draws a page of up to 16 million pixels for the burned boxes, with its copy.
        let render = 16_000_000 * 8;
        // One A4 page at 300 dpi in colour: its samples, PDFium's bitmap and its copy, and its
        // samples twice more for the self-check that inflates its image.
        let a4 = (2481, 3508);
        let px = 2481 * 3508;
        assert_eq!(memory(&[a4], false, 0), px * (3 + 8 + 6) + render);
        assert_eq!(memory(&[a4], true, 0), px * (1 + 8 + 2) + render);
        // Six copies of the document: PDFium's open document (twice), its bytes, what is read
        // of them, the result and PDFium's reading of it.
        assert_eq!(
            memory(&[a4, (10, 10)], true, 1000),
            px * 11 + 100 + 6000 + render
        );
        // About 70 such pages fit; a hundred do not.
        assert!(memory(&vec![a4; 70], false, 1 << 20) <= FLATTEN_MEMORY);
        assert!(memory(&vec![a4; 73], false, 0) > FLATTEN_MEMORY);
        assert!(memory(&[], false, u64::MAX) > FLATTEN_MEMORY);
        // The image the self-check inflates is counted up to the most it inflates.
        let huge = (100_000, 100_000);
        assert_eq!(
            fixed(&[huge], false, 0),
            100_000 * 100_000 * 8 + 2 * crate::selfcheck::MAX_DECODED as u64 + render
        );
    }

    #[test]
    fn the_images_held_count_twice_beside_the_rest() {
        let a4 = [(2481, 3508)];
        let rest = fixed(&a4, false, 1 << 20);
        let room = (FLATTEN_MEMORY - rest) / 2;
        assert!(holds(room, &a4, false, 1 << 20));
        assert!(!holds(room + 1, &a4, false, 1 << 20));
        // A big document leaves less room.
        assert!(!holds(room, &a4, false, 2 << 20));
        assert!(!holds(u64::MAX, &[], false, 0));
    }

    #[test]
    fn a_page_is_compressed_row_by_row_into_its_samples() {
        use std::io::Read;
        // Two rows of two pixels, a burned box over the second row.
        let bgra = [0, 0, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255, 9, 9, 9, 255];
        for gray in [false, true] {
            let burns = [([0, 1, 2, 2], [7, 7, 7])];
            let expected = samples(&bgra, 2, 2, gray, &burns);
            let mut inflated = Vec::new();
            flate2::read::ZlibDecoder::new(compressed(&bgra, 2, 2, gray, &burns).as_slice())
                .read_to_end(&mut inflated)
                .unwrap();
            assert_eq!(inflated, expected);
        }
        assert_eq!(
            samples(&bgra, 2, 2, false, &[([0, 1, 2, 2], [7, 7, 7])]),
            vec![255, 0, 0, 0, 0, 255, 7, 7, 7, 7, 7, 7]
        );
    }

    #[test]
    fn samples_are_read_in_bgra_and_written_in_rgb() {
        // One red pixel and one blue one, as PDFium writes BGRA.
        let bgra = [0, 0, 255, 255, 255, 0, 0, 255];
        assert_eq!(samples(&bgra, 2, 1, false, &[]), vec![255, 0, 0, 0, 0, 255]);
        assert_eq!(samples(&bgra, 2, 1, true, &[]), vec![76, 29]);
        // A burned box over the second pixel, in black.
        assert_eq!(
            samples(&bgra, 2, 1, false, &[([1, 0, 2, 1], [0, 0, 0])]),
            vec![255, 0, 0, 0, 0, 0]
        );
    }
}
