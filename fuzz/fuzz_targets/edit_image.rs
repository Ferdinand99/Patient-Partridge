#![no_main]
//! The picture tools (`partridge_engine::edit`): move, resize, delete and replace the pictures of a
//! page, through the engine's own request handler, and the check of a JPEG that is to replace one.
//!
//! The first byte picks the kind of document: the test kit's page with pictures (upright, turned a
//! quarter, turned three quarters, on two pages, with a picture in an optional content layer, and
//! beside the pictures every kind of content that PDFium may lose when it writes a page again: a
//! soft mask, word and character spacing, a shading, a pattern, an inline image, a blend mode, scaled
//! text, dashes) or the same with bytes spoiled (a byte changed, the end cut off, a window overwritten). The rest of the
//! bytes are a script of up to sixteen steps: list the pictures of a page, move, resize, delete or
//! replace one (by a place and a token taken from the last list, or made up), take a delete or a
//! replacement back with the copy the engine kept (or one that was never given out), and save the
//! document and open the file again. A JPEG for a replacement is one of the four of the test files
//! as it is, spoiled, cut short, or the bytes of the input.
//!
//! What is checked:
//!
//! - the check of a JPEG (`edit::jpeg::check`) on the input as it is: no panic; when it accepts, the
//!   file starts and ends the way the check says, the size is inside the limits of a drawing, there
//!   are one or three components, and few scans; the cleaner (`check_and_clean`) then gives a file
//!   that passes the same check with the same answer (no scan dropped), has no extra left (no
//!   comment, EXIF, thumbnail or other application data), and that it cleans to itself;
//! - no change that is accepted changes the drawing of the page outside the boxes of the picture
//!   before and after (the page is drawn before and after each step, in a document the kit made);
//! - every answer is inside the caps and survives the encoder and the decoder of the protocol, and
//!   an error is one of a short list (a picture that is not there, a refusal, a change that was
//!   taken back or kept, a document that does not allow it, a copy that is gone, a page that does
//!   not exist, a bad request): never `Internal`, never `RenderFailed`;
//! - a picture that a move, a resize or a replacement answers with is the picture that was asked
//!   about (the same place in the list) and has a box that is a box; a replacement is a JPEG;
//! - when the page of the document as the kit made it is changed, its text is the text it had, and
//!   the pictures that were not named are where they were (same box, same token) after a move, a
//!   resize or a replacement; a delete leaves one picture less;
//! - an error is a change that did not happen: the list of the page is the one from before it,
//!   unless the document was marked (`EditUnexpectedKept`), which stops the script;
//! - the document that is saved opens again, with the same number of pictures on the page, and its
//!   page has the text it had.
//!
//! PDFium is a prebuilt library without coverage instrumentation, so the fuzzer sees which paths of
//! the engine code are taken, not those inside PDFium; the seeds and the spoiled documents are the
//! way to PDFium. A crash inside the library shows up as a signal.

use std::cell::RefCell;
use std::path::PathBuf;

use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use partridge_engine::edit::jpeg;
use partridge_engine::Engine;
use partridge_fuzz::check_response_caps;
use partridge_protocol::{
    EditRequest, EditResponse, ErrorCode, ObjectInfo, PagesRequest, PagesResponse, Request,
    RequestBody, Response, ResponseBody, MAX_RENDER_PIXELS, MAX_RENDER_SIDE, MAX_SAVE_CHUNK,
    PROTOCOL_VERSION,
};
use partridge_testkit as kit;

const JPEGS: [&[u8]; 4] = [
    include_bytes!("../../crates/engine/tests/fixtures/edit/rgb-48x32.jpg"),
    include_bytes!("../../crates/engine/tests/fixtures/edit/rgb-16x48.jpg"),
    include_bytes!("../../crates/engine/tests/fixtures/edit/gray-48x32.jpg"),
    include_bytes!("../../crates/engine/tests/fixtures/edit/progressive-48x32.jpg"),
];

/// Most steps of a script.
const STEPS: usize = 16;

