//! The picture tools: move, resize, delete and replace the pictures of a page.
//!
//! PDFium makes the change (see [`image`]); this module decides whether it may be made, and
//! whether it did what was asked and nothing more. Nothing a picture tool does is believed:
//!
//! 1. A request names a picture by its place in the list of the objects of its page and by a
//!    token made from what the picture is (see the protocol). Both must still be true.
//! 2. Before the change the page is described (`changecheck`: every object with its place, its
//!    matrix, its colours and a digest of its data, every annotation), and after it the page is
//!    loaded again from the content PDFium wrote, and described again. [`changecheck::diff`] must
//!    find the picture the request named, wherever it is now, and nothing else different. On top of
//!    that the picture itself is read and held to what was asked: the same data (a move or a
//!    resize does not touch it), the box that was asked for, the same make of clip; a
//!    replacement holds the bytes that were sent, without the extras of the file, in a box inside the old one.
//! 3. A change that did more than it was asked to is taken back. A move or a resize is put back
//!    by the opposite change, and the page is described a third time to see that it is as it was.
//!    A delete or a replacement is put back from a copy of the document made before the change
//!    (the same copy that takes the change back for the reader), and so a document that is too
//!    big to keep a copy of is not changed at all. When a change cannot be taken back, the
//!    document is marked (the same mark as a form fill that did more than it should have): it takes
//!    no more changes of its own kind, and may be written to a new file but not over the original.
//!
//! A JPEG that replaces a picture arrives in pieces and is held in memory until it is whole. It is
//! checked ([`jpeg::check`]) before PDFium sees a byte of it: its header must say a size within a
//! drawing's limits, grey or colour, baseline or progressive, with one start of frame.

pub mod image;
pub mod jpeg;

use std::collections::HashMap;

use partridge_protocol::{
    object_ability, EditRequest, EditResponse, ErrorCode, ObjectInfo, ResponseBody,
    MAX_REPLACE_BYTES, MAX_SAVE_CHUNK,
};
use pdfium_render::prelude::*;

use crate::changecheck::{self, Expect, Item, Pages, Scope, Snapshot};
use crate::{fail, pages, Engine, Failure};

/// A JPEG on its way, for the picture at `index` of `page` (the one with `token`).
pub(crate) struct Upload {
    page: u32,
    index: u32,
    token: u64,
    size: usize,
    bytes: Vec<u8>,
}

/// What a test makes the next change do besides what it was asked to, to see that the check
/// catches it (test builds only).
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spoil {
    /// Another object of the page is moved a little.
    MoveOther,
    /// Another object of the page is taken off.
    DeleteOther,
    /// The picture itself is moved a little further than it was asked to be.
    MoveTarget,
}

#[cfg(debug_assertions)]
static SPOIL: std::sync::Mutex<Option<Spoil>> = std::sync::Mutex::new(None);

/// Test builds only: the next change to a picture does more than it was asked to.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn spoil_next_for_tests(spoil: Spoil) {
    *SPOIL.lock().unwrap_or_else(|e| e.into_inner()) = Some(spoil);
}

#[cfg(debug_assertions)]
fn spoiled(document: &PdfDocument<'_>, page: u32, index: u32) {
    let taken = SPOIL.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(spoil) = taken {
        image::spoil(document, page, index, spoil);
    }
}

