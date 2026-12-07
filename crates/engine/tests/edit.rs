//! The picture tools through the engine: list the pictures of a page, move and resize one, delete
//! one, put a JPEG in the place of one. Every change is read back from what the page draws and
//! from the file a save writes, and every way a change can do more than it was asked to is made on
//! purpose, to see that the check of the change catches it and takes it back.
//!
//! These tests run the engine in this process, without the sandbox (the sandbox and the processes
//! are covered by `tests/edit_process.rs`). PDFium wants one user at a time, so the tests take
//! turns on one engine.

mod common;

use common::*;
use partridge_engine::edit::{spoil_next_for_tests, Spoil};
use partridge_engine::pages::PageTools;
use partridge_engine::Engine;
use partridge_protocol::{
    object_ability, EditRequest, EditResponse, ErrorCode, ImageFormat, ObjectInfo, PagesRequest,
    PagesResponse, RequestBody, ResponseBody, MAX_OBJECTS_LISTED, MAX_SAVE_CHUNK,
};
use partridge_testkit as kit;

const RGB_48X32: &[u8] = include_bytes!("fixtures/edit/rgb-48x32.jpg");
const RGB_16X48: &[u8] = include_bytes!("fixtures/edit/rgb-16x48.jpg");
const GREY_48X32: &[u8] = include_bytes!("fixtures/edit/gray-48x32.jpg");
const PROGRESSIVE_48X32: &[u8] = include_bytes!("fixtures/edit/progressive-48x32.jpg");

fn edit(e: &mut Engine, request: EditRequest) -> ResponseBody {
    ask(e, RequestBody::Edit(request))
}

fn pictures(e: &mut Engine, doc: u32, page: u32) -> Vec<ObjectInfo> {
    match edit(e, EditRequest::ListObjects { doc, page }) {
        ResponseBody::Edit(EditResponse::Objects { items }) => items,
        other => panic!("{other:?}"),
    }
}

fn changed(body: ResponseBody) -> ObjectInfo {
    match body {
        ResponseBody::Edit(EditResponse::Changed { item }) => item,
        other => panic!("expected a changed picture, got {other:?}"),
    }
}

fn mv(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo, dx: f32, dy: f32) -> ResponseBody {
    edit(
        e,
        EditRequest::MoveImage {
            doc,
            page,
            index: p.index,
            token: p.token,
            dx,
            dy,
        },
    )
}

fn resize(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo, rect: [f32; 4]) -> ResponseBody {
    edit(
        e,
        EditRequest::ResizeImage {
            doc,
            page,
            index: p.index,
            token: p.token,
            rect,
        },
    )
}

fn delete(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo) -> ResponseBody {
    edit(
        e,
        EditRequest::DeleteObject {
            doc,
            page,
            index: p.index,
            token: p.token,
        },
    )
}

/// Hands a JPEG over in pieces of `piece` bytes and asks for the replacement.
fn replace_in(
    e: &mut Engine,
    doc: u32,
    page: u32,
    p: &ObjectInfo,
    jpeg: &[u8],
    piece: usize,
) -> ResponseBody {
    let begin = edit(
        e,
        EditRequest::ReplaceImageBegin {
            doc,
            page,
            index: p.index,
            token: p.token,
            size: jpeg.len() as u32,
        },
    );
    if !matches!(begin, ResponseBody::Edit(EditResponse::ReplaceReady)) {
        return begin;
    }
    let mut sent = 0;
    for part in jpeg.chunks(piece) {
        let ack = edit(
            e,
            EditRequest::ReplaceImageChunk {
                doc,
                offset: sent as u32,
                data: part.to_vec(),
            },
        );
        sent += part.len();
        assert_eq!(
            ack,
            ResponseBody::Edit(EditResponse::ReplaceAck {
                received: sent as u32
            })
        );
    }
    edit(e, EditRequest::ReplaceImageEnd { doc })
}

fn replace(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo, jpeg: &[u8]) -> ResponseBody {
    replace_in(e, doc, page, p, jpeg, MAX_SAVE_CHUNK)
}

fn replaced(body: ResponseBody) -> (ObjectInfo, u32) {
    match body {
        ResponseBody::Edit(EditResponse::Replaced { item, snapshot }) => (item, snapshot),
        other => panic!("expected a replaced picture, got {other:?}"),
    }
}

fn restore(e: &mut Engine, doc: u32, snapshot: u32) {
    match ask(
        e,
        RequestBody::Pages(PagesRequest::Restore { doc, snapshot }),
    ) {
        ResponseBody::Pages(PagesResponse::Changed { .. }) => {}
        other => panic!("{other:?}"),
    }
}

/// The box a picture of `pictures_pdf` has on the page as it is drawn (612 by 792, upright), by
/// its place in the list of the pictures.
fn drawn(index: usize) -> [f32; 4] {
    match index {
        0 => [72.0, 92.0, 272.0, 192.0],
        1 => [300.0, 242.0, 450.0, 392.0],
        2 => [72.0, 392.0, 172.0, 492.0],
        3 => [50.0, 292.0, 170.0, 392.0],
        _ => unreachable!(),
    }
}

fn assert_box(got: [f32; 4], want: [f32; 4], what: &str) {
    assert!(close(got, want, 0.1), "{what}: {got:?} should be {want:?}");
}

fn open_pictures(e: &mut Engine) -> u32 {
    open(e, &kit::pictures_pdf(), None).unwrap()
}

fn doc_unexpected(e: &mut Engine, doc: u32) -> bool {
    match ask(e, RequestBody::DocInfo { doc }) {
        ResponseBody::DocInfo { unexpected, .. } => unexpected,
        other => panic!("{other:?}"),
    }
}

fn code_of(body: ResponseBody) -> ErrorCode {
    error_code(body)
}

// ---- listing ---------------------------------------------------------------------------------