struct State {
    engine: Engine,
    file: PathBuf,
    next_id: u32,
    /// The size of each page of the document that is open, as it is drawn.
    sizes: Vec<[f32; 2]>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Pixels to the point of the drawings that an accepted change is compared by.
const SHOT_SCALE: f32 = 3.0;
/// Points around the boxes of the picture that are left out of that comparison (the edge of a picture that is
/// drawn with a blend of it and what is behind).
const MARGIN: f32 = 3.0;

fn fixtures() -> Vec<Vec<u8>> {
    let mut all = vec![
        kit::pictures_pdf(),
        kit::pictures_rotated_pdf(90),
        kit::pictures_rotated_pdf(270),
        kit::pictures_two_pages_pdf(),
        kit::picture_in_layer_pdf(),
    ];
    all.extend(kit::Neighbour::ALL.map(kit::pictures_beside_pdf));
    all
}

/// How many pixels of two drawings of a page differ outside the boxes (`[left, top, right, bottom]`
/// on the drawn page, in points) by more than a hair. The drawings are `width` by `height` pixels
/// of a page of `page` points, with a margin of six pixels around the boxes.
fn differing_outside(
    a: &[u8],
    b: &[u8],
    (width, height): (usize, usize),
    page: [f32; 2],
    boxes: &[[f32; 4]],
) -> usize {
    if a.len() != b.len() || a.len() != width * height * 4 {
        return usize::MAX;
    }
    let (sx, sy) = (width as f32 / page[0], height as f32 / page[1]);
    let inside = |x: usize, y: usize| {
        boxes.iter().any(|r| {
            let (x, y) = (x as f32, y as f32);
            x >= (r[0] - MARGIN) * sx
                && x <= (r[2] + MARGIN) * sx
                && y >= (r[1] - MARGIN) * sy
                && y <= (r[3] + MARGIN) * sy
        })
    };
    let mut n = 0;
    for y in 0..height {
        for x in 0..width {
            let at = (y * width + x) * 4;
            if (0..4).any(|i| a[at + i].abs_diff(b[at + i]) > 16) && !inside(x, y) {
                n += 1;
            }
        }
    }
    n
}

/// Bytes with a few of them changed, the end cut off, or a window overwritten.
fn spoil(u: &mut Unstructured, bytes: &mut Vec<u8>) {
    if bytes.is_empty() {
        return;
    }
    match u.int_in_range(0..=4u8).unwrap_or(0) {
        0 => {}
        1 => {
            for _ in 0..u.int_in_range(1..=6u8).unwrap_or(1) {
                let at = u.int_in_range(0..=bytes.len() - 1).unwrap_or(0);
                bytes[at] = u.arbitrary().unwrap_or(0);
            }
        }
        2 => {
            let keep = u.int_in_range(0..=bytes.len()).unwrap_or(bytes.len());
            bytes.truncate(keep);
        }
        3 => {
            let at = u.int_in_range(0..=bytes.len() - 1).unwrap_or(0);
            let n = u
                .int_in_range(1..=32usize)
                .unwrap_or(1)
                .min(bytes.len() - at);
            for b in &mut bytes[at..at + n] {
                *b = u.arbitrary().unwrap_or(0);
            }
        }
        _ => {
            // A number inside the cross reference table or a number of a picture.
            let digits: Vec<usize> = bytes
                .iter()
                .enumerate()
                .filter(|(_, b)| b.is_ascii_digit())
                .map(|(i, _)| i)
                .collect();
            if !digits.is_empty() {
                let at = digits[u.int_in_range(0..=digits.len() - 1).unwrap_or(0)];
                bytes[at] = b'0' + u.int_in_range(0..=9u8).unwrap_or(0);
            }
        }
    }
}

/// A JPEG for a replacement.
fn a_jpeg(u: &mut Unstructured, input: &[u8]) -> Vec<u8> {
    let mut bytes = match u.int_in_range(0..=5u8).unwrap_or(0) {
        0..=3 => JPEGS[u.int_in_range(0..=JPEGS.len() - 1).unwrap_or(0)].to_vec(),
        4 => input.to_vec(),
        _ => u
            .bytes(u.len().min(2048))
            .map(<[u8]>::to_vec)
            .unwrap_or_default(),
    };
    spoil(u, &mut bytes);
    bytes
}

/// A number for a box or a move: now and then one the engine refuses (too small, too big, not a box).
fn number(u: &mut Unstructured) -> f32 {
    match u.int_in_range(0..=9u8).unwrap_or(0) {
        0 => 0.0,
        1 => 0.5,
        2 => 14_401.0,
        _ => u.int_in_range(-2000..=2000i32).unwrap_or(0) as f32 / 4.0,
    }
}

/// The errors a picture tool may answer with, and the ones a restore may.
fn allowed(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::EditStale
            | ErrorCode::EditRefused
            | ErrorCode::EditUnexpected
            | ErrorCode::EditUnexpectedKept
            | ErrorCode::PagesNotAllowed
            | ErrorCode::PageOutOfRange
            | ErrorCode::InvalidRequest
            | ErrorCode::SnapshotGone
            | ErrorCode::Busy
            | ErrorCode::TooManyPages
            | ErrorCode::UnknownDocument
            | ErrorCode::PageChangeFailed
            | ErrorCode::SourceChanged
            | ErrorCode::SourceUnreadable
    )
}

