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
    let mut limit = PinLimit::set(&mut guard.0, 1024);
    let e = &mut *limit;
    let (doc, controls) = open_controlled(e, &kit::simple_pdf(2));
    let changed = add_note(e, doc, "kept in memory only");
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

// ---- names that decode alike are two fields (review I1) ------------------------------------

/// A PDF made of `objects` (numbered from 1), with a correct cross-reference table.
fn assemble(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for at in offsets {
        out.extend_from_slice(format!("{at:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A form of one page: the text field `target_name` (first on the page, empty) whose focus fires
/// `action`, and a second text field `other_name` that holds "kept". The names are PDF string
/// tokens, written as they are (`(target\000)`, `<FEFF0074D800>`).
fn twin_form(target_name: &str, other_name: &str, action: &str) -> Vec<u8> {
    assemble(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] \
         /DR << /Font << /Helv 6 0 R >> >> /DA (/Helv 12 Tf 0 g) >> >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R] >>".to_string(),
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T {target_name} /V () \
             /Rect [100 660 300 680] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) /AA << /Fo {action} >> >>"
        ),
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T {other_name} /V (kept) \
             /Rect [100 700 300 720] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) >>"
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
    ])
}

#[test]
fn a_fill_that_clears_a_field_whose_name_decodes_alike_is_still_caught() {
    let mut guard = engine();
    let e = &mut guard.0;
    let pairs = [
        ("(target)", "(target\\000)"),
        ("<FEFF0074D800>", "<FEFF0074D801>"),
        ("<FEFF0074DC00>", "<FEFF0074DC01>"),
        // The control: two names that differ in plain letters.
        ("(target)", "(other)"),
    ];
    for (target_name, other_name) in pairs {
        for found_actions in [true, false] {
            let what = format!("{target_name} / {other_name} (copy {found_actions})");
            let doc = open(e, &twin_form(target_name, other_name, RESET), None).unwrap();
            let _ = ask(e, RequestBody::FormInfo { doc });
            assert!(e.blind_form_scan_for_tests(doc, found_actions), "{what}");
            let list = fields(e, doc);
            assert_eq!(list.len(), 2, "{what}");
            let target = list.iter().find(|f| f.index == 0).unwrap().clone();
            let answer = fill(e, doc, &target, "typed");
            let mut other = || {
                let list = fields(e, doc);
                list.iter().find(|f| f.index == 1).unwrap().value.clone()
            };
            if found_actions {
                assert_eq!(error_code(answer), ErrorCode::EditUnexpected, "{what}");
                assert_eq!(other(), "kept", "{what}");
                assert!(!marks(e, doc).1, "{what}");
            } else {
                assert_eq!(error_code(answer), ErrorCode::EditUnexpectedKept, "{what}");
                assert!(marks(e, doc).1, "{what}");
            }
            ask(e, RequestBody::Close { doc });
        }
    }
}

// ---- a new object can take the number of a reference to nothing (a fuzz finding) -------------

/// PDFium gives an object that a fill makes the number after the last object it read: here the
/// font it adds for a character that the font of the field cannot show. A reference of the file to
/// that number points at nothing until then, and at the new object after it, so the fill changes
/// the list of annotations of the page as well (`kit::forms_dangling_reference_pdf`). The fuzz
/// target `engine_open_render` found it on a damaged form. The form has no action, so no copy was
/// made to take the fill back from: the change is kept and the document marked.
#[test]
fn a_fill_whose_new_object_takes_a_reference_to_nothing_is_caught() {
    let mut guard = engine();
    let e = &mut guard.0;
    for dangling in [false, true] {
        let doc = open(e, &kit::forms_dangling_reference_pdf(dangling), None).unwrap();
        let _ = ask(e, RequestBody::FormInfo { doc });
        let target = field(&fields(e, doc), "name");
        let answer = fill(e, doc, &target, "typed \u{e5}");
        if dangling {
            assert_eq!(error_code(answer), ErrorCode::EditUnexpectedKept);
            assert!(marks(e, doc).1);
        } else {
            assert!(
                matches!(answer, ResponseBody::FormFields { .. }),
                "{answer:?}"
            );
            assert!(!marks(e, doc).1);
        }
        ask(e, RequestBody::Close { doc });
    }
}

// ---- resets and hides fired by a keystroke or a validation (review I2) ---------------------