#[test]
fn the_pictures_of_a_page_are_listed_in_the_order_of_the_page_with_their_boxes() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    assert_eq!(items.len(), 4);
    for (i, item) in items.iter().enumerate() {
        assert_box(item.rect, drawn(i), &format!("picture {i}"));
        assert_eq!(item.pixels, [2, 2]);
        assert_eq!(item.abilities, object_ability::ALL);
        assert_ne!(item.format, ImageFormat::Jpeg);
    }
    // The text is the first object of the page; the pictures come after it, in the order they were
    // drawn in.
    let indices: Vec<u32> = items.iter().map(|p| p.index).collect();
    assert!(indices.windows(2).all(|w| w[0] < w[1]));
    // Every picture has a token of its own, though two of them are the same stored picture.
    let mut tokens: Vec<u64> = items.iter().map(|p| p.token).collect();
    tokens.sort_unstable();
    tokens.dedup();
    assert_eq!(tokens.len(), 4);
    // Listing changes nothing: the same page lists the same way.
    assert_eq!(pictures(e, doc, 0), items);
}

#[test]
fn a_page_without_pictures_lists_none_and_a_missing_page_is_refused() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::no_pictures_pdf(), None).unwrap();
    assert!(pictures(e, doc, 0).is_empty());
    assert_eq!(
        code_of(edit(e, EditRequest::ListObjects { doc, page: 1 })),
        ErrorCode::PageOutOfRange
    );
    assert_eq!(
        code_of(edit(e, EditRequest::ListObjects { doc: 999, page: 0 })),
        ErrorCode::UnknownDocument
    );
}

#[test]
fn a_page_that_is_turned_lists_its_pictures_on_the_page_as_it_is_drawn() {
    let mut guard = engine();
    let e = &mut guard.0;
    for turn in [90u32, 180, 270] {
        let (doc, sizes) = open_sized(e, &kit::pictures_rotated_pdf(turn), None).unwrap();
        let (w, h) = (sizes[0].0 as f32, sizes[0].1 as f32);
        let upright = if turn == 180 {
            (612.0, 792.0)
        } else {
            (792.0, 612.0)
        };
        assert_eq!((w, h), upright, "page turned {turn}");
        let items = pictures(e, doc, 0);
        assert_eq!(items.len(), 4);
        // Every box lies on the drawn page, and the first picture, which is 200 by 100 on the
        // upright page, is 100 by 200 when the page is turned a quarter.
        for item in &items {
            assert!(item.rect[0] >= -0.1 && item.rect[1] >= -0.1);
            assert!(item.rect[2] <= w + 0.1 && item.rect[3] <= h + 0.1);
        }
        let first = items[0].rect;
        let (iw, ih) = (first[2] - first[0], first[3] - first[1]);
        if turn == 180 {
            assert!((iw - 200.0).abs() < 0.2 && (ih - 100.0).abs() < 0.2);
        } else {
            assert!((iw - 100.0).abs() < 0.2 && (ih - 200.0).abs() < 0.2);
        }
        // A move on the drawn page is a move on the drawn page, whatever the turn of the page.
        let before = items[1].rect;
        let moved = changed(mv(e, doc, 0, &items[1], 13.0, 29.0));
        let want = [
            before[0] + 13.0,
            before[1] + 29.0,
            before[2] + 13.0,
            before[3] + 29.0,
        ];
        assert_box(moved.rect, want, &format!("turned {turn}"));
        assert_box(pictures(e, doc, 0)[1].rect, want, "listed again");
        // And so is a resize.
        let target = [want[0] + 5.0, want[1] + 6.0, want[0] + 85.0, want[1] + 46.0];
        let sized = changed(resize(e, doc, 0, &moved, target));
        assert_box(sized.rect, target, &format!("resized, turned {turn}"));
    }
}

// ---- move and resize ---------------------------------------------------------------------------

#[test]
fn a_move_moves_that_picture_and_only_that_picture() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let before = Shot::take(e, doc, 0, 612, 792);
    let moved = changed(mv(e, doc, 0, &items[1], 30.0, -20.0));
    assert_box(
        moved.rect,
        [330.0, 222.0, 480.0, 372.0],
        "the moved picture",
    );
    assert_ne!(moved.token, items[1].token);
    assert_eq!(moved.index, items[1].index);
    // The others are where they were, with the tokens they had.
    let now = pictures(e, doc, 0);
    for i in [0usize, 2, 3] {
        assert_eq!(now[i], items[i], "picture {i}");
    }
    assert_eq!(now[1], moved);
    // The page draws it there: the strip it left is empty, the strip it came to is inked.
    let after = Shot::take(e, doc, 0, 612, 792);
    assert!(before.inked([300.0, 242.0, 330.0, 392.0]) > 100);
    assert_eq!(after.inked([300.0, 380.0, 330.0, 392.0]), 0);
    assert!(after.inked([450.0, 222.0, 480.0, 372.0]) > 100);
    // The text and the other pictures draw as before.
    assert_eq!(
        before.inked([72.0, 92.0, 272.0, 192.0]),
        after.inked([72.0, 92.0, 272.0, 192.0])
    );
    let (text, _) = page_text(e, doc, 0);
    assert!(text.contains("Pictures"));
}

#[test]
fn a_move_can_be_taken_back_by_the_opposite_move() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let moved = changed(mv(e, doc, 0, &items[2], 40.5, 25.25));
    let back = changed(mv(e, doc, 0, &moved, -40.5, -25.25));
    assert_box(back.rect, items[2].rect, "back where it was");
    // The others never moved.
    let now = pictures(e, doc, 0);
    for i in [0usize, 1, 3] {
        assert_eq!(now[i], items[i]);
    }
}

#[test]
fn a_resize_puts_the_picture_in_the_new_box_about_its_own_corner() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    // Bigger, from the top left corner.
    let want = [72.0, 92.0, 372.0, 242.0];
    let sized = changed(resize(e, doc, 0, &items[0], want));
    assert_box(sized.rect, want, "bigger");
    // Smaller and elsewhere.
    let want = [100.0, 120.0, 140.0, 130.0];
    let sized = changed(resize(e, doc, 0, &sized, want));
    assert_box(sized.rect, want, "smaller");
    let now = pictures(e, doc, 0);
    for i in [1usize, 2, 3] {
        assert_eq!(now[i], items[i]);
    }
    // It is the same picture, stretched: the data and the pixels are what they were.
    assert_eq!(now[0].pixels, items[0].pixels);
    assert_eq!(now[0].format, items[0].format);
    // What is drawn is in the new box and not in the old.
    let shot = Shot::take(e, doc, 0, 612, 792);
    assert!(shot.inked([100.0, 120.0, 140.0, 130.0]) > 300);
    assert_eq!(shot.inked([141.0, 92.0, 272.0, 192.0]), 0);
}

