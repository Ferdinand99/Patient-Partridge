//! The ground the editing features of the engine stand on:
//!
//! - The file is pinned in memory at the first change, so that the work of the user survives what
//!   happens to the file on the disk afterwards: a rewrite in place, a cut, a share that drops. A
//!   pin that cannot be made whole refuses the change; a file over the limit is watched as before.
//! - A change is checked by its result (`changecheck`): a snapshot before and after, compared
//!   against what the change was meant to do.
//! - Filling in a field changes that field and nothing else. A fill that clears or hides another
//!   field is taken back when a copy was made first, and is otherwise kept, with the document
//!   marked: no more fills, and no save over the original.
//!
//! These tests run the engine in this process, without the sandbox. The pin with the sandbox and
//! real files is in `tests/save_process.rs`.

mod common;

use std::collections::BTreeSet;

use common::*;
use partridge_engine::changecheck::{self, DeviationKind, Expect, Item, Pages, Scope};
use partridge_protocol::{field_flag, ErrorCode, FormField, FormValue, RequestBody, ResponseBody};
use partridge_testkit as kit;
use pdfium_render::prelude::*;

/// Opens `bytes` through a file the test controls.
fn open_controlled(e: &mut partridge_engine::Engine, bytes: &[u8]) -> (u32, Controls) {
    let (file, controls) = ControlledFile::new(bytes);
    e.set_document_source(Box::new(file));
    let ResponseBody::Opened { doc, .. } = ask(e, RequestBody::Open { password: None }) else {
        panic!("the document did not open");
    };
    (doc, controls)
}

fn add_note(e: &mut partridge_engine::Engine, doc: u32, text: &str) -> ResponseBody {
    ask(
        e,
        RequestBody::AddNote {
            doc,
            page: 0,
            x: 100.0,
            y: 100.0,
            color: YELLOW,
            text: text.into(),
        },
    )
}

/// `(pinned, unexpected)` as `DocInfo` says them.
fn marks(e: &mut partridge_engine::Engine, doc: u32) -> (bool, bool) {
    match ask(e, RequestBody::DocInfo { doc }) {
        ResponseBody::DocInfo {
            pinned, unexpected, ..
        } => (pinned, unexpected),
        other => panic!("{other:?}"),
    }
}

/// Another version of the file, as another program would write it: the same size, other bytes.
fn scribble(controls: &Controls) {
    let mut data = controls.data.lock().unwrap();
    let len = data.len();
    for (i, byte) in data.iter_mut().enumerate() {
        *byte = b"another program wrote this "[i % 27];
    }
    assert_eq!(data.len(), len);
}

// ---- the pin -------------------------------------------------------------------------------

#[test]
fn a_change_pins_the_file_and_a_rewrite_after_it_loses_nothing() {
    let mut guard = engine();
    let e = &mut guard.0;
    // Mostly an object nobody reads: the engine has read little of the file when the change comes.
    let (doc, controls) = open_controlled(e, &kit::padded_pdf(512 * 1024));
    assert_eq!(marks(e, doc), (false, false));
    assert!(matches!(
        add_note(e, doc, "kept"),
        ResponseBody::Annot { .. }
    ));
    assert_eq!(marks(e, doc), (true, false));

    // Rewritten in place, then cut, then gone.
    scribble(&controls);
    controls.data.lock().unwrap().truncate(100);
    controls.fail_reads_of_block(0);

    // Reading, describing and saving all go on from the copy in memory.
    assert_eq!(list(e, doc, 0).len(), 1);
    assert_eq!(marks(e, doc), (true, false));
    let saved = save_all(e, doc);
    // And more changes can be made.
    assert!(matches!(
        add_note(e, doc, "more"),
        ResponseBody::Annot { .. }
    ));
    ask(e, RequestBody::Close { doc });
    let copy = open(e, &saved, None).unwrap();
    assert_eq!(list(e, copy, 0).len(), 1, "the note is in the saved file");
    ask(e, RequestBody::Close { doc: copy });
}