impl State {
    fn new() -> State {
        let mut engine = Engine::new(&kit::pdfium_dir());
        let hello = engine.handle(Request {
            id: 0,
            body: RequestBody::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
        });
        // A target that cannot load PDFium would "pass" without testing anything: stop instead.
        if let ResponseBody::Error { code, message } = hello.body {
            panic!("PDFium is not usable ({code:?}): {message}");
        }
        State {
            engine,
            file: std::env::temp_dir()
                .join(format!("partridge-fuzz-edit-{}.pdf", std::process::id())),
            next_id: 1,
            sizes: Vec::new(),
        }
    }

    /// Sends a request and checks what every answer must satisfy. `tools` says that the request is one of
    /// the picture tools (or a step back of one): its errors must be on the short list.
    fn ask_as(&mut self, body: RequestBody, tools: bool) -> ResponseBody {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let response = self.engine.handle(Request { id, body });
        assert_eq!(response.id, id);
        check_response_caps(&response);
        let decoded = Response::decode(response.encode()).expect("the app cannot decode an answer");
        assert_eq!(decoded, response, "the encoder changed an answer");
        if let (true, ResponseBody::Error { code, message }) = (tools, &response.body) {
            assert!(allowed(*code), "unexpected error {code:?}: {message}");
        }
        response.body
    }

    fn ask(&mut self, body: RequestBody) -> ResponseBody {
        self.ask_as(body, false)
    }

    fn edit(&mut self, request: EditRequest) -> ResponseBody {
        self.ask_as(RequestBody::Edit(request), true)
    }

    fn open_file(&mut self, bytes: &[u8]) -> Option<(u32, usize)> {
        std::fs::write(&self.file, bytes).expect("write the input file");
        let file = std::fs::File::open(&self.file).expect("open the input file");
        self.engine.set_document(file);
        match self.ask(RequestBody::Open { password: None }) {
            ResponseBody::Opened { doc, pages } => {
                self.sizes = pages.iter().map(|p| [p.width, p.height]).collect();
                Some((doc, pages.len()))
            }
            _ => None,
        }
    }

    fn pictures(&mut self, doc: u32, page: u32) -> Option<Vec<ObjectInfo>> {
        match self.edit(EditRequest::ListObjects { doc, page }) {
            ResponseBody::Edit(EditResponse::Objects { items }) => Some(items),
            ResponseBody::Error { .. } => None,
            other => panic!("unexpected answer to ListObjects: {other:?}"),
        }
    }