#[cfg(not(debug_assertions))]
fn spoiled(_document: &PdfDocument<'_>, _page: u32, _index: u32) {}

pub(crate) fn handle(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    request: EditRequest,
    progress: &mut dyn FnMut(u32),
) -> Result<ResponseBody, Failure> {
    let response = match request {
        EditRequest::ListObjects { doc, page } => list(engine, doc, page)?,
        EditRequest::MoveImage {
            doc,
            page,
            index,
            token,
            dx,
            dy,
        } => place(engine, doc, page, index, token, Op::Move(dx, dy))?,
        EditRequest::ResizeImage {
            doc,
            page,
            index,
            token,
            rect,
        } => place(engine, doc, page, index, token, Op::Resize(rect))?,
        EditRequest::DeleteObject {
            doc,
            page,
            index,
            token,
        } => delete(engine, pdfium, doc, page, index, token, progress)?,
        EditRequest::ReplaceImageBegin {
            doc,
            page,
            index,
            token,
            size,
        } => begin(engine, doc, page, index, token, size)?,
        EditRequest::ReplaceImageChunk { doc, offset, data } => chunk(engine, doc, offset, data)?,
        EditRequest::ReplaceImageEnd { doc } => end(engine, pdfium, doc, progress)?,
        EditRequest::ReplaceImageAbort { doc } => {
            engine.document(doc)?;
            engine.edit_uploads.remove(&doc);
            EditResponse::ReplaceReady
        }
    };
    Ok(ResponseBody::Edit(response))
}

/// The pictures of a page. A document that does not allow its pages to be changed lists them with
/// nothing that can be done.
fn list(engine: &Engine, doc: u32, page: u32) -> Result<EditResponse, Failure> {
    let document = engine.document(doc)?;
    page_in_range(document, page)?;
    let abilities = if pages::may_modify(document) && !engine.unexpected.contains(&doc) {
        object_ability::ALL
    } else {
        0
    };
    let items = image::list(document, page, abilities)?;
    engine.refuse_if_changed()?;
    Ok(EditResponse::Objects { items })
}

fn page_in_range(document: &PdfDocument<'_>, page: u32) -> Result<(), Failure> {
    if page >= u32::try_from(document.pages().len()).unwrap_or(0) {
        return fail(ErrorCode::PageOutOfRange, "no such page");
    }
    Ok(())
}

/// The document may be changed: it is open, nothing holds its bytes, its permissions allow it, it
/// has not taken a change it was not asked for, and the page is there.
fn ready(engine: &Engine, doc: u32, page: u32) -> Result<(), Failure> {
    pages::designer_ready(engine, doc)?;
    if engine.unexpected.contains(&doc) {
        return fail(
            ErrorCode::EditRefused,
            "an earlier change of this document did more than it was asked to, so no more pictures are changed; save a copy to keep the work",
        );
    }
    page_in_range(engine.document(doc)?, page)
}

/// The page with all of its objects and annotations, as the check compares them.
fn describe(document: &PdfDocument<'_>, page: u32) -> Result<Snapshot, String> {
    changecheck::snapshot(document, &Scope::everything(Pages::These(vec![page])))
        .map_err(|why| why.to_string())
}

fn unreadable(why: &str) -> Failure {
    (
        ErrorCode::EditRefused,
        format!(
            "the page could not be read to check the change ({why}), so the picture was not changed"
        ),
    )
}

// ---- move and resize ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Op {
    /// By this much on the drawn page.
    Move(f32, f32),
    /// Into this box on the drawn page.
    Resize([f32; 4]),
}

/// Whether the box of a picture is where a change put it, to the rounding of the numbers a page
/// holds (they are `f32`, and the coordinates of a page can be a million points).
fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() <= 0.05 + 2.0e-6 * b.abs()
}

fn bounds_near(a: [f32; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| near(*x, y))
}

