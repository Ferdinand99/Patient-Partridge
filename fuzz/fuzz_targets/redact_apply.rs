#![no_main]
//! The redaction of whole objects and of parts of runs of text (`partridge_engine::redact`, marks of
//! kind `Objects` or `Partial`) through the engine's own request handler: plan, apply, the picture
//! tools before and after, and a save that is opened again.
//!
//! The first two bytes pick the document: one of the redaction corpus of the test kit (the app's own
//! files and every hiding place), or a page of pictures, as it is or with bytes spoiled (a byte
//! changed, the end cut off, a window overwritten). The rest is a script of up to twelve steps: plan
//! a redaction of one to four marks (in user space or on the page as it is drawn, made up or over
//! the case's own regions, with or without flattening what is refused and emptying shared fields),
//! apply the last plan (or a made-up one), list, delete or move a picture, save and open again, and
//! (in builds with debug assertions, as cargo fuzz builds) make the next new picture of a partial
//! redaction read back one sample off, so that the picture goes whole.
//!
//! What is checked:
//!
//! - every answer is inside the caps and survives the encoder and the decoder of the protocol (a
//!   plan carries its needles, and its frame is a secret);
//! - an error is one of a short list (a refusal, a stale plan, a page that does not exist, an
//!   encrypted or unreadable document, a document too large to make flat): never `Internal`, never
//!   `RenderFailed`;
//! - a plan that applies has a clean verdict and no refusal, and its apply is accepted (nothing
//!   changes the document in between); an apply of any other plan is refused and changes nothing;
//! - a plan never lists more items than the caps, and its needles are needles the protocol carries;
//! - after an apply, the file a save writes passes the layers of the self-check (`selfcheck::scan`)
//!   against the needles and the scrub of the plan: the differential rule of the plan's own check,
//!   on what is written;
//! - a plan made before a picture tool changed the document is not applied after it.
//!
//! PDFium is a prebuilt library without coverage instrumentation: the seeds and the corpus are the
//! way into it.

use std::cell::RefCell;
use std::path::PathBuf;

use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use partridge_engine::selfcheck::scan;
use partridge_engine::Engine;
use partridge_fuzz::check_response_caps;
use partridge_protocol::{
    CheckSpec, EditRequest, EditResponse, ErrorCode, Mark, MarkKind, PlanSpec, RedactPlan,
    RedactRequest, RedactResponse, Request, RequestBody, Response, ResponseBody, Verdict,
    MAX_SAVE_CHUNK, PROTOCOL_VERSION,
};
use partridge_testkit as kit;

const STEPS: usize = 12;

struct State {
    engine: Engine,
    file: PathBuf,
    next_id: u32,
    cases: Vec<(Vec<u8>, Vec<[f32; 5]>)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn allowed(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::RedactRefused
            | ErrorCode::RedactStale
            | ErrorCode::PageOutOfRange
            | ErrorCode::InvalidRequest
            | ErrorCode::ScrubEncrypted
            | ErrorCode::ScrubUnreadable
            | ErrorCode::ScrubUnchecked
            | ErrorCode::SaveTooLarge
            | ErrorCode::SaveFailed
            | ErrorCode::FlattenTooLarge
            | ErrorCode::FlattenFailed
            | ErrorCode::FlattenSharedDocument
            | ErrorCode::FlattenUserUnit
            | ErrorCode::EditStale
            | ErrorCode::EditRefused
            | ErrorCode::EditUnexpected
            | ErrorCode::EditUnexpectedKept
            | ErrorCode::PagesNotAllowed
            | ErrorCode::SnapshotGone
            | ErrorCode::Busy
            | ErrorCode::Corrupt
            | ErrorCode::UnknownDocument
            | ErrorCode::SourceChanged
            | ErrorCode::SourceUnreadable
    )
}