#[test]
fn a_picture_with_a_clip_keeps_its_clip_when_it_moves_and_when_it_is_resized() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let clipped = &items[3];
    // The clip is a box of 60 by 60 at (60, 410) on the page: (60, 322) to (120, 382) as drawn.
    let before = Shot::take(e, doc, 0, 612, 792);
    assert!(before.inked([60.0, 322.0, 120.0, 382.0]) > 1000);
    // Where the picture is wider than its clip nothing is drawn.
    assert_eq!(before.inked([121.0, 322.0, 170.0, 382.0]), 0);
    let moved = changed(mv(e, doc, 0, clipped, 450.0, 0.0));
    let after = Shot::take(e, doc, 0, 612, 792);
    // The clip went with the picture: the old place is empty, the new one has the picture, and the
    // picture is not cropped by the old clip (it would be empty at the new place).
    assert_eq!(after.inked([60.0, 322.0, 120.0, 382.0]), 0);
    assert!(after.inked([510.0, 322.0, 570.0, 382.0]) > 1000);
    assert_eq!(after.inked([571.0, 322.0, 612.0, 382.0]), 0);
    // One and a half times as wide: the clip is as well (515 to 605).
    let _ = changed(resize(
        e,
        doc,
        0,
        &moved,
        [
            moved.rect[0],
            moved.rect[1],
            moved.rect[0] + 180.0,
            moved.rect[3],
        ],
    ));
    let wide = Shot::take(e, doc, 0, 612, 792);
    assert!(wide.inked([515.0, 322.0, 605.0, 382.0]) > 1000);
    assert_eq!(wide.inked([606.0, 322.0, 612.0, 382.0]), 0);
    assert_eq!(wide.inked([500.0, 322.0, 514.0, 382.0]), 0);
}

#[test]
fn a_picture_that_is_not_where_it_was_listed_is_not_changed() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let moved = changed(mv(e, doc, 0, &items[0], 10.0, 10.0));
    // The old token is of a picture that was moved since.
    assert_eq!(
        code_of(mv(e, doc, 0, &items[0], 5.0, 5.0)),
        ErrorCode::EditStale
    );
    assert_eq!(
        code_of(resize(e, doc, 0, &items[0], [0.0, 0.0, 50.0, 50.0])),
        ErrorCode::EditStale
    );
    assert_eq!(code_of(delete(e, doc, 0, &items[0])), ErrorCode::EditStale);
    assert_eq!(
        code_of(replace(e, doc, 0, &items[0], RGB_48X32)),
        ErrorCode::EditStale
    );
    // A token that is right for another place, a place past the end, and the text object.
    let wrong_place = ObjectInfo {
        token: items[1].token,
        ..moved
    };
    assert_eq!(
        code_of(mv(e, doc, 0, &wrong_place, 1.0, 1.0)),
        ErrorCode::EditStale
    );
    let past = ObjectInfo {
        index: 500,
        ..moved
    };
    assert_eq!(code_of(delete(e, doc, 0, &past)), ErrorCode::EditStale);
    let text = ObjectInfo { index: 0, ..moved };
    assert_eq!(
        code_of(mv(e, doc, 0, &text, 1.0, 1.0)),
        ErrorCode::EditStale
    );
    // Nothing changed meanwhile.
    assert_eq!(pictures(e, doc, 0)[0], moved);
    // A page that is not there.
    assert_eq!(
        code_of(mv(e, doc, 7, &moved, 1.0, 1.0)),
        ErrorCode::PageOutOfRange
    );
}

#[test]
fn a_box_that_is_too_small_or_too_big_or_not_a_box_is_refused() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    for rect in [
        [10.0, 10.0, 10.5, 50.0],
        [10.0, 10.0, 50.0, 10.5],
        [10.0, 10.0, 15_000.0, 50.0],
        [50.0, 10.0, 10.0, 50.0],
        [10.0, 50.0, 50.0, 10.0],
        [0.0, 0.0, 0.0, 0.0],
    ] {
        assert_eq!(
            code_of(resize(e, doc, 0, &items[0], rect)),
            ErrorCode::EditRefused,
            "{rect:?}"
        );
    }
    assert_eq!(pictures(e, doc, 0)[0], items[0]);
}

// ---- delete ------------------------------------------------------------------------------------

#[test]
fn a_delete_takes_that_picture_and_leaves_the_same_picture_drawn_elsewhere() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    // The colour picture is drawn twice (items 0 and 2). Taking off the first leaves the second.
    let ResponseBody::Edit(EditResponse::Removed { snapshot }) = delete(e, doc, 0, &items[0])
    else {
        panic!("not removed");
    };
    assert_ne!(snapshot, 0);
    let now = pictures(e, doc, 0);
    assert_eq!(now.len(), 3);
    for i in [1usize, 2, 3] {
        assert!(
            now.iter().any(|p| close(p.rect, drawn(i), 0.1)),
            "picture {i} is not where it was"
        );
    }
    let shot = Shot::take(e, doc, 0, 612, 792);
    assert_eq!(shot.inked([72.0, 92.0, 272.0, 192.0]), 0);
    // The stored picture is still in a saved file, because the page still draws it.
    let saved = save_all(e, doc);
    assert!(stored_rgb(&saved), "the stored picture is not in the file");
    // Taking off the second as well: nothing draws the colour picture, and a saved file does not
    // hold its samples any more.
    let items = pictures(e, doc, 0);
    let second = *items.iter().find(|p| close(p.rect, drawn(2), 0.1)).unwrap();
    let ResponseBody::Edit(EditResponse::Removed { .. }) = delete(e, doc, 0, &second) else {
        panic!("not removed");
    };
    let saved = save_all(e, doc);
    assert!(!stored_rgb(&saved), "the picture is still in the file");
    // The text and the grey picture are in it.
    let again = open(e, &saved, None).unwrap();
    assert_eq!(pictures(e, again, 0).len(), 2);
    assert!(page_text(e, again, 0).0.contains("Pictures"));
}