fn place(
    engine: &mut Engine,
    doc: u32,
    page: u32,
    index: u32,
    token: u64,
    op: Op,
) -> Result<EditResponse, Failure> {
    if let Op::Resize(rect) = op {
        if !(rect[0] < rect[2] && rect[1] < rect[3]) {
            return fail(
                ErrorCode::EditRefused,
                "the new box of the picture is not a box",
            );
        }
    }
    ready(engine, doc, page)?;
    engine.edit_uploads.remove(&doc);
    let verdict = {
        let document = engine.document(doc)?;
        let frame = image::frame_of(document, page)?;
        let change = match op {
            Op::Move(dx, dy) => {
                image::Change::Move(frame.page_vector(f64::from(dx), f64::from(dy)))
            }
            Op::Resize(rect) => image::Change::Place(frame.page_rect(rect)),
        };
        let before = describe(document, page).map_err(|why| unreadable(&why))?;
        let old = image::change(document, page, index, token, change)?;
        spoiled(document, page, index);
        let expected = image::expected_bounds(change, old.bounds)?;
        match check_placed(document, page, index, &before, &old, expected) {
            Ok(item) => return Ok(EditResponse::Changed { item }),
            Err(what) => {
                // Taken back: the picture gets the matrix it had, and the page is described again.
                let back = image::put_back(document, page, index, &old, change);
                let exact =
                    back.is_ok() && check_restored(document, page, index, &before, &old).is_ok();
                (what, exact)
            }
        }
    };
    let (what, exact) = verdict;
    if exact {
        fail(
            ErrorCode::EditUnexpected,
            format!("the change did more than it was asked to ({what}), so it was taken back"),
        )
    } else {
        let words = format!(
            "changing the picture did more than it was asked to ({what}), and could not be taken back"
        );
        match engine.keep_unexpected(doc, words) {
            Err(failure) => Err(failure),
            Ok(_) => fail(ErrorCode::Internal, "the document was not marked"),
        }
    }
}

/// The page after a move or a resize: nothing differs but the picture, which is where it was
/// meant to be and is the same picture.
fn check_placed(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    before: &Snapshot,
    old: &image::Image,
    expected: [f64; 4],
) -> Result<ObjectInfo, String> {
    let after = describe(document, page)
        .map_err(|why| format!("the page could not be read again: {why}"))?;
    let target = Item::Object { page, index };
    if let Some(d) = changecheck::diff(before, &after, &Expect::Replaced(target))
        .into_iter()
        .next()
    {
        return Err(d.to_string());
    }
    let (now, info) = image::read(document, page, index).map_err(|(_, why)| why)?;
    same_picture_in(old, &now, expected)?;
    Ok(info)
}

/// Whether the picture after a move or a resize is the picture it was (the same data, the same make
/// of clip), in the box it was put in.
fn same_picture_in(
    old: &image::Image,
    now: &image::Image,
    expected: [f64; 4],
) -> Result<(), String> {
    if now.data != old.data
        || now.data_len != old.data_len
        || now.pixels != old.pixels
        || now.format != old.format
    {
        return Err("the picture itself changed".to_string());
    }
    if now.clip_shape != old.clip_shape {
        return Err("the clip of the picture changed".to_string());
    }
    if !bounds_near(now.bounds, expected) {
        return Err("the picture is not where it was put".to_string());
    }
    Ok(())
}

/// Whether a replacement is the JPEG that was handed over (`sent`, with the size its header says),
/// drawn inside the box of the old picture.
fn is_what_was_sent(
    now: &image::Image,
    sent: &[u8],
    size: [u32; 2],
    old_bounds: [f32; 4],
) -> Result<(), &'static str> {
    if now.data != image::sha_of(sent)
        || now.data_len != sent.len()
        || now.pixels != size
        || now.format != partridge_protocol::ImageFormat::Jpeg
    {
        return Err("the new picture is not the one that was sent");
    }
    let old_box = old_bounds.map(f64::from);
    let slack = |v: f64| 0.05 + 2.0e-6 * v.abs();
    let inside = f64::from(now.bounds[0]) >= old_box[0] - slack(old_box[0])
        && f64::from(now.bounds[1]) >= old_box[1] - slack(old_box[1])
        && f64::from(now.bounds[2]) <= old_box[2] + slack(old_box[2])
        && f64::from(now.bounds[3]) <= old_box[3] + slack(old_box[3]);
    if !inside {
        return Err("the new picture is not inside the box of the old one");
    }
    Ok(())
}