fn spoil(u: &mut Unstructured, bytes: &mut [u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    match u.int_in_range(0..=3u8).unwrap_or(0) {
        0 => bytes.len(),
        1 => {
            for _ in 0..u.int_in_range(1..=6u8).unwrap_or(1) {
                let at = u.int_in_range(0..=bytes.len() - 1).unwrap_or(0);
                bytes[at] = u.arbitrary().unwrap_or(0);
            }
            bytes.len()
        }
        2 => u.int_in_range(0..=bytes.len()).unwrap_or(bytes.len()),
        _ => {
            let at = u.int_in_range(0..=bytes.len() - 1).unwrap_or(0);
            let n = u
                .int_in_range(1..=32usize)
                .unwrap_or(1)
                .min(bytes.len() - at);
            for b in &mut bytes[at..at + n] {
                *b = u.arbitrary().unwrap_or(0);
            }
            bytes.len()
        }
    }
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
        if let ResponseBody::Error { code, message } = hello.body {
            panic!("PDFium is not usable ({code:?}): {message}");
        }
        let mut cases: Vec<(Vec<u8>, Vec<[f32; 5]>)> = kit::redact::redaction_cases()
            .into_iter()
            .map(|c| {
                let regions = c
                    .marks
                    .check_spec()
                    .regions
                    .iter()
                    .map(|r| [r.page as f32, r.rect[0], r.rect[1], r.rect[2], r.rect[3]])
                    .collect();
                (c.pdf, regions)
            })
            .collect();
        cases.push((kit::pictures_pdf(), vec![[0.0, 72.0, 72.0, 300.0, 300.0]]));
        cases.push((kit::pictures_rotated_pdf(90), Vec::new()));
        cases.push((kit::pictures_two_pages_pdf(), Vec::new()));
        State {
            engine,
            file: std::env::temp_dir()
                .join(format!("partridge-fuzz-redact-{}.pdf", std::process::id())),
            next_id: 1,
            cases,
        }
    }

    fn ask(&mut self, body: RequestBody) -> ResponseBody {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let response = self.engine.handle(Request { id, body });
        assert_eq!(response.id, id);
        check_response_caps(&response);
        let decoded = Response::decode(response.encode()).expect("the app cannot decode an answer");
        assert_eq!(decoded, response, "the encoder changed an answer");
        if let ResponseBody::Error { code, message } = &response.body {
            assert!(allowed(*code), "unexpected error {code:?}: {message}");
        }
        response.body
    }

    fn open(&mut self, bytes: &[u8]) -> Option<(u32, usize)> {
        std::fs::write(&self.file, bytes).expect("write the input file");
        let file = std::fs::File::open(&self.file).expect("open the input file");
        self.engine.set_document(file);
        let id = self.next_id;
        self.next_id += 1;
        match self
            .engine
            .handle(Request {
                id,
                body: RequestBody::Open { password: None },
            })
            .body
        {
            ResponseBody::Opened { doc, pages } => Some((doc, pages.len())),
            _ => None,
        }
    }

    fn save(&mut self, doc: u32) -> Option<Vec<u8>> {
        let ResponseBody::SaveReady { size } = self.ask(RequestBody::SaveBegin { doc }) else {
            return None;
        };
        let mut out = Vec::new();
        while (out.len() as u32) < size {
            let len = (MAX_SAVE_CHUNK as u32).min(size - out.len() as u32);
            match self.ask(RequestBody::SaveChunk {
                doc,
                offset: out.len() as u32,
                len,
            }) {
                ResponseBody::SaveData { data, .. } => out.extend_from_slice(&data),
                _ => return None,
            }
        }
        self.ask(RequestBody::SaveEnd { doc });
        Some(out)
    }

    fn run(&mut self, data: &[u8]) {
        // A read-back spoiled by an earlier input and not used is not carried into this one.
        #[cfg(debug_assertions)]
        partridge_engine::redact::pixels::unspoil_read_back_for_tests();
        let mut u = Unstructured::new(data);
        let pick = u.int_in_range(0..=self.cases.len() - 1).unwrap_or(0);
        let (mut bytes, regions) = self.cases[pick].clone();
        let keep = spoil(&mut u, &mut bytes);
        bytes.truncate(keep);
        let Some((mut doc, mut pages)) = self.open(&bytes) else {
            return;
        };
        let mut last: Option<RedactPlan> = None;
        for _ in 0..STEPS {
            if u.is_empty() {
                break;
            }
            match u.int_in_range(0..=6u8).unwrap_or(0) {
                0 | 1 => {
                    let n = u.int_in_range(1..=4usize).unwrap_or(1);
                    let mut marks = Vec::with_capacity(n);
                    for _ in 0..n {
                        let own = !regions.is_empty() && u.arbitrary().unwrap_or(false);
                        let mark = if own {
                            let r = regions[u.int_in_range(0..=regions.len() - 1).unwrap_or(0)];
                            Mark {
                                page: r[0] as u32,
                                rect: [r[1], r[2], r[3], r[4]],
                                kind: if u.arbitrary().unwrap_or(false) {
                                    MarkKind::Partial
                                } else {
                                    MarkKind::Objects
                                },
                                drawn: false,
                            }
                        } else {
                            let x = f32::from(u.int_in_range(-50i16..=700).unwrap_or(0));
                            let y = f32::from(u.int_in_range(-50i16..=900).unwrap_or(0));
                            let w = f32::from(u.int_in_range(1u16..=400).unwrap_or(10));
                            let h = f32::from(u.int_in_range(1u16..=400).unwrap_or(10));
                            Mark {
                                page: u.int_in_range(0..=pages.max(1) as u32).unwrap_or(0),
                                rect: [x, y, x + w, y + h],
                                kind: if u.arbitrary().unwrap_or(false) {
                                    MarkKind::Partial
                                } else {
                                    MarkKind::Objects
                                },
                                drawn: u.arbitrary().unwrap_or(false),
                            }
                        };
                        marks.push(mark);
                    }
                    let spec = PlanSpec {
                        marks,
                        fill: [0, 0, 0],
                        flatten_refused: u.arbitrary().unwrap_or(false),
                        clear_shared_fields: u.arbitrary().unwrap_or(false),
                        foreign: match u.int_in_range(0..=2u8).unwrap_or(0) {
                            1 => partridge_protocol::ForeignRedacts::Apply,
                            2 => partridge_protocol::ForeignRedacts::Remove,
                            _ => partridge_protocol::ForeignRedacts::Keep,
                        },
                    };
                    last = match self.ask(RequestBody::Redact(RedactRequest::Plan { doc, spec })) {
                        ResponseBody::Redact(RedactResponse::Planned(plan)) => {
                            if plan.applies() {
                                assert_eq!(plan.verdict, Verdict::Clean);
                                assert!(plan.refusals.is_empty());
                            }
                            assert!(plan.spec.needles.iter().all(|n| n.is_valid()));
                            Some(*plan)
                        }
                        ResponseBody::Error { .. } => None,
                        other => panic!("unexpected answer to a plan: {other:?}"),
                    };
                }
                2 => {
                    let made_up = u.arbitrary().unwrap_or(false);
                    let plan = last.take();
                    let id = match (&plan, made_up) {
                        (Some(p), false) => p.id,
                        _ => u.arbitrary().unwrap_or(0),
                    };
                    let applies = plan.as_ref().is_some_and(|p| p.applies() && p.id == id);
                    match self.ask(RequestBody::Redact(RedactRequest::Apply { doc, plan: id })) {
                        ResponseBody::Redact(RedactResponse::Applied(_)) => {
                            assert!(applies, "an apply of a plan that does not apply");
                            let plan = plan.expect("an applied plan");
                            if let Some(out) = self.save(doc) {
                                let spec = CheckSpec {
                                    scrub: plan.spec.scrub,
                                    needles: plan.spec.needles.clone(),
                                    regions: Vec::new(),
                                };
                                if !spec.is_empty() {
                                    assert_eq!(
                                        scan(&out, &spec),
                                        Verdict::Clean,
                                        "the saved file of a clean plan is not clean"
                                    );
                                }
                            }
                        }
                        ResponseBody::Error { code, .. } => {
                            assert!(
                                !applies || code == ErrorCode::SourceChanged,
                                "the apply of a plan that applies was refused: {code:?}"
                            );
                        }
                        other => panic!("unexpected answer to an apply: {other:?}"),
                    }
                }
                3 => {
                    // A picture tool in between makes the last plan stale. The engine counts every
                    // request that may change the document, also one that is refused, so a plan
                    // made before any of them is stale.
                    let page = u.int_in_range(0..=pages.max(1) as u32).unwrap_or(0);
                    if let ResponseBody::Edit(EditResponse::Objects { items }) =
                        self.ask(RequestBody::Edit(EditRequest::ListObjects { doc, page }))
                    {
                        if let Some(item) = items.first() {
                            let _ = self.ask(RequestBody::Edit(EditRequest::DeleteObject {
                                doc,
                                page,
                                index: item.index,
                                token: item.token,
                            }));
                            if let Some(p) = last.take() {
                                let stale = self.ask(RequestBody::Redact(RedactRequest::Apply {
                                    doc,
                                    plan: p.id,
                                }));
                                assert!(
                                    matches!(stale, ResponseBody::Error { .. }),
                                    "a plan made before a change was applied after it"
                                );
                            }
                        }
                    }
                }
                4 => {
                    if let Some(out) = self.save(doc) {
                        self.ask(RequestBody::Close { doc });
                        match self.open(&out) {
                            Some((d, p)) => {
                                doc = d;
                                pages = p;
                                last = None;
                            }
                            None => return,
                        }
                    }
                }
                5 => {
                    let _ = self.ask(RequestBody::Redact(RedactRequest::Survey { doc }));
                }
                _ => {
                    // The next new picture reads back as another one than was written: the
                    // picture goes whole (the read-back that holds every new picture).
                    #[cfg(debug_assertions)]
                    partridge_engine::redact::pixels::spoil_next_read_back_for_tests();
                }
            }
        }
        self.ask(RequestBody::Close { doc });
    }
}

fuzz_target!(|data: &[u8]| {
    STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        slot.get_or_insert_with(State::new).run(data);
    });
});