#[test]
fn a_file_that_changed_before_the_first_change_refuses_it() {
    let mut guard = engine();
    let e = &mut guard.0;
    let (doc, controls) = open_controlled(e, &kit::simple_pdf(2));
    // The engine has read the start of the file; another program now rewrites it.
    assert!(page_text(e, doc, 0).0.contains("Page 1"));
    scribble(&controls);
    assert_eq!(error_code(add_note(e, doc, "no")), ErrorCode::SourceChanged);
    assert_eq!(marks_or_error(e, doc), Err(ErrorCode::SourceChanged));
    ask(e, RequestBody::Close { doc });
}

fn marks_or_error(e: &mut partridge_engine::Engine, doc: u32) -> Result<(bool, bool), ErrorCode> {
    match ask(e, RequestBody::DocInfo { doc }) {
        ResponseBody::DocInfo {
            pinned, unexpected, ..
        } => Ok((pinned, unexpected)),
        ResponseBody::Error { code, .. } => Err(code),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_read_that_fails_during_the_pin_refuses_the_change_and_a_later_one_works() {
    let mut guard = engine();
    let e = &mut guard.0;
    let bytes = kit::padded_pdf(512 * 1024);
    let (doc, controls) = open_controlled(e, &bytes);
    // A block in the middle, which PDFium has not read: only the pin reads it.
    controls.fail_reads_of_block(8);
    assert_eq!(
        error_code(add_note(e, doc, "no")),
        ErrorCode::SourceUnreadable
    );
    // Nothing was changed, and nothing is held against the file: the pin's own read failed.
    assert!(list(e, doc, 0).is_empty());
    assert_eq!(marks(e, doc), (false, false));
    controls.reads_work_again();
    assert!(matches!(
        add_note(e, doc, "yes"),
        ResponseBody::Annot { .. }
    ));
    assert_eq!(marks(e, doc), (true, false));
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_file_over_the_limit_is_changed_as_before_and_a_rewrite_still_stops_the_save() {
    let mut guard = engine();
    let e = &mut guard.0;
    e.set_pin_limit_for_tests(1024);
    let (doc, controls) = open_controlled(e, &kit::simple_pdf(2));
    let changed = add_note(e, doc, "kept in memory only");
    e.set_pin_limit_for_tests(partridge_protocol::MAX_SAVE_BYTES as u64);
    assert!(matches!(changed, ResponseBody::Annot { .. }), "{changed:?}");
    assert_eq!(marks(e, doc), (false, false));
    scribble(&controls);
    assert_eq!(
        error_code(ask(e, RequestBody::SaveBegin { doc })),
        ErrorCode::SourceChanged
    );
    ask(e, RequestBody::Close { doc });
}

#[test]
fn every_kind_of_change_pins_the_file() {
    let mut guard = engine();
    let e = &mut guard.0;
    let changes: Vec<fn(u32) -> RequestBody> = vec![
        |doc| RequestBody::AddNote {
            doc,
            page: 0,
            x: 10.0,
            y: 10.0,
            color: YELLOW,
            text: "a".into(),
        },
        |doc| {
            RequestBody::Pages(partridge_protocol::PagesRequest::Rotate {
                doc,
                pages: vec![0],
                turns: 1,
            })
        },
        |doc| {
            RequestBody::Pages(partridge_protocol::PagesRequest::InsertBlank {
                doc,
                at: 0,
                width: 200.0,
                height: 200.0,
            })
        },
    ];
    for change in changes {
        let (doc, controls) = open_controlled(e, &kit::padded_pdf(256 * 1024));
        let answer = ask(e, change(doc));
        assert!(!matches!(answer, ResponseBody::Error { .. }), "{answer:?}");
        assert!(marks(e, doc).0, "{answer:?}");
        scribble(&controls);
        let saved = save_all(e, doc);
        assert!(saved.starts_with(b"%PDF-"));
        ask(e, RequestBody::Close { doc });
    }
}

// ---- the change check on real documents ---------------------------------------------------

#[test]
fn a_snapshot_sees_a_new_object_and_the_expectation_lets_it_through() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::simple_pdf(2), None).unwrap();
    let scope = Scope::everything(Pages::All);
    let take = |e: &mut partridge_engine::Engine| {
        e.edit_for_tests(doc, |d| changecheck::snapshot(d, &scope))
            .unwrap()
            .unwrap()
    };
    let before = take(e);
    assert_eq!(before.page_count, 2);
    assert_eq!(before.pages.len(), 2);
    assert!(!before.pages[0].objects.as_ref().unwrap().is_empty());
    // Nothing changed: no deviation, and two snapshots of the same pages are equal.
    assert_eq!(take(e), before);

    e.edit_for_tests(doc, |document| {
        let font = document.fonts_mut().helvetica();
        let mut page = document.pages().get(1).unwrap();
        page.objects_mut()
            .create_text_object(
                PdfPoints::new(100.0),
                PdfPoints::new(300.0),
                "added",
                font,
                PdfPoints::new(18.0),
            )
            .unwrap();
        page.regenerate_content().unwrap();
    })
    .unwrap();
    let after = take(e);
    let found = changecheck::diff(&before, &after, &Expect::Nothing);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].page, Some(1));
    assert_eq!(found[0].kind, DeviationKind::ObjectCount);
    let added = Expect::Added {
        page: 1,
        objects: 1,
        annots: 0,
    };
    assert_eq!(changecheck::check(&before, &after, &added), Ok(()));
    // The same object on the other page is not what was expected.
    let elsewhere = Expect::Added {
        page: 0,
        objects: 1,
        annots: 0,
    };
    assert!(changecheck::check(&before, &after, &elsewhere).is_err());
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_snapshot_sees_a_removed_object_and_a_changed_text() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::simple_pdf(1), None).unwrap();
    let scope = Scope::everything(Pages::These(vec![0]));
    let before = e
        .edit_for_tests(doc, |d| changecheck::snapshot(d, &scope))
        .unwrap()
        .unwrap();
    let count = before.pages[0].objects.as_ref().unwrap().len();
    // The text object of the page is the one to take away.
    let text_at = before.pages[0]
        .objects
        .as_ref()
        .unwrap()
        .iter()
        .position(|o| o.kind == 1)
        .expect("a text object");
    e.edit_for_tests(doc, |document| {
        let mut page = document.pages().get(0).unwrap();
        page.objects_mut().remove_object_at_index(text_at).unwrap();
        page.regenerate_content().unwrap();
    })
    .unwrap();
    let after = e
        .edit_for_tests(doc, |d| changecheck::snapshot(d, &scope))
        .unwrap()
        .unwrap();
    assert_eq!(after.pages[0].objects.as_ref().unwrap().len(), count - 1);
    let removed = Expect::Removed(BTreeSet::from([Item::Object {
        page: 0,
        index: text_at as u32,
    }]));
    assert_eq!(changecheck::check(&before, &after, &removed), Ok(()));
    let wrong = Expect::Removed(BTreeSet::from([Item::Object {
        page: 0,
        index: (text_at as u32 + 1) % count as u32,
    }]));
    assert!(changecheck::check(&before, &after, &wrong).is_err());
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_snapshot_of_a_page_that_is_not_there_cannot_be_taken() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::simple_pdf(1), None).unwrap();
    let scope = Scope::annotations(Pages::These(vec![3]));
    let taken = e
        .edit_for_tests(doc, |d| changecheck::snapshot(d, &scope))
        .unwrap();
    assert!(taken.is_err());
    ask(e, RequestBody::Close { doc });
}