/// A form whose field `target` fires `action` on the event `event` (`K` or `V`), from the `/AA`
/// of its widget or of the field above its one widget, with `keep` ("kept") and `plain` next to it.
fn event_form(event: &str, action: &str, on_parent: bool) -> Vec<u8> {
    let aa = format!("/AA << /{event} {action} >>");
    let (target_field, target_widget) = if on_parent {
        (
            format!("<< /FT /Tx /T (target) /V () /Kids [8 0 R] {aa} >>"),
            "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [100 660 300 680] /F 4 \
             /P 3 0 R /DA (/Helv 12 Tf 0 g) >>"
                .to_string(),
        )
    } else {
        (
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T (target) /V () \
                 /Rect [100 660 300 680] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) {aa} >>"
            ),
            "<< >>".to_string(),
        )
    };
    let target_annot = if on_parent { "8 0 R" } else { "4 0 R" };
    assemble(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R 6 0 R] \
         /DR << /Font << /Helv 7 0 R >> >> /DA (/Helv 12 Tf 0 g) >> >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Annots [{target_annot} 5 0 R 6 0 R] >>"
        ),
        target_field,
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (keep) /V (kept) \
         /Rect [100 740 300 760] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) >>"
            .to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (plain) /V () \
         /Rect [100 700 300 720] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
        target_widget,
    ])
}

#[test]
fn a_reset_or_hide_on_a_keystroke_or_a_validation_is_taken_back_or_kept_and_marked() {
    let mut guard = engine();
    let e = &mut guard.0;
    for event in ["K", "V"] {
        for (action, name) in [(RESET, "reset"), (HIDE_KEEP, "hide")] {
            for on_parent in [false, true] {
                for found_actions in [true, false] {
                    let what = format!(
                        "/{event} {name} on the {} (copy {found_actions})",
                        if on_parent { "field" } else { "widget" }
                    );
                    let doc = open(e, &event_form(event, action, on_parent), None).unwrap();
                    let _ = ask(e, RequestBody::FormInfo { doc });
                    assert!(e.blind_form_scan_for_tests(doc, found_actions), "{what}");
                    let target = field(&fields(e, doc), "target");
                    let answer = fill(e, doc, &target, "typed");
                    if found_actions {
                        assert_eq!(error_code(answer), ErrorCode::EditUnexpected, "{what}");
                        let now = fields(e, doc);
                        assert_eq!(field(&now, "keep").value, "kept", "{what}");
                        assert_eq!(field(&now, "target").value, "", "{what}");
                        assert!(!marks(e, doc).1, "{what}");
                    } else {
                        assert_eq!(error_code(answer), ErrorCode::EditUnexpectedKept, "{what}");
                        assert!(marks(e, doc).1, "{what}");
                    }
                    ask(e, RequestBody::Close { doc });
                }
            }
        }
    }
}

// ---- a rollback is checked to be exact (review I3) -----------------------------------------

#[test]
fn a_rollback_that_does_not_bring_back_the_form_as_it_was_is_kept_and_marked() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = blind_form(e, RESET, true);
    let target = field(&fields(e, doc), "target");
    e.spoil_next_rollback_for_tests();
    assert_eq!(
        error_code(fill(e, doc, &target, "typed")),
        ErrorCode::EditUnexpectedKept
    );
    assert!(marks(e, doc).1);
    // No more fills.
    let plain = field(&fields(e, doc), "plain");
    assert_eq!(
        error_code(fill(e, doc, &plain, "no")),
        ErrorCode::FormFieldRefused
    );
    ask(e, RequestBody::Close { doc });
}

// ---- a marked document is not signed (review M2) -------------------------------------------

#[test]
fn a_document_with_a_kept_change_nobody_asked_for_is_not_signed() {
    use partridge_protocol::{SignPlace, SignRequest, SignSpec};
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = blind_form(e, RESET, false);
    let target = field(&fields(e, doc), "target");
    assert_eq!(
        error_code(fill(e, doc, &target, "typed")),
        ErrorCode::EditUnexpectedKept
    );
    let spec = SignSpec {
        doc,
        place: SignPlace::Invisible,
        name: "Anna Alvorlig".into(),
        reason: String::new(),
        location: String::new(),
        signed_at: 1_700_000_000,
        mark: None,
        color: [10, 40, 120, 255],
        reserve: 6_000,
    };
    assert_eq!(
        error_code(ask(e, RequestBody::Sign(SignRequest::Begin(spec)))),
        ErrorCode::SignRefused
    );
    ask(e, RequestBody::Close { doc });
}

// ---- the description of the last fill is used again where that is safe (review M3) ---------