/// True when the samples of the colour picture of the test kit are in the bytes of a file, as
/// they were written or inflated, or as hex.
fn stored_rgb(file: &[u8]) -> bool {
    let samples = kit::RGB_PICTURE;
    let plain = |hay: &[u8]| hay.windows(samples.len()).any(|w| w == samples);
    plain(file)
        || kit::inflated_streams(file).iter().any(|s| plain(s))
        || contains(file, b"FF0000")
        || contains(file, b"ff0000")
}

#[test]
fn a_delete_can_be_taken_back_and_made_again_with_the_copy_the_engine_keeps() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let ResponseBody::Edit(EditResponse::Removed { snapshot }) = delete(e, doc, 0, &items[1])
    else {
        panic!("not removed");
    };
    assert_eq!(pictures(e, doc, 0).len(), 3);
    match ask(
        e,
        RequestBody::Pages(PagesRequest::Restore { doc, snapshot }),
    ) {
        ResponseBody::Pages(PagesResponse::Changed {
            snapshot: again, ..
        }) => {
            assert_eq!(pictures(e, doc, 0), items);
            // The same step is the other way too.
            restore(e, doc, again);
            assert_eq!(pictures(e, doc, 0).len(), 3);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_delete_of_a_document_too_big_to_keep_a_copy_of_is_refused_and_changes_nothing() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    e.set_page_tools_for_tests(doc, PageTools::with_limits(10, 5));
    let items = pictures(e, doc, 0);
    // Each of the four says that the document is too big (and not, say, that the copy is gone).
    for answer in [
        delete(e, doc, 0, &items[0]),
        replace(e, doc, 0, &items[0], RGB_48X32),
        // A move and a resize are taken back from a copy too.
        mv(e, doc, 0, &items[0], 1.0, 1.0),
        resize(e, doc, 0, &items[0], [80.0, 90.0, 200.0, 190.0]),
    ] {
        let words = message_of(answer);
        assert!(words.contains("too big for this change"), "{words}");
    }
    assert_eq!(pictures(e, doc, 0), items);
}

// ---- replace -----------------------------------------------------------------------------------

#[test]
fn a_jpeg_replaces_a_picture_at_the_same_place_of_the_page_fitted_inside_its_box() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    // The grey picture is 150 by 150; the JPEG is 48 by 32 (3:2): 150 by 100, centred.
    let (item, snapshot) = replaced(replace_in(e, doc, 0, &items[1], RGB_48X32, 100));
    assert_ne!(snapshot, 0);
    assert_eq!(item.index, items[1].index);
    assert_box(item.rect, [300.0, 267.0, 450.0, 367.0], "the new box");
    assert_eq!(item.pixels, [48, 32]);
    assert_eq!(item.format, ImageFormat::Jpeg);
    // The others did not change and the order of the page is the one it was.
    let now = pictures(e, doc, 0);
    assert_eq!(now.len(), 4);
    for i in [0usize, 2, 3] {
        assert_eq!(now[i], items[i]);
    }
    assert_eq!(now[1], item);
    // What the page draws is the JPEG: blue at its top left, red below it.
    let shot = Shot::take(e, doc, 0, 612, 792);
    assert!(shot.near([300.0, 267.0, 375.0, 317.0], [0, 0, 255], 90) > 1000);
    assert!(shot.near([300.0, 317.0, 375.0, 367.0], [255, 0, 0], 90) > 1000);
    // And the file holds the very bytes that were sent, as a DCT stream.
    let saved = save_all(e, doc);
    assert!(
        contains(&saved, RGB_48X32),
        "the JPEG is not in the file as sent"
    );
    assert!(contains(&saved, b"DCTDecode"));
    let again = open(e, &saved, None).unwrap();
    let back = pictures(e, again, 0);
    assert_eq!(back.len(), 4);
    assert_eq!(back[1].format, ImageFormat::Jpeg);
    assert_eq!(back[1].pixels, [48, 32]);
}

#[test]
fn a_tall_jpeg_in_a_wide_box_is_fitted_by_its_height_and_a_grey_and_a_progressive_one_pass() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    // The colour picture is 200 by 100 at the top; a 16 by 48 JPEG is 33.3 by 100.
    let (tall, _) = replaced(replace(e, doc, 0, &items[0], RGB_16X48));
    assert!((tall.rect[3] - tall.rect[1] - 100.0).abs() < 0.2);
    assert!((tall.rect[2] - tall.rect[0] - 100.0 / 3.0).abs() < 0.2);
    let centre = (tall.rect[0] + tall.rect[2]) / 2.0;
    assert!((centre - 172.0).abs() < 0.2, "{centre}");
    // A grey one and a progressive one.
    let now = pictures(e, doc, 0);
    let (grey, _) = replaced(replace(e, doc, 0, &now[1], GREY_48X32));
    assert_eq!(grey.format, ImageFormat::Jpeg);
    let now = pictures(e, doc, 0);
    let (progressive, _) = replaced(replace(e, doc, 0, &now[2], PROGRESSIVE_48X32));
    assert_eq!(progressive.pixels, [48, 32]);
    let shot = Shot::take(e, doc, 0, 612, 792);
    assert!(shot.inked(progressive.rect) > 500);
}

#[test]
fn a_replacement_can_be_taken_back_with_the_copy_the_engine_keeps() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let (_, snapshot) = replaced(replace(e, doc, 0, &items[2], RGB_48X32));
    assert_eq!(pictures(e, doc, 0)[2].format, ImageFormat::Jpeg);
    restore(e, doc, snapshot);
    assert_eq!(pictures(e, doc, 0), items);
}

#[test]
fn a_replacement_does_not_touch_the_same_stored_picture_drawn_elsewhere() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    // Pictures 0 and 2 are one stored picture. Replacing the first leaves the second as it is.
    replaced(replace(e, doc, 0, &items[0], RGB_48X32));
    let now = pictures(e, doc, 0);
    assert_eq!(now[2], items[2]);
    assert_ne!(now[2].format, ImageFormat::Jpeg);
    let shot = Shot::take(e, doc, 0, 612, 792);
    assert!(shot.near([72.0, 392.0, 122.0, 442.0], [255, 0, 0], 40) > 1000);
}