// ---- filling in a form changes that field and nothing else ---------------------------------

fn fields(e: &mut partridge_engine::Engine, doc: u32) -> Vec<FormField> {
    match ask(e, RequestBody::ListFormFields { doc, page: 0 }) {
        ResponseBody::FormFields { fields } => fields,
        other => panic!("{other:?}"),
    }
}

fn field(list: &[FormField], name: &str) -> FormField {
    list.iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no field {name}"))
        .clone()
}

fn fill(e: &mut partridge_engine::Engine, doc: u32, f: &FormField, text: &str) -> ResponseBody {
    ask(
        e,
        RequestBody::SetFormField {
            doc,
            page: 0,
            index: f.index,
            name: f.name.clone(),
            value: FormValue::Text(text.into()),
        },
    )
}

/// A form whose field `target` sets off `action` when it gets the focus, with `keep` ("kept") and
/// `plain` next to it. The engine's search would leave `target` alone; the test makes it blind, as
/// a file made to get round the search would.
fn blind_form(e: &mut partridge_engine::Engine, action: &str, found_actions: bool) -> u32 {
    let bytes = kit::forms_action_pdf(&[], &format!("/AA << /Fo {action} >>"), false);
    let doc = open(e, &bytes, None).unwrap();
    let _ = ask(e, RequestBody::FormInfo { doc });
    // The search sees through it ...
    assert!(field(&fields(e, doc), "target").has(field_flag::ACTION_BLOCKED));
    // ... unless it is blind.
    assert!(e.blind_form_scan_for_tests(doc, found_actions));
    assert!(!field(&fields(e, doc), "target").has(field_flag::ACTION_BLOCKED));
    doc
}