#[test]
fn the_description_after_a_fill_stands_for_the_next_until_something_may_change_the_document() {
    let mut guard = engine();
    let e = &mut guard.0;
    // A form with a reset button: every fill is made on a copy, so a description may be reused.
    let doc = open(e, &kit::forms_clear_pdf(false), None).unwrap();
    let _ = ask(e, RequestBody::FormInfo { doc });
    let texts: Vec<FormField> = fields(e, doc)
        .into_iter()
        .filter(|f| {
            f.kind == partridge_protocol::FormFieldKind::Text
                && !f.has(field_flag::READ_ONLY)
                && f.max_len == 0
        })
        .collect();
    assert!(texts.len() >= 2, "{texts:?}");
    let start = e.fill_reuses_for_tests();
    let ok = |answer: ResponseBody| {
        assert!(
            matches!(answer, ResponseBody::FormFields { .. }),
            "{answer:?}"
        )
    };
    ok(fill(e, doc, &texts[0], "one"));
    // A page drawn and the fields listed between two fills keep the description.
    let _ = ask(
        e,
        RequestBody::Render {
            doc,
            page: 0,
            width: 300,
            height: 400,
        },
    );
    let _ = fields(e, doc);
    ok(fill(e, doc, &texts[1], "two"));
    assert_eq!(e.fill_reuses_for_tests(), start + 1);
    // A list of the annotations may write an appearance: the next fill describes the form anew.
    let _ = list(e, doc, 0);
    ok(fill(e, doc, &texts[0], "three"));
    assert_eq!(e.fill_reuses_for_tests(), start + 1);
    let now = fields(e, doc);
    assert_eq!(field(&now, &texts[0].name).value, "three");
    assert_eq!(field(&now, &texts[1].name).value, "two");
    ask(e, RequestBody::Close { doc });
}

/// Measures what a fill costs on a long form. Not run by default:
/// `cargo test --release -p partridge-engine --test foundation -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_the_cost_of_a_fill_on_a_long_form() {
    let mut guard = engine();
    let e = &mut guard.0;
    for (pages, reset, text) in [
        (50usize, true, false),
        (300, false, false),
        (300, true, false),
        (300, true, true),
        (1000, true, true),
    ] {
        let bytes = long_form(pages, 3, reset, text);
        let doc = open(e, &bytes, None).unwrap();
        let started = std::time::Instant::now();
        let _ = ask(e, RequestBody::FormInfo { doc });
        let info = started.elapsed();
        let list = fields(e, doc);
        let a = field(&list, "f0_0");
        let b = field(&list, "f0_1");
        let mut times = Vec::new();
        for (f, text) in [(&a, "one"), (&b, "two"), (&a, "three")] {
            let t = std::time::Instant::now();
            assert!(matches!(
                fill(e, doc, f, text),
                ResponseBody::FormFields { .. }
            ));
            times.push(t.elapsed().as_millis());
            let _ = ask(
                e,
                RequestBody::Render {
                    doc,
                    page: 0,
                    width: 300,
                    height: 400,
                },
            );
        }
        println!(
            "{pages} pages, {} bytes, reset button {reset}, a page of text {text}: form made in {} ms; fills {:?} ms",
            bytes.len(),
            info.as_millis(),
            times
        );
        ask(e, RequestBody::Close { doc });
    }
}

/// A form of `pages` pages with `per_page` text fields on each, named `f<page>_<n>`, and with a
/// "Clear form" button on the first page when `reset`.
fn long_form(pages: usize, per_page: usize, reset: bool, text: bool) -> Vec<u8> {
    // 1 catalog, 2 pages, 3 font, then for each page: the page and its fields; the button last.
    let mut objects = vec![
        String::new(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
    ];
    let mut kids = Vec::new();
    let mut fields_list = Vec::new();
    for p in 0..pages {
        let page_number = objects.len() + 1;
        kids.push(format!("{page_number} 0 R"));
        objects.push(String::new());
        let mut annots = Vec::new();
        for n in 0..per_page {
            let number = objects.len() + 1;
            annots.push(format!("{number} 0 R"));
            fields_list.push(format!("{number} 0 R"));
            let y = 700 - 40 * n;
            objects.push(format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T (f{p}_{n}) /V (value {p} {n}) \
                 /Rect [100 {y} 300 {}] /F 4 /P {page_number} 0 R /DA (/Helv 12 Tf 0 g) >>",
                y + 20
            ));
        }
        if reset && p == 0 {
            let number = objects.len() + 1;
            annots.push(format!("{number} 0 R"));
            fields_list.push(format!("{number} 0 R"));
            objects.push(format!(
                "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (clear) \
                 /Rect [400 700 480 720] /F 4 /P {page_number} 0 R /A << /S /ResetForm >> >>"
            ));
        }
        // With `text`, a page of 60 lines of text of its own, which a load of the page parses.
        let contents = if text {
            let lines: String = (0..60)
                .map(|l| {
                    format!(
                        "BT /Helv 10 Tf 72 {} Td (Page {p} line {l}: the quick brown fox jumps over the lazy dog.) Tj ET\n",
                        760 - 12 * l
                    )
                })
                .collect();
            let number = objects.len() + 1;
            objects.push(format!(
                "<< /Length {} >>\nstream\n{lines}endstream",
                lines.len()
            ));
            format!("{number} 0 R")
        } else {
            "[]".to_string()
        };
        objects[page_number - 1] = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{}] \
             /Resources << /Font << /Helv 3 0 R >> >> /Contents {contents} >>",
            annots.join(" ")
        );
    }
    objects[0] = format!(
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{}] \
         /DR << /Font << /Helv 3 0 R >> >> /DA (/Helv 12 Tf 0 g) >> >>",
        fields_list.join(" ")
    );
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {pages} >>",
        kids.join(" ")
    );
    assemble(&objects)
}

