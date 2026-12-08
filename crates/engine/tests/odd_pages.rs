//! A document whose page tree holds a page that says it is something else than a page (a `/Type`
//! that is not `/Page`): PDFium counts it, cannot find it again, and stops while it writes the
//! content of any page of such a document (found by the fuzz target `redact_apply`). Every path
//! that has PDFium write page content, or rewrites the pages, refuses such a document; the page
//! tools that only change a page's dictionary go on, and those that change the list refuse it.

mod common;

use common::{ask, engine, open, save_all};
use partridge_protocol::{
    EditRequest, EditResponse, ErrorCode, FlattenSpec, ForeignRedacts, Mark, MarkKind,
    PagesRequest, PlanSpec, RedactRequest, RequestBody, ResponseBody, ScrubSet,
    FLATTEN_DEFAULT_DPI,
};
use partridge_testkit::scrub::{file, s, v};

/// Two pages, the first with a picture; the second page's `/Type` is `t`.
fn document(t: &str) -> Vec<u8> {
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R 7 0 R] /Count 2 >>")),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 6 0 R >> >> /Contents 5 0 R >>"),
        ),
        (
            5,
            s(
                "",
                b"q 100 0 0 100 50 50 cm /Im1 Do Q BT /F1 12 Tf 40 360 Td (Page one) Tj ET",
            ),
        ),
        (
            6,
            s(
                "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8",
                &[255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30],
            ),
        ),
        (
            7,
            v(&format!(
                "<< /Type /{t} /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 8 0 R >>"
            )),
        ),
        (8, s("", b"BT /F1 12 Tf 40 360 Td (Page two) Tj ET")),
    ];
    file(&objs, "", false, &[])
}

/// The document as it is, and as PDFium writes it again (the odd type stays).
fn both(e: &mut partridge_engine::Engine) -> Vec<Vec<u8>> {
    let raw = document("Pagex");
    let d = open(e, &raw, None).unwrap();
    let saved = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    vec![raw, saved]
}

fn code(body: ResponseBody) -> Option<ErrorCode> {
    match body {
        ResponseBody::Error { code, .. } => Some(code),
        _ => None,
    }
}

/// The answer to `request(doc, picture index, token)` on each form of the odd document.
fn each(
    e: &mut partridge_engine::Engine,
    request: impl Fn(u32, u32, u64) -> RequestBody,
) -> Vec<Option<ErrorCode>> {
    let mut out = Vec::new();
    for raw in both(e) {
        let d = open(e, &raw, None).unwrap();
        let ResponseBody::Edit(EditResponse::Objects { items }) = ask(
            e,
            RequestBody::Edit(EditRequest::ListObjects { doc: d, page: 0 }),
        ) else {
            panic!("the pictures of the first page are not listed");
        };
        let (index, token) = (items[0].index, items[0].token);
        out.push(code(ask(e, request(d, index, token))));
        let _ = ask(e, RequestBody::Close { doc: d });
    }
    out
}

#[test]
fn the_picture_tools_refuse_a_document_with_a_page_of_another_type() {
    let mut guard = engine();
    let e = &mut guard.0;
    let refused = vec![Some(ErrorCode::EditRefused); 2];
    assert_eq!(
        each(e, |doc, index, token| RequestBody::Edit(
            EditRequest::MoveImage {
                doc,
                page: 0,
                index,
                token,
                dx: 5.0,
                dy: 5.0,
            }
        )),
        refused
    );
    assert_eq!(
        each(e, |doc, index, token| RequestBody::Edit(
            EditRequest::ResizeImage {
                doc,
                page: 0,
                index,
                token,
                rect: [40.0, 40.0, 200.0, 200.0],
            }
        )),
        refused
    );
    assert_eq!(
        each(e, |doc, index, token| RequestBody::Edit(
            EditRequest::DeleteObject {
                doc,
                page: 0,
                index,
                token,
            }
        )),
        refused
    );
    assert_eq!(
        each(e, |doc, index, token| RequestBody::Edit(
            EditRequest::ReplaceImageBegin {
                doc,
                page: 0,
                index,
                token,
                size: 100,
            }
        )),
        refused
    );
    // The same document with its second page a page: the picture moves.
    let raw = document("Page");
    let d = open(e, &raw, None).unwrap();
    let ResponseBody::Edit(EditResponse::Objects { items }) = ask(
        e,
        RequestBody::Edit(EditRequest::ListObjects { doc: d, page: 0 }),
    ) else {
        panic!()
    };
    let moved = ask(
        e,
        RequestBody::Edit(EditRequest::MoveImage {
            doc: d,
            page: 0,
            index: items[0].index,
            token: items[0].token,
            dx: 5.0,
            dy: 5.0,
        }),
    );
    assert_eq!(code(moved), None);
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn flatten_scrub_and_redaction_refuse_a_document_with_a_page_of_another_type() {
    let mut guard = engine();
    let e = &mut guard.0;
    for raw in both(e) {
        let d = open(e, &raw, None).unwrap();
        for into_new in [false, true] {
            let flat = ask(
                e,
                RequestBody::Redact(RedactRequest::Flatten {
                    doc: d,
                    spec: FlattenSpec {
                        pages: if into_new { Vec::new() } else { vec![0] },
                        dpi: FLATTEN_DEFAULT_DPI,
                        gray: false,
                        burn: Vec::new(),
                        into_new,
                        drop_shared: false,
                    },
                }),
            );
            assert_eq!(code(flat), Some(ErrorCode::FlattenFailed), "{into_new}");
        }
        let scrub = ask(
            e,
            RequestBody::Redact(RedactRequest::Scrub {
                doc: d,
                set: ScrubSet::REQUIRED,
            }),
        );
        assert_eq!(code(scrub), Some(ErrorCode::ScrubUnreadable));
        let plan = ask(
            e,
            RequestBody::Redact(RedactRequest::Plan {
                doc: d,
                spec: PlanSpec {
                    marks: vec![Mark {
                        page: 0,
                        rect: [40.0, 40.0, 160.0, 160.0],
                        kind: MarkKind::Objects,
                        drawn: false,
                    }],
                    fill: [0, 0, 0],
                    flatten_refused: true,
                    clear_shared_fields: true,
                    foreign: ForeignRedacts::Keep,
                },
            }),
        );
        assert_eq!(code(plan), Some(ErrorCode::RedactRefused));
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

#[test]
fn page_tools_turn_pages_but_do_not_change_the_list_of_such_a_document() {
    let mut guard = engine();
    let e = &mut guard.0;
    for raw in both(e) {
        let d = open(e, &raw, None).unwrap();
        // Turning a page changes its dictionary, not its content.
        let turned = ask(
            e,
            RequestBody::Pages(PagesRequest::Rotate {
                doc: d,
                pages: vec![0],
                turns: 1,
            }),
        );
        assert_eq!(code(turned), None);
        for change in [
            PagesRequest::Delete {
                doc: d,
                pages: vec![0],
            },
            PagesRequest::InsertBlank {
                doc: d,
                at: 0,
                width: 200.0,
                height: 200.0,
            },
        ] {
            assert_eq!(
                code(ask(e, RequestBody::Pages(change))),
                Some(ErrorCode::PageChangeFailed)
            );
        }
        // The document still saves.
        assert!(!save_all(e, d).is_empty());
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}