#[test]
fn what_is_not_a_good_jpeg_is_refused_before_pdfium_sees_it_and_nothing_changes() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let mut cut = RGB_48X32.to_vec();
    cut.truncate(RGB_48X32.len() - 2);
    let mut header_cut = RGB_48X32.to_vec();
    let sof = header_cut
        .windows(2)
        .position(|w| w == [0xFF, 0xC0])
        .unwrap();
    header_cut.truncate(sof + 6);
    let mut huge = RGB_48X32.to_vec();
    let sof = huge.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    // 65,535 by 65,535.
    huge[sof + 5..sof + 9].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    let mut wide = RGB_48X32.to_vec();
    wide[sof + 7..sof + 9].copy_from_slice(&[0x40, 0x01]);
    let mut cmyk = RGB_48X32.to_vec();
    cmyk[sof + 9] = 4;
    let mut two = RGB_48X32.to_vec();
    two[sof + 9] = 2;
    let mut arithmetic = RGB_48X32.to_vec();
    arithmetic[sof + 1] = 0xC9;
    let mut twelve = RGB_48X32.to_vec();
    twelve[sof + 4] = 12;
    let mut twice = RGB_48X32.to_vec();
    let end = twice.len() - 2;
    twice.splice(end..end, RGB_48X32[sof..sof + 19].iter().copied());
    let mut trailing = RGB_48X32.to_vec();
    trailing.extend_from_slice(RGB_48X32);
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    for (what, bytes) in [
        ("cut short", cut),
        ("header cut", header_cut),
        ("huge", huge),
        ("too wide", wide),
        ("cmyk", cmyk),
        ("two components", two),
        ("arithmetic", arithmetic),
        ("12 bits", twelve),
        ("two frames", twice),
        ("a second picture after it", trailing),
        ("a png", png),
        ("empty", Vec::new()),
    ] {
        let body = if bytes.is_empty() {
            // An empty file cannot be announced.
            edit(
                e,
                EditRequest::ReplaceImageBegin {
                    doc,
                    page: 0,
                    index: items[1].index,
                    token: items[1].token,
                    size: 0,
                },
            )
        } else {
            replace(e, doc, 0, &items[1], &bytes)
        };
        assert_eq!(code_of(body), ErrorCode::EditRefused, "{what}");
        assert_eq!(pictures(e, doc, 0), items, "{what}: the page changed");
    }
    // The saved file holds no JPEG at all.
    let saved = save_all(e, doc);
    assert!(!contains(&saved, b"DCTDecode"));
}

#[test]
fn a_picture_in_a_layer_can_be_moved_but_not_replaced() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::picture_in_layer_pdf(), None).unwrap();
    let items = pictures(e, doc, 0);
    assert_eq!(items.len(), 2);
    assert_eq!(
        code_of(replace(e, doc, 0, &items[0], RGB_48X32)),
        ErrorCode::EditRefused
    );
    // The refusal comes with the first request, before a file of 64 MiB is sent and before a copy of the
    // document is made.
    let begin = edit(
        e,
        EditRequest::ReplaceImageBegin {
            doc,
            page: 0,
            index: items[0].index,
            token: items[0].token,
            size: 100,
        },
    );
    assert_eq!(code_of(begin), ErrorCode::EditRefused);
    // The other picture (not in the layer) can be replaced.
    replaced(replace(e, doc, 0, &items[1], RGB_48X32));
    changed(mv(e, doc, 0, &items[0], 5.0, 5.0));
}

#[test]
fn a_replacement_that_is_not_whole_or_not_next_is_refused() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let p = &items[1];
    // No begin.
    assert_eq!(
        code_of(edit(
            e,
            EditRequest::ReplaceImageChunk {
                doc,
                offset: 0,
                data: vec![1]
            }
        )),
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        code_of(edit(e, EditRequest::ReplaceImageEnd { doc })),
        ErrorCode::InvalidRequest
    );
    let begin = |e: &mut Engine, size: u32| {
        edit(
            e,
            EditRequest::ReplaceImageBegin {
                doc,
                page: 0,
                index: p.index,
                token: p.token,
                size,
            },
        )
    };
    // A piece that does not start where the last one ended.
    assert!(matches!(
        begin(e, 100),
        ResponseBody::Edit(EditResponse::ReplaceReady)
    ));
    assert_eq!(
        code_of(edit(
            e,
            EditRequest::ReplaceImageChunk {
                doc,
                offset: 5,
                data: vec![1]
            }
        )),
        ErrorCode::InvalidRequest
    );
    // The upload is gone after a mistake.
    assert_eq!(
        code_of(edit(e, EditRequest::ReplaceImageEnd { doc })),
        ErrorCode::InvalidRequest
    );
    // More than was announced.
    assert!(matches!(
        begin(e, 4),
        ResponseBody::Edit(EditResponse::ReplaceReady)
    ));
    assert_eq!(
        code_of(edit(
            e,
            EditRequest::ReplaceImageChunk {
                doc,
                offset: 0,
                data: vec![1; 5]
            }
        )),
        ErrorCode::InvalidRequest
    );
    // Less than was announced.
    assert!(matches!(
        begin(e, 100),
        ResponseBody::Edit(EditResponse::ReplaceReady)
    ));
    edit(
        e,
        EditRequest::ReplaceImageChunk {
            doc,
            offset: 0,
            data: vec![1; 10],
        },
    );
    assert_eq!(
        code_of(edit(e, EditRequest::ReplaceImageEnd { doc })),
        ErrorCode::InvalidRequest
    );
    // An abort drops what was gathered; another request of the tools does too.
    assert!(matches!(
        begin(e, 100),
        ResponseBody::Edit(EditResponse::ReplaceReady)
    ));
    assert!(matches!(
        edit(e, EditRequest::ReplaceImageAbort { doc }),
        ResponseBody::Edit(EditResponse::ReplaceReady)
    ));
    assert_eq!(
        code_of(edit(e, EditRequest::ReplaceImageEnd { doc })),
        ErrorCode::InvalidRequest
    );
    assert!(matches!(
        begin(e, 100),
        ResponseBody::Edit(EditResponse::ReplaceReady)
    ));
    changed(mv(e, doc, 0, p, 1.0, 1.0));
    assert_eq!(
        code_of(edit(e, EditRequest::ReplaceImageEnd { doc })),
        ErrorCode::InvalidRequest
    );
    // A begin for a picture that is not there is refused at once, before any data is sent.
    assert_eq!(code_of(begin(e, 100)), ErrorCode::EditStale);
}