#[test]
fn the_pin_state_says_whether_the_file_is_in_memory_and_reads_nothing() {
    let mut guard = engine();
    let e = &mut guard.0;
    let pinned =
        |e: &mut partridge_engine::Engine, doc: u32| match ask(e, RequestBody::PinState { doc }) {
            ResponseBody::PinState { pinned } => pinned,
            other => panic!("{other:?}"),
        };
    let (doc, controls) = open_controlled(e, &kit::simple_pdf(2));
    assert!(!pinned(e, doc));
    assert!(matches!(add_note(e, doc, "a"), ResponseBody::Annot { .. }));
    // Nothing is read for the answer: a file that is gone does not matter.
    controls.fail_reads_of_block(0);
    assert!(pinned(e, doc));
    ask(e, RequestBody::Close { doc });
    // A file over the limit is changed without being kept in memory, and the answer says so.
    let mut limit = PinLimit::set(e, 16);
    let e = &mut *limit;
    let (doc, _controls) = open_controlled(e, &kit::simple_pdf(2));
    assert!(matches!(add_note(e, doc, "b"), ResponseBody::Annot { .. }));
    assert!(!pinned(e, doc));
    ask(e, RequestBody::Close { doc });
    assert_eq!(
        error_code(ask(e, RequestBody::PinState { doc: 9_999 })),
        ErrorCode::UnknownDocument
    );
}

// ---- the stale description and its redo (re-review N1) ------------------------------------

/// Page 0 of a form: annotation 0 is `keep` ("kept"), 1 is `plain`, 2 is `target`, whose focus
/// fires `action`.
fn keep_plain_target(action: &str) -> Vec<u8> {
    assemble(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R 6 0 R] \
         /DR << /Font << /Helv 7 0 R >> >> /DA (/Helv 12 Tf 0 g) >> >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R 6 0 R] >>"
            .to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (keep) /V (kept) \
         /Rect [100 740 300 760] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) >>"
            .to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (plain) /V () \
         /Rect [100 700 300 720] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) >>"
            .to_string(),
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (target) /V () \
             /Rect [100 660 300 680] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) /AA << /Fo {action} >> >>"
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
    ])
}

fn open_blind(e: &mut partridge_engine::Engine, bytes: &[u8], copy: bool) -> u32 {
    let doc = open(e, bytes, None).unwrap();
    let _ = ask(e, RequestBody::FormInfo { doc });
    assert!(e.blind_form_scan_for_tests(doc, copy));
    doc
}

fn at(list: &[FormField], index: u32) -> FormField {
    list.iter().find(|f| f.index == index).unwrap().clone()
}

fn fill_at(e: &mut partridge_engine::Engine, doc: u32, index: u32, text: &str) -> ResponseBody {
    let f = at(&fields(e, doc), index);
    fill(e, doc, &f, text)
}

/// The normal appearance of annotation `index` of page 0, as text (`None` when it has none).
fn get_ap(e: &mut partridge_engine::Engine, doc: u32, index: i32) -> Option<String> {
    #[allow(unused_unsafe)]
    e.edit_for_tests(doc, |d| unsafe {
        let b = d.bindings();
        let raw = partridge_engine::annots::raw_document(d).unwrap();
        let page = b.FPDF_LoadPage(raw, 0);
        let annot = b.FPDFPage_GetAnnot(page, index);
        let len = b.FPDFAnnot_GetAP(annot, 0, std::ptr::null_mut(), 0) as usize;
        let out = if len <= 2 {
            None
        } else {
            let mut buf = vec![0u16; len / 2];
            b.FPDFAnnot_GetAP(annot, 0, buf.as_mut_ptr(), len as _);
            buf.pop();
            Some(String::from_utf16_lossy(&buf))
        };
        b.FPDFPage_CloseAnnot(annot);
        b.FPDF_ClosePage(page);
        out
    })
    .unwrap()
}