    /// The page drawn at `SHOT_SCALE` pixels to the point (finer than the drawing of the check in the engine,
    /// which has about 1.3 pixels to the point on a letter page), with its size in pixels.
    fn shot(&mut self, doc: u32, page: u32) -> Option<(Vec<u8>, (usize, usize))> {
        let [w, h] = *self.sizes.get(page as usize)?;
        let (width, height) = (
            (w * SHOT_SCALE).round().max(1.0) as u32,
            (h * SHOT_SCALE).round().max(1.0) as u32,
        );
        match self.ask(RequestBody::Render {
            doc,
            page,
            width,
            height,
        }) {
            ResponseBody::Rendered { rgba, .. } => Some((rgba, (width as usize, height as usize))),
            _ => None,
        }
    }

    fn text(&mut self, doc: u32, page: u32) -> Option<String> {
        match self.ask(RequestBody::PageText { doc, page }) {
            ResponseBody::PageText { text, .. } => Some(text),
            _ => None,
        }
    }

    fn run(&mut self, data: &[u8]) {
        // The check of a JPEG on the input as it is.
        if let Ok(info) = jpeg::check(data) {
            assert!(data.starts_with(&[0xFF, 0xD8]));
            assert!(info.width >= 1 && info.height >= 1);
            assert!(info.width <= MAX_RENDER_SIDE && info.height <= MAX_RENDER_SIDE);
            assert!(u64::from(info.width) * u64::from(info.height) <= MAX_RENDER_PIXELS);
            assert!(info.components == 1 || info.components == 3);
            assert!(info.scans >= 1);
            let end = data
                .windows(2)
                .rposition(|w| w == [0xFF, 0xD9])
                .expect("an accepted file has its end marker");
            assert!(data[end + 2..]
                .iter()
                .all(|b| matches!(b, 0 | 9 | 10 | 13 | 32)));
        }
        // The cleaner on the input as it is.
        if let Ok(info) = jpeg::check(data) {
            let (cleaned_info, clean) =
                jpeg::check_and_clean(data).expect("the cleaner refused a file the check accepts");
            assert_eq!(cleaned_info, info);
            assert_eq!(jpeg::check(&clean), Ok(info), "the cleaner changed the picture");
            assert!(jpeg::extras(&clean).is_empty(), "an extra is left");
            assert!(clean.len() <= data.len());
            assert_eq!(
                jpeg::check_and_clean(&clean).expect("a cleaned file is cleaned").1,
                clean,
                "the cleaner is not stable"
            );
        }
        let Some((&first, rest)) = data.split_first() else {
            return;
        };
        let mut u = Unstructured::new(rest);
        let kits = fixtures();
        let pick = usize::from(first) % (kits.len() * 2);
        let spoiled = pick >= kits.len();
        let mut bytes = kits[pick % kits.len()].clone();
        if spoiled {
            spoil(&mut u, &mut bytes);
        }
        let Some((doc, pages)) = self.open_file(&bytes) else {
            return;
        };
        self.script(doc, pages, &mut u, data, spoiled);
        self.ask(RequestBody::Close { doc });
    }