// ---- what PDFium can write back --------------------------------------------------------------

fn message_of(body: ResponseBody) -> String {
    match body {
        ResponseBody::Error { message, .. } => message,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn open_beside(e: &mut Engine, neighbour: kit::Neighbour) -> u32 {
    open(e, &kit::pictures_beside_pdf(neighbour), None).unwrap()
}

/// Every tool on the picture at `index` of a page, each one refused.
fn each_tool(e: &mut Engine, doc: u32, items: &[ObjectInfo]) -> Vec<ResponseBody> {
    vec![
        mv(e, doc, 0, &items[0], 20.0, 10.0),
        resize(e, doc, 0, &items[0], [80.0, 90.0, 200.0, 190.0]),
        delete(e, doc, 0, &items[0]),
        replace(e, doc, 0, &items[0], RGB_48X32),
    ]
}

#[test]
fn a_page_pdfium_cannot_write_back_is_refused_up_front_by_every_tool() {
    let mut guard = engine();
    let e = &mut guard.0;
    for neighbour in kit::Neighbour::ALL {
        if neighbour.survives_a_rewrite() {
            continue;
        }
        let doc = open_beside(e, neighbour);
        let items = pictures(e, doc, 0);
        assert!(items.len() >= 2, "{neighbour:?}");
        let before = Shot::take(e, doc, 0, 612, 792);
        let (text_before, _) = page_text(e, doc, 0);
        for response in each_tool(e, doc, &items) {
            assert_eq!(
                code_of(response.clone()),
                ErrorCode::EditRefused,
                "{neighbour:?}: {response:?}"
            );
            let message = message_of(response);
            assert!(
                message.starts_with("this page can't be edited safely"),
                "{neighbour:?}: {message}"
            );
        }
        // Nothing was touched: the list, the drawing, the text, the mark, and no step was kept.
        assert_eq!(pictures(e, doc, 0), items, "{neighbour:?}");
        assert!(
            Shot::take(e, doc, 0, 612, 792).rgba == before.rgba,
            "{neighbour:?}: the page is drawn differently"
        );
        assert_eq!(page_text(e, doc, 0).0, text_before);
        assert!(!doc_unexpected(e, doc));
        assert_eq!(
            code_of(restore_any(e, doc, 1)),
            ErrorCode::SnapshotGone,
            "{neighbour:?}: a step was kept"
        );
        ask(e, RequestBody::Close { doc });
    }
}

/// A restore of a step that does not exist.
fn restore_any(e: &mut Engine, doc: u32, snapshot: u32) -> ResponseBody {
    ask(
        e,
        RequestBody::Pages(PagesRequest::Restore { doc, snapshot }),
    )
}

#[test]
fn a_page_pdfium_writes_back_as_it_draws_it_is_edited_and_nothing_else_changes() {
    let mut guard = engine();
    let e = &mut guard.0;
    for neighbour in kit::Neighbour::ALL {
        if !neighbour.survives_a_rewrite() {
            continue;
        }
        let doc = open_beside(e, neighbour);
        let items = pictures(e, doc, 0);
        let before = Shot::take(e, doc, 0, 612, 792);
        let moved = changed(mv(e, doc, 0, &items[0], 0.0, 40.0));
        assert_box(
            moved.rect,
            [
                items[0].rect[0],
                items[0].rect[1] + 40.0,
                items[0].rect[2],
                items[0].rect[3] + 40.0,
            ],
            &format!("{neighbour:?}"),
        );
        // Below the pictures (the neighbour is drawn there) nothing moved.
        let after = Shot::take(e, doc, 0, 612, 792);
        for y in 400..792usize {
            for x in 0..612usize {
                assert_eq!(
                    before.pixel(x, y),
                    after.pixel(x, y),
                    "{neighbour:?} at {x},{y}"
                );
            }
        }
        let (item, snapshot) = replaced(replace(e, doc, 0, &moved, RGB_48X32));
        assert_ne!(snapshot, 0);
        assert_eq!(item.format, ImageFormat::Jpeg);
        ask(e, RequestBody::Close { doc });
    }
}

#[test]
fn a_change_that_only_the_drawing_of_the_page_shows_is_found_and_taken_back() {
    // A stroked line drawn with other dashes is a change no object reports (its segments, its
    // place and its colours are the same); the drawing of the page is what shows it.
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_beside(e, kit::Neighbour::Dashes);
    let items = pictures(e, doc, 0);
    let before = Shot::take(e, doc, 0, 612, 792);
    for tool in 0..4 {
        spoil_next_for_tests(Spoil::DashOther);
        let response = match tool {
            0 => mv(e, doc, 0, &items[0], 20.0, 0.0),
            1 => resize(e, doc, 0, &items[0], [80.0, 100.0, 200.0, 180.0]),
            2 => delete(e, doc, 0, &items[0]),
            _ => replace(e, doc, 0, &items[0], RGB_48X32),
        };
        assert_eq!(
            code_of(response.clone()),
            ErrorCode::EditUnexpected,
            "tool {tool}"
        );
        let message = message_of(response);
        assert!(
            message.contains("outside the picture"),
            "tool {tool}: found by the drawing of the page: {message}"
        );
        assert_eq!(pictures(e, doc, 0), items);
        assert!(
            Shot::take(e, doc, 0, 612, 792).rgba == before.rgba,
            "tool {tool}"
        );
        assert!(!doc_unexpected(e, doc));
    }
}

#[test]
fn a_change_that_only_the_state_of_an_object_shows_is_found_by_the_check_of_the_objects() {
    // A blend mode that draws the same over a white page: the page looks as it did, and the object
    // reports that it is drawn with transparency (the check of the objects sees it, the drawing
    // does not).
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_beside(e, kit::Neighbour::Dashes);
    let items = pictures(e, doc, 0);
    for tool in 0..4 {
        spoil_next_for_tests(Spoil::BlendOther);
        let response = match tool {
            0 => mv(e, doc, 0, &items[0], 20.0, 0.0),
            1 => resize(e, doc, 0, &items[0], [80.0, 100.0, 200.0, 180.0]),
            2 => delete(e, doc, 0, &items[0]),
            _ => replace(e, doc, 0, &items[0], RGB_48X32),
        };
        assert_eq!(
            code_of(response.clone()),
            ErrorCode::EditUnexpected,
            "tool {tool}"
        );
        let message = message_of(response);
        assert!(
            message.contains("of a page changed"),
            "tool {tool}: found by the check of the objects: {message}"
        );
        assert_eq!(pictures(e, doc, 0), items);
    }
}

// ---- a picture far off the page --------------------------------------------------------------

/// A page with its picture drawn `x` points to the right.
fn picture_at(x: f64) -> Vec<u8> {
    let content =
        format!("q 100 0 0 100 {x} 500 cm /Im1 Do Q\nq 100 0 0 100 72 300 cm /Im1 Do Q\n");
    kit::pictures_with_content_pdf(&content)
}

#[test]
fn pictures_drawn_beyond_the_limit_of_the_protocol_are_left_out_of_the_list() {
    let mut guard = engine();
    let e = &mut guard.0;
    for x in [2.0e6, -3.0e6, 1.0e9, 2.0e9] {
        let doc = open(e, &picture_at(x), None).unwrap();
        let items = pictures(e, doc, 0);
        // The picture on the page is listed, the one that is not is not, and every box is one the
        // protocol carries.
        assert_eq!(items.len(), 1, "{x}");
        assert_eq!(items[0].index, 1, "{x}");
        let encoded = partridge_protocol::Response {
            id: 1,
            body: ResponseBody::Edit(EditResponse::Objects {
                items: items.clone(),
            }),
        }
        .encode();
        assert!(partridge_protocol::Response::decode(encoded).is_ok(), "{x}");
        ask(e, RequestBody::Close { doc });
    }
}

#[test]
fn a_move_or_a_resize_that_ends_beyond_the_limit_is_refused_before_anything_is_changed() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &picture_at(900_000.0), None).unwrap();
    let items = pictures(e, doc, 0);
    assert_eq!(items.len(), 2);
    let far = &items[0];
    assert_eq!(
        code_of(mv(e, doc, 0, far, 500_000.0, 0.0)),
        ErrorCode::EditRefused
    );
    assert_eq!(
        code_of(resize(
            e,
            doc,
            0,
            far,
            [900_000.0, 90.0, 1_500_000.0, 190.0]
        )),
        ErrorCode::EditRefused
    );
    assert_eq!(pictures(e, doc, 0), items);
    // Within the limit it is as usual.
    changed(mv(e, doc, 0, far, 50_000.0, 0.0));
}