/// The page after a change was taken back: nothing differs from before but the numbers of the
/// picture's own matrix, which is the one it had.
fn check_restored(
    document: &PdfDocument<'_>,
    page: u32,
    index: u32,
    before: &Snapshot,
    old: &image::Image,
) -> Result<(), String> {
    let after = describe(document, page)?;
    let target = Item::Object { page, index };
    if let Some(d) = changecheck::diff(before, &after, &Expect::Replaced(target))
        .into_iter()
        .next()
    {
        return Err(d.to_string());
    }
    let (now, _) = image::read(document, page, index).map_err(|(_, why)| why)?;
    let back = old.bounds.map(f64::from);
    if now.data != old.data || now.pixels != old.pixels || !bounds_near(now.bounds, back) {
        return Err("the picture is not as it was".to_string());
    }
    Ok(())
}

// ---- delete ------------------------------------------------------------------------------------

fn delete(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    doc: u32,
    page: u32,
    index: u32,
    token: u64,
    progress: &mut dyn FnMut(u32),
) -> Result<EditResponse, Failure> {
    ready(engine, doc, page)?;
    engine.edit_uploads.remove(&doc);
    // The picture is looked at before anything is kept or changed, so that a stale request costs
    // nothing.
    image::verify(engine.document(doc)?, page, index, token)?;
    let snapshot = copy_for_undo(engine, doc, progress)?;
    let outcome = (|| -> Result<(), Failure> {
        let document = engine.document(doc)?;
        let before = describe(document, page).map_err(|why| unreadable(&why))?;
        image::delete(document, page, index, token)?;
        spoiled(document, page, index);
        let after = describe(document, page)
            .map_err(|why| deviation(&format!("the page could not be read again: {why}")))?;
        let removed = Expect::Removed([Item::Object { page, index }].into_iter().collect());
        match changecheck::diff(&before, &after, &removed)
            .into_iter()
            .next()
        {
            Some(d) => Err(deviation(&d.to_string())),
            None => Ok(()),
        }
    })();
    match outcome {
        Ok(()) => Ok(EditResponse::Removed { snapshot }),
        Err(failure) => Err(put_back_from_copy(engine, pdfium, doc, snapshot, failure)),
    }
}

/// The failure that says a change did more than it was asked to and was taken back.
fn deviation(what: &str) -> Failure {
    (
        ErrorCode::EditUnexpected,
        format!("the change did more than it was asked to ({what}), so it was taken back"),
    )
}

/// A copy of the document before a delete or a replacement, which takes it back for the reader and
/// for the engine when the change goes wrong. A document too big to keep a copy of is not changed.
fn copy_for_undo(
    engine: &mut Engine,
    doc: u32,
    progress: &mut dyn FnMut(u32),
) -> Result<u32, Failure> {
    let snapshot = pages::take_snapshot(engine, doc, progress)?;
    if snapshot == 0 {
        return fail(
            ErrorCode::EditRefused,
            "the document is too big for this change to be taken back, so the picture was not changed",
        );
    }
    Ok(snapshot)
}

/// A change went wrong after the copy was made: the document is put back from it. A change that
/// was refused before anything was touched leaves the document as it is, and the copy is let go of.
fn put_back_from_copy(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    doc: u32,
    snapshot: u32,
    failure: Failure,
) -> Failure {
    // The form environment holds the handle of the document it was made for; it goes first.
    engine.forms.remove(&doc);
    let failure = pages::recover(engine, pdfium, doc, snapshot, failure);
    if engine.docs.contains_key(&doc) {
        pages::forget_snapshot(engine, doc, snapshot);
    }
    failure
}

// ---- replace -----------------------------------------------------------------------------------

fn begin(
    engine: &mut Engine,
    doc: u32,
    page: u32,
    index: u32,
    token: u64,
    size: u32,
) -> Result<EditResponse, Failure> {
    ready(engine, doc, page)?;
    engine.edit_uploads.remove(&doc);
    let size = size as usize;
    if size == 0 || size > MAX_REPLACE_BYTES {
        return fail(
            ErrorCode::EditRefused,
            jpeg::Refusal::TooLarge.words().to_string(),
        );
    }
    // The picture is looked at now, so that a file of 64 MiB is not sent for a picture that is not
    // there.
    image::verify(engine.document(doc)?, page, index, token)?;
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        return fail(ErrorCode::EditRefused, "no memory for the picture");
    }
    engine.edit_uploads.insert(
        doc,
        Upload {
            page,
            index,
            token,
            size,
            bytes,
        },
    );
    Ok(EditResponse::ReplaceReady)
}