    fn script(&mut self, doc: u32, pages: usize, u: &mut Unstructured, data: &[u8], spoiled: bool) {
        let page = u
            .int_in_range(0..=pages.saturating_sub(1) as u32)
            .unwrap_or(0);
        let text_before = if spoiled { None } else { self.text(doc, page) };
        let mut snapshots: Vec<u32> = Vec::new();
        let mut last: Vec<ObjectInfo> = self.pictures(doc, page).unwrap_or_default();
        for _ in 0..STEPS {
            if u.is_empty() {
                break;
            }
            // A picture from the last list (or, now and then, one made up).
            let chosen = if last.is_empty() || u.ratio(1, 8).unwrap_or(false) {
                ObjectInfo {
                    index: u.int_in_range(0..=40u32).unwrap_or(0),
                    token: u.arbitrary().unwrap_or(0),
                    ..*last.first().unwrap_or(&ObjectInfo {
                        index: 0,
                        kind: partridge_protocol::ObjectKind::Image,
                        token: 0,
                        rect: [0.0; 4],
                        pixels: [0, 0],
                        format: partridge_protocol::ImageFormat::Other,
                        abilities: 0,
                    })
                }
            } else {
                last[u.int_in_range(0..=last.len() - 1).unwrap_or(0)]
            };
            let step = u.int_in_range(0..=7u8).unwrap_or(0);
            let before = self.pictures(doc, page);
            let drawn = if spoiled || !(1..=5).contains(&step) {
                None
            } else {
                self.shot(doc, page)
            };
            let answer = match step {
                0 => {
                    let items = self.pictures(doc, page);
                    if let Some(items) = items {
                        last = items;
                    }
                    continue;
                }
                1 => self.edit(EditRequest::MoveImage {
                    doc,
                    page,
                    index: chosen.index,
                    token: chosen.token,
                    dx: number(u),
                    dy: number(u),
                }),
                2 => {
                    let x = number(u);
                    let y = number(u);
                    let w = number(u).abs();
                    let h = number(u).abs();
                    self.edit(EditRequest::ResizeImage {
                        doc,
                        page,
                        index: chosen.index,
                        token: chosen.token,
                        rect: [x, y, x + w, y + h],
                    })
                }
                3 => self.edit(EditRequest::DeleteObject {
                    doc,
                    page,
                    index: chosen.index,
                    token: chosen.token,
                }),
                4 | 5 => {
                    let jpeg = a_jpeg(u, data);
                    let piece = u
                        .int_in_range(1..=MAX_SAVE_CHUNK)
                        .unwrap_or(MAX_SAVE_CHUNK)
                        .clamp(1, 300);
                    let begin = self.edit(EditRequest::ReplaceImageBegin {
                        doc,
                        page,
                        index: chosen.index,
                        token: chosen.token,
                        size: jpeg.len() as u32,
                    });
                    if !matches!(begin, ResponseBody::Edit(EditResponse::ReplaceReady)) {
                        continue;
                    }
                    let mut sent = 0usize;
                    for part in jpeg.chunks(piece) {
                        let ack = self.edit(EditRequest::ReplaceImageChunk {
                            doc,
                            offset: sent as u32,
                            data: part.to_vec(),
                        });
                        sent += part.len();
                        match ack {
                            ResponseBody::Edit(EditResponse::ReplaceAck { received }) => {
                                assert_eq!(received as usize, sent)
                            }
                            other => panic!("unexpected answer to a piece: {other:?}"),
                        }
                    }
                    self.edit(EditRequest::ReplaceImageEnd { doc })
                }
                6 => {
                    let snapshot = match snapshots.last() {
                        Some(s) if u.arbitrary().unwrap_or(true) => *s,
                        _ => u.arbitrary().unwrap_or(0),
                    };
                    let answer = self.ask_as(
                        RequestBody::Pages(PagesRequest::Restore { doc, snapshot }),
                        true,
                    );
                    if let ResponseBody::Pages(PagesResponse::Changed { snapshot: now, .. }) =
                        &answer
                    {
                        snapshots.retain(|s| *s != snapshot);
                        snapshots.push(*now);
                    }
                    if let Some(items) = self.pictures(doc, page) {
                        last = items;
                    }
                    continue;
                }
                _ => {
                    self.save_and_look(doc, page, &text_before);
                    continue;
                }
            };
            self.check_step(
                step,
                &answer,
                &chosen,
                &before,
                &drawn,
                doc,
                page,
                &mut snapshots,
                &text_before,
            );
            if matches!(
                answer,
                ResponseBody::Error {
                    code: ErrorCode::EditUnexpectedKept | ErrorCode::UnknownDocument,
                    ..
                }
            ) {
                return;
            }
            if let Some(items) = self.pictures(doc, page) {
                last = items;
            }
        }
        self.save_and_look(doc, page, &text_before);
    }