// ---- the check of a change ---------------------------------------------------------------------

#[test]
fn a_move_that_also_moved_another_object_is_found_and_taken_back_from_the_copy() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let (text_before, _) = page_text(e, doc, 0);
    spoil_next_for_tests(Spoil::MoveOther);
    // Another object moved too: the document is put back from the copy kept before the change, as
    // it was, and is not marked.
    assert_eq!(
        code_of(mv(e, doc, 0, &items[1], 20.0, 0.0)),
        ErrorCode::EditUnexpected
    );
    assert_eq!(pictures(e, doc, 0), items);
    assert_eq!(page_text(e, doc, 0).0, text_before);
    assert!(!doc_unexpected(e, doc));
    // And the next change is made as usual.
    changed(mv(e, doc, 0, &items[2], 1.0, 1.0));
}

#[test]
fn a_move_that_went_too_far_is_taken_back_and_the_document_is_as_it_was() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    spoil_next_for_tests(Spoil::MoveTarget);
    assert_eq!(
        code_of(mv(e, doc, 0, &items[1], 20.0, 0.0)),
        ErrorCode::EditUnexpected
    );
    let now = pictures(e, doc, 0);
    assert_box(now[1].rect, items[1].rect, "put back");
    for i in [0usize, 2, 3] {
        assert_eq!(now[i], items[i]);
    }
    assert!(!doc_unexpected(e, doc));
    // And the next change is made as usual.
    changed(mv(e, doc, 0, &now[1], 20.0, 0.0));
}

#[test]
fn a_resize_that_also_took_another_object_off_is_found_and_taken_back() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    spoil_next_for_tests(Spoil::DeleteOther);
    let (text_before, _) = page_text(e, doc, 0);
    assert_eq!(
        code_of(resize(e, doc, 0, &items[1], [300.0, 242.0, 400.0, 342.0])),
        ErrorCode::EditUnexpected
    );
    assert_eq!(pictures(e, doc, 0), items);
    assert_eq!(page_text(e, doc, 0).0, text_before);
    assert!(!doc_unexpected(e, doc));
}

#[test]
fn a_delete_that_also_took_another_object_off_is_taken_back_from_the_copy() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    let (text_before, _) = page_text(e, doc, 0);
    spoil_next_for_tests(Spoil::DeleteOther);
    assert_eq!(
        code_of(delete(e, doc, 0, &items[1])),
        ErrorCode::EditUnexpected
    );
    // As it was: every picture and the text, and the document is not marked.
    assert_eq!(pictures(e, doc, 0), items);
    assert_eq!(page_text(e, doc, 0).0, text_before);
    assert!(!doc_unexpected(e, doc));
    // The copy that was made for the change is let go of, and the next change works.
    let ResponseBody::Edit(EditResponse::Removed { snapshot }) = delete(e, doc, 0, &items[1])
    else {
        panic!("not removed");
    };
    assert_ne!(snapshot, 0);
}

#[test]
fn a_replacement_that_also_changed_another_object_is_taken_back_from_the_copy() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    spoil_next_for_tests(Spoil::MoveOther);
    assert_eq!(
        code_of(replace(e, doc, 0, &items[1], RGB_48X32)),
        ErrorCode::EditUnexpected
    );
    assert_eq!(pictures(e, doc, 0), items);
    let saved = save_all(e, doc);
    assert!(!contains(&saved, b"DCTDecode"));
}

// ---- documents ---------------------------------------------------------------------------------