fn chunk(
    engine: &mut Engine,
    doc: u32,
    offset: u32,
    data: Vec<u8>,
) -> Result<EditResponse, Failure> {
    engine.document(doc)?;
    if data.len() > MAX_SAVE_CHUNK {
        return fail(ErrorCode::InvalidRequest, "the piece is too long");
    }
    let Some(upload) = engine.edit_uploads.get_mut(&doc) else {
        return fail(ErrorCode::InvalidRequest, "no replacement is under way");
    };
    if offset as usize != upload.bytes.len() {
        engine.edit_uploads.remove(&doc);
        return fail(ErrorCode::InvalidRequest, "the piece is not the next one");
    }
    if upload.bytes.len() + data.len() > upload.size {
        engine.edit_uploads.remove(&doc);
        return fail(
            ErrorCode::InvalidRequest,
            "the pieces are more than the size that was announced",
        );
    }
    upload.bytes.extend_from_slice(&data);
    Ok(EditResponse::ReplaceAck {
        received: upload.bytes.len() as u32,
    })
}

fn end(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    doc: u32,
    progress: &mut dyn FnMut(u32),
) -> Result<EditResponse, Failure> {
    engine.document(doc)?;
    let Some(upload) = engine.edit_uploads.remove(&doc) else {
        return fail(ErrorCode::InvalidRequest, "no replacement is under way");
    };
    ready(engine, doc, upload.page)?;
    if upload.bytes.len() != upload.size {
        return fail(
            ErrorCode::InvalidRequest,
            "the picture did not arrive whole",
        );
    }
    let (info, clean) = match jpeg::check_and_clean(&upload.bytes) {
        Ok(checked) => checked,
        Err(why) => return fail(ErrorCode::EditRefused, why.words().to_string()),
    };
    let (page, index, token) = (upload.page, upload.index, upload.token);
    image::verify(engine.document(doc)?, page, index, token)?;
    let snapshot = copy_for_undo(engine, doc, progress)?;
    let outcome = (|| -> Result<ObjectInfo, Failure> {
        let document = engine.document(doc)?;
        let before = describe(document, page).map_err(|why| unreadable(&why))?;
        let replaced = image::replace(
            document,
            page,
            index,
            token,
            &clean,
            [info.width, info.height],
        )?;
        spoiled(document, page, index);
        let after = describe(document, page)
            .map_err(|why| deviation(&format!("the page could not be read again: {why}")))?;
        let target = Expect::Replaced(Item::Object { page, index });
        if let Some(d) = changecheck::diff(&before, &after, &target)
            .into_iter()
            .next()
        {
            return Err(deviation(&d.to_string()));
        }
        let (now, item) = image::read(document, page, index).map_err(|(_, why)| deviation(&why))?;
        // The new picture is the JPEG that was sent (without the extras the check took out of it), stored
        // as it was handed over, with the size its header says, drawn inside the box of the old one.
        is_what_was_sent(&now, &clean, [info.width, info.height], replaced.bounds)
            .map_err(deviation)?;
        Ok(item)
    })();
    match outcome {
        Ok(item) => Ok(EditResponse::Replaced { item, snapshot }),
        Err(failure) => Err(put_back_from_copy(engine, pdfium, doc, snapshot, failure)),
    }
}