/// Writes a normal appearance into annotation `index` of page 0 behind the engine's back, as a
/// read that writes an appearance anew would.
fn set_ap(e: &mut partridge_engine::Engine, doc: u32, index: i32, content: &str) {
    #[allow(unused_unsafe)]
    e.edit_for_tests(doc, |d| unsafe {
        let b = d.bindings();
        let raw = partridge_engine::annots::raw_document(d).unwrap();
        let page = b.FPDF_LoadPage(raw, 0);
        let annot = b.FPDFPage_GetAnnot(page, index);
        let mut w: Vec<u16> = content.encode_utf16().collect();
        w.push(0);
        assert!(b.FPDFAnnot_SetAP(annot, 0, w.as_ptr()) != 0);
        b.FPDFPage_CloseAnnot(annot);
        b.FPDF_ClosePage(page);
    })
    .unwrap();
}

/// An appearance that no fill of the form writes.
const OTHER_LOOK: &str = "q 1 0 0 rg 0 0 200 20 re f Q BT /Helv 12 Tf 2 4 Td (OTHER) Tj ET";

#[test]
fn a_spoiled_rollback_after_a_reused_description_is_kept_and_marked() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_blind(e, &keep_plain_target(RESET), true);
    let start = e.fill_reuses_for_tests();
    assert!(matches!(
        fill_at(e, doc, 1, "fine"),
        ResponseBody::FormFields { .. }
    ));
    e.spoil_next_rollback_for_tests();
    // The copy put back lost an annotation: that is more than an appearance, so it is not taken
    // for a stale description.
    assert_eq!(
        error_code(fill_at(e, doc, 2, "typed")),
        ErrorCode::EditUnexpectedKept
    );
    assert_eq!(e.fill_reuses_for_tests(), start + 1);
    assert!(marks(e, doc).1);
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_stale_description_and_a_fill_that_does_too_much_is_still_taken_back() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_blind(e, &keep_plain_target(RESET), true);
    assert!(matches!(
        fill_at(e, doc, 1, "fine"),
        ResponseBody::FormFields { .. }
    ));
    // An appearance changes behind the engine's back after the description was kept.
    set_ap(e, doc, 0, OTHER_LOOK);
    assert_eq!(
        error_code(fill_at(e, doc, 2, "typed")),
        ErrorCode::EditUnexpected
    );
    let now = fields(e, doc);
    assert_eq!(at(&now, 0).value, "kept");
    assert_eq!(at(&now, 1).value, "fine");
    assert!(!marks(e, doc).1);
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_stale_description_and_a_harmless_fill_is_made_again_once() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_blind(e, &keep_plain_target(RESET), true);
    let start = e.fill_reuses_for_tests();
    assert!(matches!(
        fill_at(e, doc, 1, "one"),
        ResponseBody::FormFields { .. }
    ));
    set_ap(e, doc, 0, OTHER_LOOK);
    let answer = fill_at(e, doc, 1, "two");
    assert!(
        matches!(answer, ResponseBody::FormFields { .. }),
        "{answer:?}"
    );
    // The first try reused the description; the second took a new one.
    assert_eq!(e.fill_reuses_for_tests(), start + 1);
    assert_eq!(at(&fields(e, doc), 1).value, "two");
    assert!(!marks(e, doc).1);
    // The appearance written behind the engine's back is what the document had before the fill.
    assert!(get_ap(e, doc, 0).is_some_and(|ap| ap.contains("OTHER")));
    ask(e, RequestBody::Close { doc });
}

#[test]
fn a_form_without_a_copy_never_reuses_a_description() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open_blind(e, &keep_plain_target(RESET), false);
    let start = e.fill_reuses_for_tests();
    assert!(matches!(
        fill_at(e, doc, 1, "one"),
        ResponseBody::FormFields { .. }
    ));
    let _ = fields(e, doc);
    assert!(matches!(
        fill_at(e, doc, 1, "two"),
        ResponseBody::FormFields { .. }
    ));
    assert!(matches!(
        fill_at(e, doc, 1, "three"),
        ResponseBody::FormFields { .. }
    ));
    assert_eq!(e.fill_reuses_for_tests(), start);
    ask(e, RequestBody::Close { doc });
}