#[test]
fn a_document_that_does_not_allow_its_contents_to_be_changed_lists_what_it_has_and_changes_nothing()
{
    let mut guard = engine();
    let e = &mut guard.0;
    // The bit for modifying the contents (4) is not set.
    let doc = open(
        e,
        &kit::encrypted_pdf_with_permissions("pw", 1, -4 & !8),
        Some("pw"),
    )
    .unwrap();
    assert!(pictures(e, doc, 0).is_empty());
    let none = ObjectInfo {
        index: 0,
        kind: partridge_protocol::ObjectKind::Image,
        token: 1,
        rect: [0.0; 4],
        pixels: [1, 1],
        format: ImageFormat::Other,
        abilities: 0,
    };
    assert_eq!(
        code_of(mv(e, doc, 0, &none, 1.0, 1.0)),
        ErrorCode::PagesNotAllowed
    );
    assert_eq!(
        code_of(delete(e, doc, 0, &none)),
        ErrorCode::PagesNotAllowed
    );
    assert_eq!(
        code_of(replace(e, doc, 0, &none, RGB_48X32)),
        ErrorCode::PagesNotAllowed
    );
}

#[test]
fn a_page_with_more_pictures_than_the_tools_list_is_refused_and_one_with_exactly_that_many_is_not()
{
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::many_pictures_pdf(MAX_OBJECTS_LISTED), None).unwrap();
    assert_eq!(pictures(e, doc, 0).len(), MAX_OBJECTS_LISTED);
    let doc = open(e, &kit::many_pictures_pdf(MAX_OBJECTS_LISTED + 1), None).unwrap();
    assert_eq!(
        code_of(edit(e, EditRequest::ListObjects { doc, page: 0 })),
        ErrorCode::EditRefused
    );
}

#[test]
fn pictures_on_another_page_are_not_touched_by_a_change_on_this_one() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::pictures_two_pages_pdf(), None).unwrap();
    let first = pictures(e, doc, 0);
    let second = pictures(e, doc, 1);
    assert_eq!(first.len(), 4);
    assert_eq!(second.len(), 4);
    replaced(replace(e, doc, 0, &first[0], RGB_48X32));
    let ResponseBody::Edit(EditResponse::Removed { .. }) = delete(e, doc, 0, &first[1]) else {
        panic!("not removed");
    };
    let first_now = pictures(e, doc, 0);
    changed(mv(e, doc, 0, &first_now[0], 5.0, 5.0));
    assert_eq!(pictures(e, doc, 1), second);
}

#[test]
fn a_saved_file_holds_the_changes_of_every_kind_and_the_text() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    changed(mv(e, doc, 0, &items[0], 5.0, 5.0));
    let ResponseBody::Edit(EditResponse::Removed { .. }) = delete(e, doc, 0, &items[2]) else {
        panic!("not removed");
    };
    let now = pictures(e, doc, 0);
    replaced(replace(e, doc, 0, &now[1], GREY_48X32));
    let saved = save_all(e, doc);
    // The saved file opens, with the pictures that were left and the text.
    let again = open(e, &saved, None).unwrap();
    assert_eq!(pictures(e, again, 0).len(), 3);
    assert!(page_text(e, again, 0).0.contains("Pictures"));
}

// ---- real documents ----------------------------------------------------------------------------

/// Documents that real programs made, which hold pictures: every tool either does what it was asked
/// to, or is refused or taken back without a mark on the document, and the text of the page stays.
#[test]
fn real_documents_with_pictures_take_every_tool() {
    // Real files (cairo and tesseract: fonts, a Flate picture, a clip, thousands of operators): the
    // rewrite of the page passes the drawing check, and each tool does what it says.
    let mut guard = engine();
    let e = &mut guard.0;
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/real-documents/producers");
    let mut with_pictures = 0;
    for name in ["cairo-pango-emoji.pdf", "tesseract-ocr.pdf"] {
        let bytes = std::fs::read(folder.join(name)).unwrap();
        let doc = open(e, &bytes, None).unwrap();
        let items = pictures(e, doc, 0);
        if items.is_empty() {
            continue;
        }
        with_pictures += 1;
        let text = page_text(e, doc, 0).0;
        let moved = changed(mv(e, doc, 0, &items[0], 3.0, -2.0));
        assert_box(
            moved.rect,
            [
                items[0].rect[0] + 3.0,
                items[0].rect[1] - 2.0,
                items[0].rect[2] + 3.0,
                items[0].rect[3] - 2.0,
            ],
            name,
        );
        let sized = changed(resize(
            e,
            doc,
            0,
            &moved,
            [
                moved.rect[0],
                moved.rect[1],
                moved.rect[2] - 2.0,
                moved.rect[3] - 2.0,
            ],
        ));
        let (new, _) = replaced(replace(e, doc, 0, &sized, RGB_48X32));
        assert_eq!(new.format, ImageFormat::Jpeg);
        let ResponseBody::Edit(EditResponse::Removed { snapshot }) = delete(e, doc, 0, &new) else {
            panic!("{name}: not removed");
        };
        assert_eq!(pictures(e, doc, 0).len(), items.len() - 1, "{name}");
        restore(e, doc, snapshot);
        assert_eq!(pictures(e, doc, 0).len(), items.len(), "{name}");
        assert!(!doc_unexpected(e, doc), "{name}: the document was marked");
        assert_eq!(page_text(e, doc, 0).0, text, "{name}: the text changed");
    }
    assert!(
        with_pictures >= 1,
        "no real document with a picture was found"
    );
}

#[test]
fn what_a_jpeg_carries_besides_the_picture_is_not_put_in_the_file() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_pictures(e);
    let items = pictures(e, doc, 0);
    // A file as a camera writes it: the place and the time in an EXIF segment, and a comment.
    let segment = |code: u8, body: &[u8]| {
        let mut out = vec![0xFF, code];
        out.extend((body.len() as u16 + 2).to_be_bytes());
        out.extend(body);
        out
    };
    let mut jpeg = vec![0xFF, 0xD8];
    jpeg.extend(segment(0xE1, b"Exif\0\0GPS-SECRET-PLACE 59.91N 10.75E"));
    jpeg.extend(segment(0xFE, b"a secret comment"));
    jpeg.extend_from_slice(&RGB_48X32[2..]);
    let (item, _) = replaced(replace(e, doc, 0, &items[1], &jpeg));
    assert_eq!(item.pixels, [48, 32]);
    let saved = save_all(e, doc);
    assert!(!contains(&saved, b"GPS-SECRET-PLACE"));
    assert!(!contains(&saved, b"a secret comment"));
    assert!(!contains(&saved, b"Exif"));
    // What is in the file is the picture, as the file without its extras.
    assert!(contains(&saved, RGB_48X32));
}