    #[allow(clippy::too_many_arguments)]
    fn check_step(
        &mut self,
        step: u8,
        answer: &ResponseBody,
        chosen: &ObjectInfo,
        before: &Option<Vec<ObjectInfo>>,
        drawn: &Option<(Vec<u8>, (usize, usize))>,
        doc: u32,
        page: u32,
        snapshots: &mut Vec<u32>,
        text_before: &Option<String>,
    ) {
        let after = self.pictures(doc, page);
        // An accepted change leaves the drawing of the page as it was but for the boxes of the picture.
        let boxes: Option<Vec<[f32; 4]>> = match answer {
            ResponseBody::Edit(EditResponse::Changed { item } | EditResponse::Replaced { item, .. }) => {
                Some(vec![chosen.rect, item.rect])
            }
            ResponseBody::Edit(EditResponse::Removed { .. }) => Some(vec![chosen.rect]),
            _ => None,
        };
        if let (Some(boxes), Some((was, size))) = (boxes, drawn) {
            if let (Some((now, _)), Some(page_size)) = (self.shot(doc, page), self.sizes.get(page as usize)) {
                let n = differing_outside(was, &now, *size, *page_size, &boxes);
                assert_eq!(n, 0, "an accepted change (step {step}) changed {n} pixels of the rest of the page");
            }
        }
        match answer {
            ResponseBody::Edit(EditResponse::Changed { item }) => {
                assert_eq!(item.index, chosen.index, "another picture came back");
            }
            ResponseBody::Edit(EditResponse::Replaced { item, snapshot }) => {
                assert_eq!(item.index, chosen.index, "another picture came back");
                assert_eq!(item.format, partridge_protocol::ImageFormat::Jpeg);
                snapshots.push(*snapshot);
            }
            ResponseBody::Edit(EditResponse::Removed { snapshot }) => {
                snapshots.push(*snapshot);
                if let (Some(b), Some(a)) = (before, &after) {
                    assert_eq!(
                        a.len() + 1,
                        b.len(),
                        "a delete took more or less than one picture"
                    );
                }
            }
            ResponseBody::Error { code, .. } => {
                // A change that did not happen leaves the page as it was.
                // (A change that was taken back is put back from a copy of the document, which reads
                // back with the same pictures and may spell a number another way.)
                if !matches!(
                    code,
                    ErrorCode::EditUnexpected
                        | ErrorCode::EditUnexpectedKept
                        | ErrorCode::UnknownDocument
                ) {
                    assert_eq!(&after, before, "a refused step ({step}) changed the page");
                }
            }
            _ => {}
        }
        // The pictures that were not named are where they were after a move, a resize or a
        // replacement.
        if let (
            ResponseBody::Edit(EditResponse::Changed { .. } | EditResponse::Replaced { .. }),
            Some(b),
            Some(a),
        ) = (answer, before, &after)
        {
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(b) {
                if x.index != chosen.index {
                    assert_eq!(x, y, "a picture that was not named changed");
                }
            }
        }
        if let (Some(t), Some(now)) = (text_before, self.text(doc, page)) {
            assert_eq!(t, &now, "the text of the page changed");
        }
    }

    fn save_and_look(&mut self, doc: u32, page: u32, text_before: &Option<String>) {
        let ResponseBody::SaveReady { size } = self.ask(RequestBody::SaveBegin { doc }) else {
            return;
        };
        let mut saved = Vec::with_capacity(size as usize);
        while (saved.len() as u32) < size {
            let len = (size - saved.len() as u32).min(MAX_SAVE_CHUNK as u32);
            match self.ask(RequestBody::SaveChunk {
                doc,
                offset: saved.len() as u32,
                len,
            }) {
                ResponseBody::SaveData { data, .. } => saved.extend_from_slice(&data),
                other => panic!("unexpected answer to a piece of the save: {other:?}"),
            }
        }
        self.ask(RequestBody::SaveEnd { doc });
        let count = self.pictures(doc, page).map(|p| p.len());
        let Some((again, pages)) = self.open_file(&saved) else {
            return;
        };
        if (page as usize) < pages {
            if let (Some(count), Some(now)) = (count, self.pictures(again, page)) {
                assert_eq!(count, now.len(), "the saved file has other pictures");
            }
            if let (Some(t), Some(now)) = (text_before, self.text(again, page)) {
                assert_eq!(t, &now, "the saved file has other text");
            }
        }
        self.ask(RequestBody::Close { doc: again });
    }
}

fuzz_target!(|data: &[u8]| {
    STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        slot.get_or_insert_with(State::new).run(data);
    });
});