const RESET: &str = "<< /S /ResetForm >>";
const HIDE_KEEP: &str = "<< /S /Hide /T (keep) >>";

#[test]
fn a_fill_that_clears_another_field_is_taken_back() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = blind_form(e, RESET, true);
    let target = field(&fields(e, doc), "target");
    let answer = fill(e, doc, &target, "typed");
    assert_eq!(error_code(answer), ErrorCode::EditUnexpected);
    // The document is as it was: `keep` holds its value, `target` is empty.
    let now = fields(e, doc);
    assert_eq!(field(&now, "keep").value, "kept");
    assert_eq!(field(&now, "target").value, "");
    // The form goes on working, and nothing is marked against the document.
    let plain = field(&now, "plain");
    match fill(e, doc, &plain, "fine") {
        ResponseBody::FormFields { fields } => {
            assert_eq!(field(&fields, "plain").value, "fine");
            assert_eq!(field(&fields, "keep").value, "kept");
        }
        other => panic!("{other:?}"),
    }
    assert!(!marks(e, doc).1);
    // The saved file has `keep` as it was.
    let saved = save_all(e, doc);
    assert!(contains(&saved, b"kept"));
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_fill_that_hides_another_field_is_taken_back() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = blind_form(e, HIDE_KEEP, true);
    let target = field(&fields(e, doc), "target");
    assert_eq!(
        error_code(fill(e, doc, &target, "typed")),
        ErrorCode::EditUnexpected
    );
    // `keep` is still listed: a hidden field would not be.
    let now = fields(e, doc);
    assert_eq!(field(&now, "keep").value, "kept");
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_fill_that_does_too_much_without_a_copy_is_kept_and_the_document_is_marked() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = blind_form(e, RESET, false);
    let target = field(&fields(e, doc), "target");
    assert_eq!(
        error_code(fill(e, doc, &target, "typed")),
        ErrorCode::EditUnexpectedKept
    );
    // The reset happened, and stays: it could not be taken back.
    assert_eq!(field(&fields(e, doc), "keep").value, "");
    // No more fills, and the document says so to a save.
    let plain = field(&fields(e, doc), "plain");
    assert_eq!(
        error_code(fill(e, doc, &plain, "no")),
        ErrorCode::FormFieldRefused
    );
    assert_eq!(marks(e, doc), (true, true));
    ask(e, RequestBody::Close { doc });
}

#[test]
fn an_ordinary_fill_changes_only_its_field_and_passes_the_check() {
    let mut guard = engine();
    let e = &mut guard.0;
    // A form with a reset button: the search found a reset, so every fill is made on a copy.
    for bytes in [
        kit::forms_clear_pdf(false),
        kit::forms_clear_pdf(true),
        kit::forms_pdf(),
    ] {
        let doc = open(e, &bytes, None).unwrap();
        let _ = ask(e, RequestBody::FormInfo { doc });
        let list = fields(e, doc);
        for f in list.iter().filter(|f| {
            f.kind == partridge_protocol::FormFieldKind::Text
                && !f.has(field_flag::READ_ONLY)
                && f.max_len == 0
        }) {
            match fill(e, doc, f, "typed") {
                ResponseBody::FormFields { fields } => {
                    assert_eq!(field(&fields, &f.name).value, "typed", "{}", f.name);
                }
                other => panic!("{}: {other:?}", f.name),
            }
        }
        assert!(!marks(e, doc).1);
        ask(e, RequestBody::Close { doc });
    }
}