/// What the engine keeps of the pictures of a document: the JPEG on its way.
pub(crate) type Uploads = HashMap<u32, Upload>;

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_protocol::ImageFormat;

    fn picture(data: &[u8], size: [u32; 2], bounds: [f32; 4]) -> image::Image {
        image::Image {
            index: 1,
            matrix: [100.0, 0.0, 0.0, 50.0, 10.0, 20.0],
            bounds,
            pixels: size,
            format: ImageFormat::Jpeg,
            data_len: data.len(),
            data: image::sha_of(data),
            clip: [1; 32],
            clip_shape: [2; 32],
        }
    }

    #[test]
    fn a_moved_picture_is_the_same_picture_in_the_box_it_was_put_in() {
        let old = picture(b"data", [64, 32], [10.0, 20.0, 110.0, 70.0]);
        let moved_to = [15.0, 25.0, 115.0, 75.0];
        let now = picture(b"data", [64, 32], [15.0, 25.0, 115.0, 75.0]);
        assert_eq!(same_picture_in(&old, &now, moved_to), Ok(()));
        // The data, its length, its size, its format and the make of its clip each count.
        let mut other = now.clone();
        other.data = image::sha_of(b"other");
        assert!(same_picture_in(&old, &other, moved_to).is_err());
        let mut other = now.clone();
        other.data_len += 1;
        assert!(same_picture_in(&old, &other, moved_to).is_err());
        let mut other = now.clone();
        other.pixels = [64, 33];
        assert!(same_picture_in(&old, &other, moved_to).is_err());
        let mut other = now.clone();
        other.format = ImageFormat::Flate;
        assert!(same_picture_in(&old, &other, moved_to).is_err());
        let mut other = now.clone();
        other.clip_shape = [3; 32];
        assert_eq!(
            same_picture_in(&old, &other, moved_to),
            Err("the clip of the picture changed".to_string())
        );
        // A clip that moved with the picture has other numbers and the same make.
        let mut other = now.clone();
        other.clip = [9; 32];
        assert_eq!(same_picture_in(&old, &other, moved_to), Ok(()));
        // The box: to the rounding of the numbers a page holds, not further.
        assert!(same_picture_in(&old, &now, [15.04, 25.0, 115.0, 75.0]).is_ok());
        assert!(same_picture_in(&old, &now, [15.5, 25.0, 115.0, 75.0]).is_err());
        assert!(same_picture_in(&old, &now, [15.0, 25.0, 115.0, 75.5]).is_err());
    }

    #[test]
    fn a_replacement_is_the_file_that_was_sent_inside_the_box_of_the_old_picture() {
        let jpeg = b"the file".to_vec();
        let old_box = [100.0, 100.0, 300.0, 200.0];
        let fits = picture(&jpeg, [48, 32], [125.0, 100.0, 275.0, 200.0]);
        assert_eq!(is_what_was_sent(&fits, &jpeg, [48, 32], old_box), Ok(()));
        // What was stored must be what was sent, with its size, as a JPEG.
        assert!(is_what_was_sent(&fits, b"THE FILE", [48, 32], old_box).is_err());
        assert!(is_what_was_sent(&fits, &jpeg, [48, 33], old_box).is_err());
        let mut other = fits.clone();
        other.format = ImageFormat::Flate;
        assert!(is_what_was_sent(&other, &jpeg, [48, 32], old_box).is_err());
        let mut other = fits.clone();
        other.data_len = jpeg.len() + 1;
        assert!(is_what_was_sent(&other, &jpeg, [48, 32], old_box).is_err());
        // Each side of the old box holds the new picture in.
        for bounds in [
            [99.0, 100.0, 275.0, 200.0],
            [125.0, 99.0, 275.0, 200.0],
            [125.0, 100.0, 301.0, 200.0],
            [125.0, 100.0, 275.0, 201.0],
        ] {
            let outside = picture(&jpeg, [48, 32], bounds);
            assert_eq!(
                is_what_was_sent(&outside, &jpeg, [48, 32], old_box),
                Err("the new picture is not inside the box of the old one"),
                "{bounds:?}"
            );
        }
        // The rounding of the numbers a page holds is let through.
        let rounded = picture(&jpeg, [48, 32], [99.96, 99.96, 300.04, 200.04]);
        assert_eq!(is_what_was_sent(&rounded, &jpeg, [48, 32], old_box), Ok(()));
    }
}
