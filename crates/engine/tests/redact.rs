//! The redaction of whole objects through the engine (`Redact(Plan)` and `Redact(Apply)`), as the
//! app has it: what a mark meets goes whole and nothing else does, the plan lists exactly what goes,
//! the saved file passes the self-check with the needles and the regions of the plan, and what the
//! engine cannot redact object by object is refused (or made flat when asked).
//!
//! The proofs of the plan (Task 7) that need PDFium in front of the engine are here; the hiding
//! places of the corpus are judged by the verifier in CI (`redact_batch --mode redact`).

mod common;

use common::{ask, engine, error_code, find, open, page_text, save_all, text_box};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, ForeignRedacts, ItemKind, Mark, MarkKind, Needle, NeedleKind,
    PagesRequest, PlanSpec, RedactPlan, RedactRequest, RedactResponse, Refusal, RequestBody,
    ResponseBody, Verdict, MAX_REDACT_ANNOTS,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};

const SECRET: &str = "Zebracorn Quillfeather";
const KEPT: &str = "Kept line of text";

/// A document of pages of `size` points, each with its content and extra keys, a Helvetica font as
/// `/F1`, `extra` objects from number 20 on, and `catalog` added to the catalog.
fn pdf(pages: &[(&str, &str)], size: [u32; 2], catalog: &str, extra: &[(u32, O)]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (
            2,
            v(&format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                pages.len()
            )),
        ),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
    ];
    for (i, (content, page)) in pages.iter().enumerate() {
        let n = 4 + 2 * i as u32;
        // A page that brings its own resources has only those.
        let resources = if page.contains("/Resources") {
            ""
        } else {
            " /Resources << /Font << /F1 3 0 R >> /XObject << /Fm1 30 0 R >> >>"
        };
        objs.push((
            n,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}]{resources} /Contents {} 0 R{page} >>",
                size[0],
                size[1],
                n + 1
            )),
        ));
        objs.push((n + 1, s("", content.as_bytes())));
    }
    if !extra.iter().any(|(n, _)| *n == 30) {
        objs.push((
            30,
            s("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b""),
        ));
    }
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

/// A page with the secret on one line and another line that must stay, and a blue box.
fn text_page() -> String {
    format!(
        "0 0 1 rg 300 20 60 40 re f BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 18 Tf 40 100 Td ({KEPT}) Tj ET"
    )
}

fn user(page: u32, rect: [f32; 4]) -> Mark {
    Mark {
        page,
        rect,
        kind: MarkKind::Objects,
        drawn: false,
    }
}

fn drawn(page: u32, rect: [f32; 4]) -> Mark {
    Mark {
        page,
        rect,
        kind: MarkKind::Objects,
        drawn: true,
    }
}

fn spec(marks: Vec<Mark>) -> PlanSpec {
    PlanSpec {
        marks,
        fill: [0, 0, 0],
        flatten_refused: false,
        clear_shared_fields: false,
        foreign: ForeignRedacts::Keep,
    }
}

fn plan(
    e: &mut partridge_engine::Engine,
    doc: u32,
    spec: PlanSpec,
) -> Result<RedactPlan, ErrorCode> {
    match ask(e, RequestBody::Redact(RedactRequest::Plan { doc, spec })) {
        ResponseBody::Redact(RedactResponse::Planned(p)) => Ok(*p),
        other => Err(error_code(other)),
    }
}

fn apply(e: &mut partridge_engine::Engine, doc: u32, id: u64) -> Result<Applied, ErrorCode> {
    match ask(
        e,
        RequestBody::Redact(RedactRequest::Apply { doc, plan: id }),
    ) {
        ResponseBody::Redact(RedactResponse::Applied(a)) => Ok(a),
        other => Err(error_code(other)),
    }
}

/// The self-check of a saved file (read by PDFium, regions and all), in the engine.
fn check(e: &mut partridge_engine::Engine, bytes: &[u8], spec: &CheckSpec) -> Verdict {
    let doc = open(e, bytes, None).unwrap();
    let verdict = match ask(
        e,
        RequestBody::Redact(RedactRequest::Check {
            doc,
            spec: spec.clone(),
        }),
    ) {
        ResponseBody::Redact(RedactResponse::Checked(v)) => v,
        other => panic!("{other:?}"),
    };
    let _ = ask(e, RequestBody::Close { doc });
    verdict
}

fn text_needle(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

/// Plans `marks` on `raw`, applies the plan, saves, and checks the file with the plan's spec and
/// with `secrets` as needles. Returns the plan and the saved file.
fn redact(
    raw: &[u8],
    marks: impl Fn(&mut partridge_engine::Engine, u32) -> Vec<Mark>,
    secrets: &[&str],
) -> (RedactPlan, Vec<u8>) {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).unwrap();
    let marks = marks(e, doc);
    let p = plan(e, doc, spec(marks)).unwrap();
    assert_eq!(p.verdict, Verdict::Clean, "{p:?}");
    assert!(p.applies(), "{:?}", p.refusals);
    let a = apply(e, doc, p.id).unwrap();
    // What the apply says it took is what the plan listed.
    assert_eq!((a.objects + a.annotations) as usize, p.items.len(), "{a:?}");
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert_eq!(check(e, &out, &p.spec), Verdict::Clean);
    for s in secrets {
        assert!(!kit::text_in_file(&out, s), "{s} is still in the file");
        let spec = CheckSpec {
            regions: p.spec.regions.clone(),
            ..text_needle(s)
        };
        assert_eq!(check(e, &out, &spec), Verdict::Clean, "{s}");
    }
    (p, out)
}

#[test]
fn the_run_of_text_a_mark_meets_goes_and_the_rest_of_the_page_stays() {
    let raw = pdf(&[(&text_page(), "")], [400, 400], "", &[]);
    let (p, out) = redact(
        &raw,
        |e, doc| {
            let (start, len) = find(e, doc, 0, "Quillfeather");
            vec![drawn(0, text_box(e, doc, 0, start, len))]
        },
        &[SECRET],
    );
    // The plan lists exactly the run of text, and its needle is the text under the mark.
    assert_eq!(p.items.len(), 1, "{:?}", p.items);
    assert_eq!(p.items[0].kind, ItemKind::Text);
    assert!(p
        .spec
        .needles
        .iter()
        .any(|n| n.as_text().is_some_and(|t| t.contains("Quillfeather"))));
    assert_eq!(p.spec.regions.len(), 1);
    // What was not marked stays: the other line and the blue box.
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &out, None).unwrap();
    let (text, _) = page_text(e, doc, 0);
    assert!(text.contains(KEPT), "{text}");
    assert!(!text.contains("Zebracorn"), "{text}");
    let _ = ask(e, RequestBody::Close { doc });
    // One revision.
    assert_eq!(out.windows(5).filter(|w| w == b"%%EOF").count(), 1);
}

#[test]
fn a_mark_on_a_turned_cropped_or_scaled_page_takes_what_is_drawn_under_it() {
    for extra in [
        " /Rotate 90",
        " /Rotate 180",
        " /Rotate 270",
        " /CropBox [20 50 380 390]",
        " /CropBox [20 50 380 390] /Rotate 90",
        " /UserUnit 2.5",
    ] {
        let raw = pdf(&[(&text_page(), extra)], [400, 400], "", &[]);
        let (p, out) = redact(
            &raw,
            |e, doc| {
                let (start, len) = find(e, doc, 0, "Zebracorn");
                vec![drawn(0, text_box(e, doc, 0, start, len))]
            },
            &[SECRET],
        );
        assert_eq!(p.items.len(), 1, "{extra}: {:?}", p.items);
        // The region is where the text was, in user space: x from 40, y around 300.
        let r = p.spec.regions[0].rect;
        assert!(
            r[0] > 30.0 && r[0] < 60.0 && r[1] > 280.0 && r[3] < 330.0,
            "{extra}: {r:?}"
        );
        assert!(kit::text_in_file(&out, "Kept"), "{extra}");
    }
}

#[test]
fn annotations_widgets_and_links_under_a_mark_go_with_their_field_and_popup() {
    let look = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
        b"/Tx BMC BT /F1 10 Tf 2 5 Td (Marmalade Vortex) Tj ET EMC",
    );
    let raw = pdf(
        &[(
            "BT /F1 18 Tf 40 300 Td (Title) Tj ET",
            " /Annots [20 0 R 22 0 R 23 0 R 24 0 R 26 0 R]",
        )],
        [400, 400],
        " /AcroForm << /Fields [20 0 R 26 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (
                20,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Marmalade Vortex) /Rect [40 200 240 220] /P 4 0 R /AP << /N 21 0 R >> >>"),
            ),
            (21, look),
            (
                22,
                v("<< /Type /Annot /Subtype /Text /Rect [40 150 60 170] /Contents (Periwinkle Anvil) /Popup 24 0 R >>"),
            ),
            (
                23,
                v("<< /Type /Annot /Subtype /Link /Rect [40 100 240 120] /A << /S /URI /URI (https://example.org/Gooseberry) >> >>"),
            ),
            (
                24,
                v("<< /Type /Annot /Subtype /Popup /Rect [200 20 380 80] /Parent 22 0 R >>"),
            ),
            (
                26,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /V (Stays here) /Rect [40 340 240 360] /P 4 0 R >>"),
            ),
        ],
    );
    let (p, out) = redact(
        &raw,
        |_, _| vec![user(0, [30.0, 95.0, 250.0, 225.0])],
        &["Marmalade Vortex", "Periwinkle Anvil", "Gooseberry"],
    );
    let kinds: Vec<ItemKind> = p.items.iter().map(|i| i.kind).collect();
    for k in [ItemKind::Widget, ItemKind::Annotation, ItemKind::Link] {
        assert!(kinds.contains(&k), "{kinds:?}");
    }
    // What the comment, the link and the field said are needles of the plan.
    for (kind, t) in [
        (NeedleKind::Annotation, "Periwinkle Anvil"),
        (NeedleKind::Annotation, "https://example.org/Gooseberry"),
        (NeedleKind::Field, "Marmalade Vortex"),
    ] {
        assert!(
            p.spec.needles.contains(&Needle::text(kind, t)),
            "{t}: {:?}",
            p.spec.needles
        );
    }
    // The popup went with its note (it lies outside the mark), the other field stays.
    assert!(!out.windows(6).any(|w| w == b"/Popup"));
    assert!(kit::text_in_file(&out, "Stays here"));
    assert!(kit::text_in_file(&out, "/AcroForm"));
    // The field that went is not in the list of fields any more.
    assert!(!kit::text_in_file(&out, "(name)"));
}

/// A named document of one page: its name, what its catalog adds, and its objects from 20 on.
type Fixture = (&'static str, &'static str, Vec<(u32, O)>);

/// fta2 and wdg1 of the verifier's rulings: an annotation whose `/AS` names a state its normal
/// appearance does not have (a viewer draws it from its entries), and ap2 and ap3: a check box with
/// a state that is not shown now. Under a mark, every one goes whole.
#[test]
fn annotations_without_a_shown_appearance_and_with_hidden_states_go_whole() {
    let empty = || s("/Type /XObject /Subtype /Form /BBox [0 0 50 50]", b"");
    let secret_look = || {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources << /Font << /F1 3 0 R >> >>",
            b"BT /F1 8 Tf 2 20 Td (Quokka Sunset) Tj ET",
        )
    };
    let cases: [Fixture; 4] = [
        (
            "fta2",
            "",
            vec![
                (20, v("<< /Type /Annot /Subtype /FreeText /Rect [72 200 122 250] /F 4 /Contents (Quokka Sunset) /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 21 0 R >> >> /AS /On >>")),
                (21, empty()),
            ],
        ),
        (
            "wdg1",
            " /AcroForm << /Fields [20 0 R] /DA (/Helv 9 Tf 0 g) >>",
            vec![
                (20, v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (n) /V (Quokka Sunset) /Rect [72 200 122 250] /F 4 /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 21 0 R >> >> /AS /On >>")),
                (21, empty()),
            ],
        ),
        (
            "ap2",
            " /AcroForm << /Fields [20 0 R] >>",
            vec![
                (20, v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (c) /Rect [72 200 122 250] /F 4 /AS /Off /AP << /N << /On 22 0 R /Off 21 0 R >> >> >>")),
                (21, empty()),
                (22, secret_look()),
            ],
        ),
        (
            "ap3",
            " /AcroForm << /Fields [20 0 R] >>",
            vec![
                (20, v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (c) /Rect [72 200 122 250] /F 4 /AS /Off /AP << /N 21 0 R /D << /On 22 0 R /Off 21 0 R >> >> >>")),
                (21, empty()),
                (22, secret_look()),
            ],
        ),
    ];
    for (name, catalog, extra) in cases {
        let raw = pdf(
            &[("BT /F1 18 Tf 40 300 Td (Title) Tj ET", " /Annots [20 0 R]")],
            [400, 400],
            catalog,
            &extra,
        );
        assert!(kit::text_in_file(&raw, "Quokka Sunset"), "{name}");
        let (p, out) = redact(
            &raw,
            |_, _| vec![user(0, [70.0, 190.0, 130.0, 260.0])],
            &["Quokka Sunset"],
        );
        assert_eq!(p.items.len(), 1, "{name}: {:?}", p.items);
        assert!(
            !kit::text_in_file(&out, "/Annots [") || !kit::text_in_file(&out, "Quokka"),
            "{name}"
        );
    }
}

#[test]
fn a_field_with_a_widget_elsewhere_is_refused_or_emptied_everywhere() {
    let raw = pdf(
        &[
            ("BT /F1 18 Tf 40 300 Td (One) Tj ET", " /Annots [21 0 R]"),
            ("BT /F1 18 Tf 40 300 Td (Two) Tj ET", " /Annots [22 0 R]"),
        ],
        [400, 400],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /FT /Tx /T (shared) /V (Lemon Harbour) /RV (<p>Lemon Harbour</p>) /Kids [21 0 R 22 0 R] >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 240 220] /P 4 0 R >>")),
            // The other widget shows the value in its look.
            (22, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 240 220] /P 6 0 R /AP << /N 23 0 R >> >>")),
            (
                23,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
                    b"/Tx BMC BT /F1 10 Tf 2 5 Td (Lemon Harbour) Tj ET EMC",
                ),
            ),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [30.0, 190.0, 250.0, 230.0])];
    let refused = plan(e, doc, spec(marks.clone())).unwrap();
    assert!(!refused.applies());
    assert_eq!(refused.refusals[0].why, Refusal::SharedField);
    assert_eq!(apply(e, doc, refused.id), Err(ErrorCode::RedactStale));
    // Making the page flat is no answer to a shared field.
    let flat = plan(
        e,
        doc,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks.clone())
        },
    )
    .unwrap();
    assert_eq!(flat.refusals[0].why, Refusal::SharedField);
    let cleared = plan(
        e,
        doc,
        PlanSpec {
            clear_shared_fields: true,
            foreign: ForeignRedacts::Keep,
            ..spec(marks)
        },
    )
    .unwrap();
    assert!(cleared.applies(), "{cleared:?}");
    apply(e, doc, cleared.id).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, "Lemon Harbour"));
    assert_eq!(check(e, &out, &cleared.spec), Verdict::Clean);
    // The other widget stays, without the value.
    assert!(kit::text_in_file(&out, "(shared)"));
}

#[test]
fn an_old_revision_that_held_the_text_is_not_in_the_file() {
    let first = s(
        "",
        format!("BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET").as_bytes(),
    );
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
        (3, v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")),
        (4, v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>")),
        (5, first),
    ];
    let update = vec![(
        5,
        s(
            "",
            format!(
                "BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 18 Tf 40 100 Td ({KEPT}) Tj ET"
            )
            .as_bytes(),
        ),
    )];
    let raw = file(&objs, "", false, &update);
    assert_eq!(raw.windows(5).filter(|w| w == b"%%EOF").count(), 2);
    let (_, out) = redact(
        &raw,
        |_, _| vec![user(0, [30.0, 290.0, 300.0, 325.0])],
        &[SECRET],
    );
    assert_eq!(out.windows(5).filter(|w| w == b"%%EOF").count(), 1);
    assert!(kit::text_in_file(&out, "Kept"));
}

#[test]
fn white_text_and_invisible_text_over_a_scan_go_with_the_scan() {
    // A grey "scan" over the whole page, a word in invisible text (mode 3) over it, a white word.
    let image = s(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &[200, 200, 200, 200],
    );
    let content = format!(
        "q 400 0 0 400 0 0 cm /Im1 Do Q BT 3 Tr /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT 1 1 1 rg /F1 18 Tf 40 200 Td (Whitewash Pelican) Tj ET"
    );
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
        (3, v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")),
        (4, v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 6 0 R >> >> /Contents 5 0 R >>")),
        (5, s("", content.as_bytes())),
        (6, image),
    ];
    let raw = file(&objs, "", false, &[]);
    let (p, _) = redact(
        &raw,
        |_, _| vec![user(0, [30.0, 190.0, 320.0, 325.0])],
        &[SECRET, "Whitewash Pelican"],
    );
    // The scan goes whole with the words (the plan shows it), and its hash is a needle.
    let kinds: Vec<ItemKind> = p.items.iter().map(|i| i.kind).collect();
    assert!(kinds.contains(&ItemKind::Image), "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| **k == ItemKind::Text).count(), 2);
    assert!(p
        .spec
        .needles
        .iter()
        .any(|n| n.kind == NeedleKind::ImageSha256));
}

#[test]
fn a_form_drawn_on_three_pages_is_named_and_goes_where_it_is_marked() {
    let form = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 30] /Resources << /Font << /F1 3 0 R >> >>",
        format!("BT /F1 12 Tf 0 10 Td ({SECRET}) Tj ET").as_bytes(),
    );
    let page = "q 1 0 0 1 40 300 cm /Fm1 Do Q BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET";
    let raw = pdf(
        &[(page, ""), (page, ""), (page, "")],
        [400, 400],
        "",
        &[(30, form)],
    );
    let region = [35.0, 295.0, 300.0, 330.0];
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    // Marked on the first page only: the placement there goes, the plan names the other pages.
    let one = plan(e, doc, spec(vec![user(0, region)])).unwrap();
    assert_eq!(one.items.len(), 1);
    assert_eq!(one.items[0].kind, ItemKind::Form);
    assert_eq!(one.also_on, vec![1, 2]);
    assert!(one.applies());
    // Marked on all three: nothing of it is left, and no page is named.
    let all = plan(
        e,
        doc,
        spec(vec![user(0, region), user(1, region), user(2, region)]),
    )
    .unwrap();
    assert!(all.also_on.is_empty(), "{:?}", all.also_on);
    assert!(all.applies());
    apply(e, doc, all.id).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, SECRET));
    assert_eq!(check(e, &out, &all.spec), Verdict::Clean);
    assert_eq!(scan(&out, &text_needle(SECRET)), Verdict::Clean);
}

#[test]
fn a_plan_is_applied_once_and_never_after_a_change() {
    let raw = pdf(
        &[(&text_page(), ""), (&text_page(), "")],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [30.0, 290.0, 300.0, 325.0])];
    let first = plan(e, doc, spec(marks.clone())).unwrap();
    let second = plan(e, doc, spec(marks.clone())).unwrap();
    // Only the last plan applies.
    assert_eq!(apply(e, doc, first.id), Err(ErrorCode::RedactStale));
    let third = plan(e, doc, spec(marks.clone())).unwrap();
    assert_ne!(second.id, third.id);
    // A change in between (a page turned) makes it stale.
    if let ResponseBody::Error { code, message } = ask(
        e,
        RequestBody::Pages(PagesRequest::Rotate {
            doc,
            pages: vec![1],
            turns: 1,
        }),
    ) {
        panic!("{code:?} {message}");
    }
    assert_eq!(apply(e, doc, third.id), Err(ErrorCode::RedactStale));
    let fourth = plan(e, doc, spec(marks)).unwrap();
    apply(e, doc, fourth.id).unwrap();
    assert_eq!(apply(e, doc, fourth.id), Err(ErrorCode::RedactStale));
    assert!(!page_text(e, doc, 0).0.contains("Zebracorn"));
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn a_page_that_draws_in_a_hidden_layer_is_refused_or_made_flat() {
    let content = format!(
        "/OC /L1 BDC BT /F1 18 Tf 40 200 Td (Hidden Marzipan) Tj ET EMC BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET"
    );
    let raw = pdf(
        &[(
            &content,
            " /Resources << /Font << /F1 3 0 R >> /Properties << /L1 20 0 R >> >>",
        )],
        [400, 400],
        " /OCProperties << /OCGs [20 0 R] /D << /OFF [20 0 R] >> >>",
        &[(20, v("<< /Type /OCG /Name (Layer) >>"))],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [30.0, 290.0, 300.0, 325.0])];
    let refused = plan(e, doc, spec(marks.clone())).unwrap();
    assert_eq!(refused.refusals[0].why, Refusal::HiddenLayer);
    assert!(!refused.applies());
    let flat = plan(
        e,
        doc,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks)
        },
    )
    .unwrap();
    assert_eq!(flat.flattened, vec![0]);
    assert!(flat.applies(), "{flat:?}");
    let applied = apply(e, doc, flat.id).unwrap();
    assert_eq!(applied.flattened, 1);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    for t in [SECRET, "Hidden Marzipan"] {
        assert!(!kit::text_in_file(&out, t), "{t}");
    }
    assert_eq!(check(e, &out, &flat.spec), Verdict::Clean);
}

#[test]
fn a_page_with_too_many_annotations_or_a_pattern_that_draws_an_image_is_refused() {
    let annots: Vec<(u32, O)> = (0..=MAX_REDACT_ANNOTS as u32)
        .map(|i| {
            (
                100 + i,
                v("<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] >>"),
            )
        })
        .collect();
    let list: Vec<String> = annots.iter().map(|(n, _)| format!("{n} 0 R")).collect();
    let many = pdf(
        &[(&text_page(), &format!(" /Annots [{}]", list.join(" ")))],
        [400, 400],
        "",
        &annots,
    );
    let image = s(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &[0],
    );
    let pattern = s(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << /XObject << /Im 21 0 R >> >>",
        b"q 10 0 0 10 0 0 cm /Im Do Q",
    );
    let tiled = pdf(
        &[(
            &format!("/Pattern cs /P1 scn 30 280 300 50 re f {}", text_page()),
            " /Resources << /Font << /F1 3 0 R >> /Pattern << /P1 20 0 R >> >>",
        )],
        [400, 400],
        "",
        &[(20, pattern), (21, image)],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    for (raw, why) in [
        (many, Refusal::TooManyAnnotations),
        (tiled, Refusal::PatternImage),
    ] {
        let doc = open(e, &raw, None).unwrap();
        let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
        assert_eq!(p.refusals.first().map(|r| r.why), Some(why));
        assert!(!p.applies());
        let _ = ask(e, RequestBody::Close { doc });
    }
}

#[test]
fn a_reference_to_no_object_that_a_new_object_would_take_fails_closed() {
    // Objects 1 to 31; the page names 32, which does not exist: the new content PDFium writes for
    // the page would be object 32.
    let raw = pdf(
        &[(&text_page(), " /Thumb 32 0 R")],
        [400, 400],
        "",
        &[(31, v("<< >>"))],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let got = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])]));
    // Either the new object took the number and the plan refuses, or it did not and the plan is
    // clean: never a plan whose result gives the reference a meaning.
    match got {
        Err(code) => assert_eq!(code, ErrorCode::RedactRefused),
        Ok(p) => assert_eq!(p.verdict, Verdict::Clean),
    }
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn marks_that_are_not_boxes_or_on_no_page_are_refused() {
    let raw = pdf(&[(&text_page(), "")], [400, 400], "", &[]);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    assert_eq!(
        plan(e, doc, spec(vec![user(3, [0.0, 0.0, 10.0, 10.0])])),
        Err(ErrorCode::PageOutOfRange)
    );
    assert_eq!(
        plan(e, doc, spec(vec![user(0, [10.0, 0.0, 0.0, 10.0])])),
        Err(ErrorCode::InvalidRequest)
    );
    assert_eq!(apply(e, doc, 12345), Err(ErrorCode::RedactStale));
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn the_references_that_name_no_object_are_found() {
    let raw = pdf(
        &[(
            &text_page(),
            " /Thumb 32 0 R /PieceInfo [33 0 R] /Annots [34 0 R null]",
        )],
        [400, 400],
        "",
        &[(31, v("<< /A 40 0 R /B 31 0 R >>"))],
    );
    let found = partridge_engine::scrub::facts::dangling(&raw).unwrap();
    // Object 31 is not reached from the catalog, so its reference to 40 is not read; 32 is named by
    // the page and does not exist.
    assert!(found.contains(&32), "{found:?}");
    // In an array too.
    assert!(found.contains(&33), "{found:?}");
    // The facts of a redaction carry them; an annotation that is no object is no annotation.
    let facts = partridge_engine::scrub::facts::facts(&raw, &[0], MAX_REDACT_ANNOTS).unwrap();
    assert!(facts.dangling.contains(&32) && facts.dangling.contains(&34));
    let (listed, annots) = &facts.annots[&0];
    assert_eq!((*listed, annots.len()), (2, 0));
    assert!(!found.contains(&31));
    assert!(!found.contains(&4));
}

/// A tagged page: the secret in a paragraph (MCID 0), the line that stays in another (MCID 1), a
/// grey figure (MCID 2), and the tree `elements` (objects 41 to 43 for the three, under the
/// document element 40 with `/T` `title`).
fn tagged(title: &str, elements: [&str; 3]) -> Vec<u8> {
    let element = |s: &str, mcid: u32, extra: &str| {
        format!("<< /Type /StructElem /S /{s} /P 40 0 R /Pg 4 0 R /K {mcid}{extra} >>")
    };
    tagged_with(
        title,
        [
            element("P", 0, elements[0]),
            element("P", 1, elements[1]),
            element("Figure", 2, elements[2]),
        ],
    )
}

/// [`tagged`] with the three elements written out.
fn tagged_with(title: &str, elements: [String; 3]) -> Vec<u8> {
    let content = format!(
        "/P <</MCID 0>> BDC BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET EMC \
/P <</MCID 1>> BDC BT /F1 18 Tf 40 100 Td ({KEPT}) Tj ET EMC \
/Figure <</MCID 2>> BDC 0.5 g 250 180 60 60 re f EMC"
    );
    pdf(
        &[(&content, " /StructParents 0")],
        [400, 400],
        " /StructTreeRoot 39 0 R /MarkInfo << /Marked true >>",
        &[
            (
                39,
                v("<< /Type /StructTreeRoot /K 40 0 R /ParentTree << /Nums [0 [41 0 R 42 0 R 43 0 R]] >> /ParentTreeNextKey 1 >>"),
            ),
            (
                40,
                v(&format!(
                    "<< /Type /StructElem /S /Document /P 39 0 R /T ({title}) /K [41 0 R 42 0 R 43 0 R] >>"
                )),
            ),
            (41, v(&elements[0])),
            (42, v(&elements[1])),
            (43, v(&elements[2])),
        ],
    )
}

/// Plans a mark over the secret's line (and the figure, with `figure`) on `raw`, applies it and
/// saves. Returns the plan, what the apply said and the saved file.
fn redact_tagged(raw: &[u8], figure: bool) -> (RedactPlan, Applied, Vec<u8>) {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).unwrap();
    let mut marks = vec![user(0, [30.0, 290.0, 300.0, 325.0])];
    if figure {
        marks.push(user(0, [245.0, 175.0, 315.0, 245.0]));
    }
    let p = plan(e, doc, spec(marks)).unwrap();
    assert!(p.applies(), "{p:?}");
    let a = apply(e, doc, p.id).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert_eq!(check(e, &out, &p.spec), Verdict::Clean);
    assert!(!kit::text_in_file(&out, SECRET));
    (p, a, out)
}

fn has(file: &[u8], what: &str) -> bool {
    file.windows(what.len()).any(|w| w == what.as_bytes())
}

#[test]
fn tags_that_hold_what_goes_go_whole_and_the_plan_says_so() {
    use partridge_protocol::ScrubSet;
    // The actual text of the paragraph that goes says the secret: without the tree the plan would
    // not pass its check, so the tree goes whole with /MarkInfo, and the plan and the apply say so.
    let actual = format!(" /ActualText ({SECRET})");
    for raw in [
        tagged("Report", [actual.as_str(), "", ""]),
        // The secret in the title of an element that stands for nothing that goes.
        tagged(SECRET, ["", "", ""]),
        // The figure that goes has an alternative text: it says what went, though not in its words.
        tagged("Report", ["", "", " /Alt (Portrait of the witness)"]),
    ] {
        let figure = has(&raw, "Portrait");
        let (p, a, out) = redact_tagged(&raw, figure);
        assert!(p.structure && a.structure, "{p:?}");
        assert!(p.spec.scrub.contains(ScrubSet::STRUCTURE));
        for gone in [
            "StructTreeRoot",
            "MarkInfo",
            "StructParents",
            "MCID",
            "Portrait",
        ] {
            assert!(!has(&out, gone), "{gone} is still in the file");
        }
        // What stays on the page stays.
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &out, None).unwrap();
        assert!(page_text(e, doc, 0).0.contains(KEPT));
        let _ = ask(e, RequestBody::Close { doc });
    }
}

#[test]
fn tags_that_say_nothing_of_what_goes_stay() {
    // The paragraph that goes has no text of its own in the tree, the figure that has one stays,
    // and the secret is in no text of the tree: the tree stays as it is.
    let raw = tagged("Report", ["", " /Lang (en)", " /Alt (A grey square)"]);
    let (p, a, out) = redact_tagged(&raw, false);
    assert!(!p.structure && !a.structure, "{p:?}");
    for kept in ["StructTreeRoot", "MarkInfo", "A grey square"] {
        assert!(has(&out, kept), "{kept} went");
    }
}

#[test]
fn a_tree_that_cannot_be_read_goes_whole() {
    // An element whose kids are a string: not a tree the reader knows, so it goes.
    let p_elem = |k: &str| format!("<< /Type /StructElem /S /P /P 40 0 R /Pg 4 0 R /K {k} >>");
    let raw = tagged_with("Report", [p_elem("0"), p_elem("(x)"), p_elem("2")]);
    let (p, _, out) = redact_tagged(&raw, false);
    assert!(p.structure);
    assert!(!has(&out, "StructTreeRoot"));
}

#[test]
fn a_page_with_as_many_annotations_as_allowed_is_redacted_and_one_without_a_box_is_refused() {
    // Exactly the most annotations a page may have, none of them under the mark.
    let annots: Vec<(u32, O)> = (0..MAX_REDACT_ANNOTS as u32)
        .map(|i| {
            (
                100 + i,
                v("<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] >>"),
            )
        })
        .collect();
    let list: Vec<String> = annots.iter().map(|(n, _)| format!("{n} 0 R")).collect();
    let full = pdf(
        &[(&text_page(), &format!(" /Annots [{}]", list.join(" ")))],
        [400, 400],
        "",
        &annots,
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &full, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
    assert!(p.applies(), "{:?}", p.refusals);
    let a = apply(e, doc, p.id).unwrap();
    // What the apply says it did is what the plan listed.
    assert_eq!(a.objects as usize, p.items.len());
    assert_eq!((a.annotations, a.flattened, a.structure), (0, 0, false));
    let _ = ask(e, RequestBody::Close { doc });
    // An annotation (by reference) whose box cannot be read: where it is is not known.
    let boxless = pdf(
        &[(&text_page(), " /Annots [20 0 R]")],
        [400, 400],
        "",
        &[(20, v("<< /Type /Annot /Subtype /Square >>"))],
    );
    let doc = open(e, &boxless, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
    assert_eq!(p.refusals.first().map(|r| r.why), Some(Refusal::Unreadable));
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn a_field_whose_widgets_are_all_marked_goes_without_a_question() {
    // Both widgets of the field lie under the marks: nothing of the field is left elsewhere.
    let raw = pdf(
        &[("BT /F1 18 Tf 40 300 Td (One) Tj ET", " /Annots [21 0 R 22 0 R]")],
        [400, 400],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /FT /Tx /T (shared) /V (Lemon Harbour) /Kids [21 0 R 22 0 R] >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 240 220] /P 4 0 R >>")),
            (22, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 100 240 120] /P 4 0 R >>")),
        ],
    );
    let (p, out) = redact(
        &raw,
        |_, _| {
            vec![
                user(0, [30.0, 190.0, 250.0, 230.0]),
                user(0, [30.0, 90.0, 250.0, 130.0]),
            ]
        },
        &["Lemon Harbour"],
    );
    assert_eq!(
        p.items
            .iter()
            .filter(|i| i.kind == ItemKind::Widget)
            .count(),
        2
    );
    assert!(!kit::text_in_file(&out, "(shared)"));
    // The form is left with no field, so it goes too.
    assert!(!kit::text_in_file(&out, "/AcroForm"));
}

/// A page of `n` small grey images, each with other samples, in a grid of 4 pt cells.
fn images_page(n: u32) -> Vec<u8> {
    let mut content = String::new();
    let mut names = String::new();
    let mut extra: Vec<(u32, O)> = Vec::new();
    for i in 0..n {
        let (x, y) = (10 + 4 * (i % 90), 10 + 4 * (i / 90));
        content.push_str(&format!("q 3 0 0 3 {x} {y} cm /I{i} Do Q "));
        names.push_str(&format!("/I{i} {} 0 R ", 100 + i));
        extra.push((
            100 + i,
            s(
                "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
                &[(i % 256) as u8, (i / 256) as u8],
            ),
        ));
    }
    pdf(
        &[(
            &content,
            &format!(" /Resources << /XObject << {names}>> >>"),
        )],
        [400, 400],
        "",
        &extra,
    )
}

#[test]
fn a_plan_holds_as_many_different_needles_as_a_check_looks_for_and_no_more() {
    use partridge_protocol::MAX_NEEDLES;
    let mut guard = engine();
    let e = &mut guard.0;
    // Each image gives two needles: the hash of its data as stored and of its samples.
    let most = MAX_NEEDLES as u32 / 2;
    for (n, refused) in [(most, false), (most + 1, true)] {
        let doc = open(e, &images_page(n), None).unwrap();
        let p = plan(e, doc, spec(vec![user(0, [0.0, 0.0, 400.0, 400.0])])).unwrap();
        if refused {
            // The page is refused for that (and can be made flat).
            assert_eq!(
                p.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
                vec![Refusal::TooManyNeedles],
                "{n}"
            );
        } else {
            assert_eq!(p.spec.needles.len(), 2 * n as usize);
            assert!(p.applies(), "{:?}", p.refusals);
        }
        let _ = ask(e, RequestBody::Close { doc });
    }
}

#[test]
fn a_plan_lists_as_many_objects_as_a_redaction_may_take_and_no_more() {
    use partridge_protocol::MAX_PLAN_ITEMS;
    let mut guard = engine();
    let e = &mut guard.0;
    for (n, refused) in [(MAX_PLAN_ITEMS, false), (MAX_PLAN_ITEMS + 1, true)] {
        let content = "0 g 10 10 1 1 re f\n".repeat(n);
        let doc = open(e, &pdf(&[(&content, "")], [400, 400], "", &[]), None).unwrap();
        match plan(e, doc, spec(vec![user(0, [5.0, 5.0, 20.0, 20.0])])) {
            Ok(p) => {
                assert!(!refused, "{n}");
                assert_eq!(p.items.len(), n);
            }
            Err(code) => assert!(refused && code == ErrorCode::RedactRefused, "{n} {code:?}"),
        }
        let _ = ask(e, RequestBody::Close { doc });
    }
}

#[test]
fn a_result_outside_the_shape_the_check_reads_refuses_every_marked_page() {
    // An annotation of a subtype outside the canonical profile stays (no mark meets it): the result
    // cannot be checked, so every marked page is refused.
    let raw = pdf(
        &[(&text_page(), " /Annots [20 0 R]")],
        [400, 400],
        "",
        &[(
            20,
            v("<< /Type /Annot /Subtype /Watermark /Rect [300 20 350 70] >>"),
        )],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
    assert!(!p.applies());
    assert_eq!(
        p.refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(0, Refusal::Unchecked)],
        "{p:?}"
    );
}

#[test]
fn a_field_with_another_widget_on_the_same_page_is_refused() {
    // Two widgets of one field on the page, one of them marked: the other still shows the value.
    let raw = pdf(
        &[("BT /F1 18 Tf 40 300 Td (One) Tj ET", " /Annots [21 0 R 22 0 R]")],
        [400, 400],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /FT /Tx /T (shared) /V (Lemon Harbour) /Kids [21 0 R 22 0 R] >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 240 220] /P 4 0 R >>")),
            (22, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 100 240 120] /P 4 0 R >>")),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [30.0, 190.0, 250.0, 230.0])])).unwrap();
    assert_eq!(
        p.refusals.first().map(|r| r.why),
        Some(Refusal::SharedField)
    );
}

#[test]
fn a_big_image_under_a_mark_is_a_needle_by_its_hash() {
    // 1100 by 1100 grey samples: more data than a small limit would hash.
    // Samples that do not compress, so the data stays big when it is stored compressed.
    let mut x: u64 = 88_172_645_463_325_252;
    let samples: Vec<u8> = (0..1100 * 1100)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect();
    let image = s(
        "/Type /XObject /Subtype /Image /Width 1100 /Height 1100 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &samples,
    );
    let raw = pdf(
        &[(
            "q 100 0 0 100 50 50 cm /Im1 Do Q",
            " /Resources << /XObject << /Im1 20 0 R >> >>",
        )],
        [400, 400],
        "",
        &[(20, image)],
    );
    let (p, _) = redact(&raw, |_, _| vec![user(0, [60.0, 60.0, 90.0, 90.0])], &[]);
    // The hash of its data as stored, and of its samples.
    let hashes: Vec<&[u8]> = p
        .spec
        .needles
        .iter()
        .filter(|n| n.kind == NeedleKind::ImageSha256)
        .map(|n| n.bytes.as_slice())
        .collect();
    assert_eq!(hashes.len(), 2);
    let decoded = ring::digest::digest(&ring::digest::SHA256, &samples);
    assert!(hashes.contains(&decoded.as_ref()));
}

#[test]
fn the_needle_of_an_image_is_the_hash_of_its_data() {
    let samples = [10u8, 20, 30, 40];
    let image = s(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &samples,
    );
    let other = s(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &[50, 60, 70, 80],
    );
    let raw = pdf(
        &[(
            "q 40 0 0 40 50 50 cm /Im1 Do Q q 40 0 0 40 200 50 cm /Im2 Do Q",
            " /Resources << /XObject << /Im1 20 0 R /Im2 21 0 R >> >>",
        )],
        [400, 400],
        "",
        &[(20, image), (21, other)],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    // The document as a save writes it, with both images.
    let saved = save_all(e, doc);
    let p = plan(
        e,
        doc,
        spec(vec![
            user(0, [55.0, 55.0, 85.0, 85.0]),
            user(0, [205.0, 55.0, 235.0, 85.0]),
        ]),
    )
    .unwrap();
    let hashes: Vec<&Needle> = p
        .spec
        .needles
        .iter()
        .filter(|n| n.kind == NeedleKind::ImageSha256)
        .collect();
    // Each hash is the one the self-check finds the image by, in the document as a save writes it
    // (a hash in another form would find nothing): of the data as stored and of the samples, for
    // each image.
    assert_eq!(hashes.len(), 4);
    for want in [samples.as_slice(), [50, 60, 70, 80].as_slice()] {
        let d = ring::digest::digest(&ring::digest::SHA256, want);
        assert!(hashes.iter().any(|n| n.bytes == d.as_ref()));
    }
    let _ = ask(e, RequestBody::Close { doc });
    for n in hashes {
        let one = CheckSpec {
            needles: vec![n.clone()],
            ..CheckSpec::default()
        };
        assert!(matches!(check(e, &saved, &one), Verdict::Found(_)), "{n:?}");
    }
}

#[test]
fn an_empty_drawing_in_a_form_does_not_refuse_the_page() {
    // A form that draws an empty path and the secret: the path has no bounds, which is no reason
    // to refuse inside a form.
    let inner = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 30] /Resources << /Font << /F1 3 0 R >> >>",
        format!("0 0 m f BT /F1 12 Tf 0 10 Td ({SECRET}) Tj ET").as_bytes(),
    );
    let page = "q 1 0 0 1 40 300 cm /Fm1 Do Q";
    let raw = pdf(&[(page, "")], [400, 400], "", &[(30, inner)]);
    let region = [35.0, 295.0, 300.0, 330.0];
    let (p, _) = redact(&raw, |_, _| vec![user(0, region)], &[SECRET]);
    assert_eq!(p.items.len(), 1);
}

#[test]
fn a_page_that_would_look_different_outside_the_marks_is_refused_or_made_flat() {
    // A shading with a PostScript calculator function, clipped: PDFium does not write it back so
    // that it looks as it did, so taking an object off the page would change it.
    let function = s("/FunctionType 4 /Domain [0 1] /Range [0 1]", b"{ }");
    let content = format!("q 300 20 50 50 re W n /Sh1 sh Q {}", text_page());
    let raw = pdf(
        &[(
            &content,
            " /Resources << /Font << /F1 3 0 R >> /Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceGray /Coords [300 0 350 0] /Function 20 0 R >> >> >>",
        )],
        [400, 400],
        "",
        &[(20, function)],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [30.0, 290.0, 300.0, 325.0])];
    let p = plan(e, doc, spec(marks.clone())).unwrap();
    assert_eq!(
        p.refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(0, Refusal::Collateral)]
    );
    let flat = plan(
        e,
        doc,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks)
        },
    )
    .unwrap();
    assert_eq!(flat.flattened, vec![0], "{flat:?}");
}

#[test]
fn the_needles_are_the_runs_of_characters_under_the_marks() {
    // Two words marked, one between them and one after not: a needle for each marked word, and
    // nothing of the others (the whole run of text goes all the same).
    let raw = pdf(
        &[(
            "BT /F1 18 Tf 20 300 Td (Alpha    Bravo    Charlie    Delta    Echo) Tj ET",
            "",
        )],
        [600, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let marks: Vec<Mark> = ["Bravo", "Delta"]
        .iter()
        .map(|w| {
            let (start, len) = find(e, doc, 0, w);
            drawn(0, text_box(e, doc, 0, start, len))
        })
        .collect();
    let p = plan(e, doc, spec(marks)).unwrap();
    let mut texts: Vec<&str> = p.spec.needles.iter().filter_map(Needle::as_text).collect();
    texts.sort();
    assert_eq!(texts, vec!["Bravo", "Delta"]);
    assert!(p.applies(), "{p:?}");
    // Two words marked with only spaces between them are one run: one needle with both.
    let marks: Vec<Mark> = ["Bravo", "Charlie"]
        .iter()
        .map(|w| {
            let (start, len) = find(e, doc, 0, w);
            drawn(0, text_box(e, doc, 0, start, len))
        })
        .collect();
    let p = plan(e, doc, spec(marks)).unwrap();
    let texts: Vec<&str> = p.spec.needles.iter().filter_map(Needle::as_text).collect();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].starts_with("Bravo") && texts[0].ends_with("Charlie"),
        "{texts:?}"
    );
}

#[test]
fn objects_of_no_size_on_the_page_do_not_refuse_it() {
    // An empty run of text and an empty form object, drawn on the page with the secret.
    let content = format!(
        "BT /F1 12 Tf 10 10 Td () Tj ET q 1 0 0 1 50 50 cm /Fm1 Do Q {}",
        text_page()
    );
    let raw = pdf(&[(&content, "")], [400, 400], "", &[]);
    let (p, _) = redact(
        &raw,
        |_, _| vec![user(0, [30.0, 290.0, 300.0, 325.0])],
        &[SECRET],
    );
    assert_eq!(p.items.len(), 1, "{:?}", p.items);
}

#[test]
fn an_image_drawn_on_two_pages_is_named_where_it_stays() {
    let image = s(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &[10, 200, 30, 90],
    );
    let page = "q 40 0 0 40 50 50 cm /Im1 Do Q BT /F1 12 Tf 40 300 Td (Kept line of text) Tj ET";
    let res = " /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 20 0 R >> >>";
    let raw = pdf(&[(page, res), (page, res)], [400, 400], "", &[(20, image)]);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [55.0, 55.0, 85.0, 85.0])])).unwrap();
    // The image stays on the second page: named there, and its hash is no needle of the file.
    assert_eq!(p.also_on, vec![1]);
    assert!(!p
        .spec
        .needles
        .iter()
        .any(|n| n.kind == NeedleKind::ImageSha256));
    assert!(p.applies(), "{p:?}");
    // Marked on both pages, nothing of it stays.
    let both = plan(
        e,
        doc,
        spec(vec![
            user(0, [55.0, 55.0, 85.0, 85.0]),
            user(1, [55.0, 55.0, 85.0, 85.0]),
        ]),
    )
    .unwrap();
    assert!(both.also_on.is_empty());
    assert!(both
        .spec
        .needles
        .iter()
        .any(|n| n.kind == NeedleKind::ImageSha256));
}

#[test]
fn a_character_met_only_by_its_loose_box_is_a_needle() {
    // A mark just above the ink of lower-case letters, within the height of the font.
    let raw = pdf(
        &[("BT /F1 18 Tf 40 300 Td (aaaa xxxx) Tj ET", "")],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    // (Four points tall: a mark of a point or less has nothing left inside it for the x-ray and
    // is refused, see `a_thin_region_is_drawn_finer_and_never_passed_for_having_nothing_to_look_at`.)
    let p = plan(e, doc, spec(vec![user(0, [35.0, 312.0, 150.0, 316.0])])).unwrap();
    let texts: Vec<&str> = p.spec.needles.iter().filter_map(Needle::as_text).collect();
    assert!(texts.iter().any(|t| t.contains("aaaa")), "{texts:?}");
}

#[test]
fn content_whose_use_of_resources_cannot_be_read_elsewhere_is_no_error_of_the_rewrite() {
    // The second page has content that cannot be read; the rewrite keeps its resources whole and
    // writes it, and the check of the result then refuses the plan (outside the profile) instead
    // of the rewrite failing.
    let raw = pdf(
        &[
            (&text_page(), ""),
            ("BT /F1 12 Tf 72 300 Td (Odd) Tj ET 1+2 0 m", ""),
        ],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
    assert!(!p.applies());
    assert_eq!(
        p.refusals.first().map(|r| r.why),
        Some(Refusal::Unchecked),
        "{p:?}"
    );
}

#[test]
fn a_widget_that_is_a_field_of_its_own_under_a_group_is_no_shared_field() {
    // Two fields of their own (each widget has its name) under one group: marking one is no
    // question of a shared value.
    let raw = pdf(
        &[("BT /F1 18 Tf 40 300 Td (One) Tj ET", " /Annots [21 0 R 22 0 R]")],
        [400, 400],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /T (group) /Kids [21 0 R 22 0 R] >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (a) /V (Lemon Harbour) /Parent 20 0 R /Rect [40 200 240 220] /P 4 0 R >>")),
            (22, v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (b) /V (Stays here) /Parent 20 0 R /Rect [40 100 240 120] /P 4 0 R >>")),
        ],
    );
    let (p, out) = redact(
        &raw,
        |_, _| vec![user(0, [30.0, 190.0, 250.0, 230.0])],
        &["Lemon Harbour"],
    );
    assert!(p.refusals.is_empty());
    assert!(kit::text_in_file(&out, "Stays here"));
}

#[test]
fn the_values_of_a_choice_are_needles_and_the_state_of_a_check_box_is_not() {
    let raw = pdf(
        &[("BT /F1 18 Tf 40 300 Td (One) Tj ET", " /Annots [20 0 R 21 0 R]")],
        [400, 400],
        " /AcroForm << /Fields [20 0 R 21 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 2097152 /T (pick) /Opt [(Quince Lantern) (Other)] /V [(Quince Lantern) (Other)] /Rect [40 200 240 220] /P 4 0 R >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (tick) /V /Yes /AS /Yes /Rect [40 100 60 120] /P 4 0 R >>")),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(
        e,
        doc,
        spec(vec![
            user(0, [30.0, 190.0, 250.0, 230.0]),
            user(0, [30.0, 90.0, 70.0, 130.0]),
        ]),
    )
    .unwrap();
    let fields: Vec<&str> = p
        .spec
        .needles
        .iter()
        .filter(|n| n.kind == NeedleKind::Field)
        .filter_map(Needle::as_text)
        .collect();
    assert!(fields.contains(&"Quince Lantern"), "{fields:?}");
    assert!(!fields.contains(&"Yes"), "{fields:?}");
}

#[test]
fn a_form_whose_resources_name_itself_is_read_once() {
    // A form that lists itself among its resources (a loop): read once, no pattern draws an image.
    let form = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources << /XObject << /Me 30 0 R >> >>",
        b"0 g 0 0 10 10 re f",
    );
    let content = format!("q 1 0 0 1 300 20 cm /Fm1 Do Q {}", text_page());
    let raw = pdf(&[(&content, "")], [400, 400], "", &[(30, form)]);
    let (p, _) = redact(
        &raw,
        |_, _| vec![user(0, [30.0, 290.0, 300.0, 325.0])],
        &[SECRET],
    );
    assert!(p.refusals.is_empty());
}

#[test]
fn patterns_are_followed_where_they_are_drawn_and_only_images_in_them_refuse() {
    let image = || {
        s(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            &[0],
        )
    };
    let pattern = |content: &[u8], resources: &str| {
        s(
            &format!("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << {resources} >>"),
            content,
        )
    };
    let fill = "/Pattern cs /P1 scn 30 280 300 50 re f ";
    let mut guard = engine();
    let e = &mut guard.0;
    let mut check_one = |raw: Vec<u8>, refused: bool, what: &str| {
        let doc = open(e, &raw, None).unwrap();
        let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
        let why = p.refusals.first().map(|r| r.why);
        if refused {
            assert_eq!(why, Some(Refusal::PatternImage), "{what}: {p:?}");
        } else {
            assert!(
                !p.refusals.iter().any(|r| r.why == Refusal::PatternImage),
                "{what}: {p:?}"
            );
        }
        let _ = ask(e, RequestBody::Close { doc });
    };
    // A pattern that draws a path only: no refusal.
    check_one(
        pdf(
            &[(
                &format!("{fill}{}", text_page()),
                " /Resources << /Font << /F1 3 0 R >> /Pattern << /P1 20 0 R >> >>",
            )],
            [400, 400],
            "",
            &[(20, pattern(b"0 g 0 0 5 5 re f", ""))],
        ),
        false,
        "a path",
    );
    // A pattern that draws an inline image.
    check_one(
        pdf(
            &[(
                &format!("{fill}{}", text_page()),
                " /Resources << /Font << /F1 3 0 R >> /Pattern << /P1 20 0 R >> >>",
            )],
            [400, 400],
            "",
            &[(
                20,
                pattern(
                    b"q 10 0 0 10 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \x80 EI Q",
                    "",
                ),
            )],
        ),
        true,
        "an inline image",
    );
    // A pattern with an image, among the resources of a form the page draws.
    check_one(
        pdf(
            &[(
                &format!("q 1 0 0 1 0 0 cm /Fm1 Do Q {}", text_page()),
                " /Resources << /Font << /F1 3 0 R >> /XObject << /Fm1 30 0 R >> >>",
            )],
            [400, 400],
            "",
            &[
                (
                    30,
                    s(
                        "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /Pattern << /P1 20 0 R >> >>",
                        fill.as_bytes(),
                    ),
                ),
                (20, pattern(b"/Im Do", "/XObject << /Im 21 0 R >>")),
                (21, image()),
            ],
        ),
        true,
        "a form",
    );
    // In the look of a state of a check box on the page.
    check_one(
        pdf(
            &[(&text_page(), " /Annots [22 0 R]")],
            [400, 400],
            "",
            &[
                (
                    22,
                    v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (tick) /AS /On /Rect [300 20 320 40] /AP << /N << /On 30 0 R >> >> >>"),
                ),
                (
                    30,
                    s(
                        "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << /Pattern << /P1 20 0 R >> >>",
                        b"/Pattern cs /P1 scn 0 0 20 20 re f",
                    ),
                ),
                (20, pattern(b"/Im Do", "/XObject << /Im 21 0 R >>")),
                (21, image()),
            ],
        ),
        true,
        "a look",
    );
}

// ---- Fix round 1 of the review -------------------------------------------------------------------

/// Pages of 400 x 400 with their content and extra page keys; Helvetica as `/F1` (object 3),
/// `extra` objects from 20 on, `catalog` added to the catalog, `trailer` to the trailer.
fn doc(pages: &[(&str, &str)], catalog: &str, extra: &[(u32, O)], trailer: &str) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (
            2,
            v(&format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                pages.len()
            )),
        ),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
    ];
    for (i, (content, page)) in pages.iter().enumerate() {
        let n = 4 + 2 * i as u32;
        let resources = if page.contains("/Resources") {
            ""
        } else {
            " /Resources << /Font << /F1 3 0 R >> >>"
        };
        objs.push((
            n,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400]{resources} /Contents {} 0 R{page} >>",
                n + 1
            )),
        ));
        objs.push((n + 1, s("", content.as_bytes())));
    }
    objs.extend(extra.iter().cloned());
    file(&objs, trailer, false, &[])
}

/// A Type 3 font (object 20) whose glyph `a` declares the box `d1` but paints the square `ink`
/// (glyph units; the font matrix is 0.01, so at 10 pt a unit is a tenth of a point).
fn type3(d1: &str, ink: &str) -> Vec<(u32, O)> {
    vec![
        (
            20,
            v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >> >>"),
        ),
        (21, s("", format!("{d1} {ink} re f").as_bytes())),
    ]
}

const T3_RESOURCES: &str = " /Resources << /Font << /F1 3 0 R /T3 20 0 R >> >>";

#[test]
fn a_glyph_that_draws_outside_the_box_it_declares_is_refused_and_can_be_made_flat() {
    // The text object sits at (40, 40) and its bounds follow the declared box (40..50); its ink
    // lies at (140..190): the mark over the ink meets no object by bounds, and the x-ray sees it.
    let content = format!("BT /T3 10 Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET");
    let raw = doc(
        &[(&content, T3_RESOURCES)],
        "",
        &type3("100 0 0 0 100 100 d1", "1000 1000 500 500"),
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [130.0, 130.0, 200.0, 200.0])];
    // The glyph paints outside the box it declares: the bounds of the page cannot be trusted.
    let refused = plan(e, d, spec(marks.clone())).unwrap();
    assert_eq!(
        refused.refusals,
        vec![partridge_protocol::PageRefusal {
            page: 0,
            why: Refusal::Type3Unmeasured
        }]
    );
    assert!(!refused.applies());
    // Behind that rule, the x-ray sees the ink under the mark.
    partridge_engine::redact::trust_type3_for_tests(true);
    let behind = plan(e, d, spec(marks.clone()));
    partridge_engine::redact::trust_type3_for_tests(false);
    assert_eq!(
        behind.unwrap().refusals,
        vec![partridge_protocol::PageRefusal {
            page: 0,
            why: Refusal::InkUnderMark
        }]
    );
    let flat = plan(
        e,
        d,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks)
        },
    )
    .unwrap();
    assert!(flat.applies(), "{flat:?}");
    assert_eq!(flat.flattened, vec![0]);
    apply(e, d, flat.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, "1000 1000 500 500 re"));
    assert_eq!(check(e, &out, &flat.spec), Verdict::Clean);
    // The same glyph described with `d0` is measured by what it draws, and goes as a text object.
    let content = "BT /T3 10 Tf 40 40 Td (a) Tj ET";
    let raw = doc(
        &[(content, T3_RESOURCES)],
        "",
        &type3("100 0 d0", "1000 1000 500 500"),
        "",
    );
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [130.0, 130.0, 200.0, 200.0])])).unwrap();
    assert!(p.applies(), "{p:?}");
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].kind, ItemKind::Text);
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn a_glyph_whose_declared_box_is_under_the_mark_and_whose_ink_is_elsewhere_is_refused() {
    // The declared box (40..50) meets the mark, so the object goes; its ink (140..190) lies
    // outside the mark and outside the box of what goes: the page would look different there.
    let content = format!("BT /T3 10 Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET");
    let raw = doc(
        &[(&content, T3_RESOURCES)],
        "",
        &type3("100 0 0 0 100 100 d1", "1000 1000 500 500"),
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let marks = || spec(vec![user(0, [35.0, 35.0, 55.0, 55.0])]);
    let p = plan(e, d, marks()).unwrap();
    assert_eq!(p.refusals[0].why, Refusal::Type3Unmeasured);
    // Behind the rule for such glyphs, the look outside the regions sees it.
    partridge_engine::redact::trust_type3_for_tests(true);
    let p = plan(e, d, marks());
    partridge_engine::redact::trust_type3_for_tests(false);
    assert_eq!(
        p.unwrap()
            .refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(0, Refusal::Collateral)]
    );
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn the_check_draws_the_page_without_the_box_and_finds_what_it_only_covers() {
    let region = [130.0, 130.0, 200.0, 200.0];
    let spec = CheckSpec {
        regions: vec![partridge_protocol::CheckRegion {
            page: 0,
            rect: region,
            fill: [0, 0, 0],
        }],
        ..CheckSpec::default()
    };
    let mut guard = engine();
    let e = &mut guard.0;
    // The check judges files as the engine writes them.
    let written = |e: &mut partridge_engine::Engine, raw: &[u8]| {
        let d = open(e, raw, None).unwrap();
        let out = save_all(e, d);
        let _ = ask(e, RequestBody::Close { doc: d });
        out
    };
    // A box over nothing: clean, also when the box is drawn inside a form object.
    let boxed = "0 g 130 130 70 70 re f";
    let clean = written(e, &doc(&[(boxed, "")], "", &[], ""));
    assert_eq!(check(e, &clean, &spec), Verdict::Clean);
    let in_form = doc(
        &[("/Fm1 Do", " /Resources << /XObject << /Fm1 20 0 R >> >>")],
        "",
        &[(
            20,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 400 400]",
                boxed.as_bytes(),
            ),
        )],
        "",
    );
    let in_form = written(e, &in_form);
    assert_eq!(check(e, &in_form, &spec), Verdict::Clean);
    // The glyph that draws outside its declared box, under the box: the box only covers it.
    let content = format!("BT /T3 10 Tf 40 40 Td (a) Tj ET {boxed}");
    let covered = doc(
        &[(&content, T3_RESOURCES)],
        "",
        &type3("100 0 0 0 100 100 d1", "1000 1000 500 500"),
        "",
    );
    let covered = written(e, &covered);
    match check(e, &covered, &spec) {
        Verdict::Found(f) => assert!(
            f.iter()
                .any(|f| f.place == partridge_protocol::Place::RegionDrawing),
            "{f:?}"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_page_made_flat_by_a_plan_is_held_to_the_check_of_flat_pages() {
    let content = format!(
        "/OC /L1 BDC BT /F1 18 Tf 40 200 Td (Hidden Marzipan) Tj ET EMC BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET"
    );
    let raw = doc(
        &[(
            &content,
            " /Resources << /Font << /F1 3 0 R >> /Properties << /L1 20 0 R >> >>",
        )],
        " /OCProperties << /OCGs [20 0 R] /D << /OFF [20 0 R] >> >>",
        &[(20, v("<< /Type /OCG /Name (Layer) >>"))],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let flat = PlanSpec {
        flatten_refused: true,
        ..spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])
    };
    partridge_engine::redact::spoil_next_flat_for_tests();
    assert!(plan(e, d, flat.clone()).is_err());
    // Without the spoiling, the same plan applies.
    assert!(plan(e, d, flat).unwrap().applies());
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn a_plan_is_stale_after_a_change_of_the_form_designer() {
    use common::designer;
    use partridge_protocol::{AuthorOp, DesignField, DesignKind, DesignProps};
    let mut guard = engine();
    let e = &mut guard.0;
    let (d, _file) = designer::open(e, &kit::simple_pdf(2));
    let field = DesignField {
        name: "PRIVATEFIELD".into(),
        kind: DesignKind::Text,
        props: DesignProps {
            default_value: "Private Default Value".into(),
            ..DesignProps::default()
        },
        widgets: vec![designer::widget(1, [72.0, 120.0, 272.0, 142.0])],
    };
    designer::apply_ok(e, d, vec![AuthorOp::Add(field)]);
    let p = plan(e, d, spec(vec![user(0, [50.0, 50.0, 100.0, 100.0])])).unwrap();
    assert!(p.applies(), "{p:?}");
    designer::apply_ok(
        e,
        d,
        vec![AuthorOp::Remove {
            name: "PRIVATEFIELD".into(),
        }],
    );
    assert_eq!(apply(e, d, p.id), Err(ErrorCode::RedactStale));
    // A plan made after the change applies, and the field stays removed.
    let p = plan(e, d, spec(vec![user(0, [50.0, 50.0, 100.0, 100.0])])).unwrap();
    apply(e, d, p.id).unwrap();
    let out = save_all(e, d);
    assert!(!kit::text_in_file(&out, "PRIVATEFIELD"));
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn a_long_comment_under_a_mark_is_cut_into_needles_and_found_elsewhere() {
    let long: String = format!("{SECRET} ") + &"lorem ipsum dolor ".repeat(70);
    assert!(long.len() > 1024);
    let raw = doc(
        &[
            (
                "BT /F1 12 Tf 40 360 Td (Title line) Tj ET",
                " /Annots [20 0 R]",
            ),
            (
                "BT /F1 12 Tf 40 360 Td (Page two) Tj ET",
                " /Annots [21 0 R]",
            ),
        ],
        "",
        &[
            (
                20,
                v(&format!(
                    "<< /Type /Annot /Subtype /Text /Rect [40 150 60 170] /Contents ({long}) >>"
                )),
            ),
            (
                21,
                v(&format!(
                    "<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /Contents ({long}) >>"
                )),
            ),
        ],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [30.0, 140.0, 80.0, 180.0])])).unwrap();
    let pieces = p
        .spec
        .needles
        .iter()
        .filter(|n| n.kind == NeedleKind::Annotation)
        .count();
    assert!(pieces >= 2, "{:?}", p.spec.needles);
    assert!(p.spec.needles.iter().all(|n| n.is_valid()));
    assert!(matches!(p.verdict, Verdict::Found(_)), "{p:?}");
    assert!(!p.applies());
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn a_check_box_emptied_everywhere_keeps_no_state_in_its_other_widget() {
    let on = || {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20]",
            b"0 g 2 2 16 16 re f",
        )
    };
    let off = || s("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"");
    let raw = doc(
        &[
            ("BT /F1 12 Tf 40 360 Td (One) Tj ET", " /Annots [21 0 R]"),
            ("BT /F1 12 Tf 40 360 Td (Two) Tj ET", " /Annots [22 0 R]"),
        ],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /FT /Btn /T (Checked) /V /Yes /Kids [21 0 R 22 0 R] >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 60 220] /P 4 0 R /AS /Yes /AP << /N << /Yes 23 0 R /Off 24 0 R >> >> >>")),
            (22, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 60 220] /P 6 0 R /AS /Yes /AP << /N << /Yes 25 0 R /Off 26 0 R >> >> >>")),
            (23, on()),
            (24, off()),
            (25, on()),
            (26, off()),
        ],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(
        e,
        d,
        PlanSpec {
            clear_shared_fields: true,
            ..spec(vec![user(0, [30.0, 190.0, 70.0, 230.0])])
        },
    )
    .unwrap();
    assert!(p.applies(), "{p:?}");
    apply(e, d, p.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    for state in ["/AS /Yes", "/AS/Yes", "/V /Yes", "/V/Yes", "/AS"] {
        assert!(!kit::text_in_file(&out, state), "{state}");
    }
    // The other widget stays, and draws nothing that says the box was checked.
    assert!(kit::text_in_file(&out, "(Checked)"));
}

/// Page 0 shows the secret (marked); page 1 shows `page1`; the title of the document is `title`.
fn copies(page1: &str, title: &str) -> Vec<u8> {
    doc(
        &[
            (&text_page(), ""),
            (page1, " /Resources << /Font << /F1 3 0 R >> >>"),
        ],
        "",
        &[(50, v(&format!("<< /Title ({title}) >>")))],
        " /Info 50 0 R",
    )
}

#[test]
fn text_shown_elsewhere_counts_only_as_a_reader_sees_it_and_is_still_looked_for_outside_the_pages()
{
    let marks = || spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])]);
    let shown = format!("BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET");
    let mut guard = engine();
    let e = &mut guard.0;
    // Shown on page 2 and nowhere else: the plan applies, names page 2 with the box of the copy,
    // and keeps the text as a needle of the places outside the pages.
    let raw = copies(&shown, "Nothing here");
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, marks()).unwrap();
    assert!(p.applies(), "{p:?}");
    assert_eq!(p.also_on, vec![1]);
    assert!(!p.also_marks.is_empty());
    assert!(p
        .also_marks
        .iter()
        .all(|m| m.page == 1 && m.kind == ItemKind::Text));
    // The box of the copy is where page 2 draws it (y 200 is 200 from the top on a page of 400).
    let b = p.also_marks[0].rect;
    assert!(
        b[0] < 45.0 && b[2] > 200.0 && b[1] < 200.0 && b[3] > 185.0,
        "{b:?}"
    );
    assert!(p
        .spec
        .needles
        .iter()
        .any(|n| n.kind == NeedleKind::Elsewhere && n.as_text() == Some(SECRET)));
    let _ = ask(e, RequestBody::Close { doc: d });
    // Also in the title: the copy on page 2 does not stop the search of the title.
    let raw = copies(&shown, SECRET);
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, marks()).unwrap();
    assert!(!p.applies());
    match &p.verdict {
        Verdict::Found(f) => assert!(
            f.iter().any(|f| f.needle == Some(NeedleKind::Elsewhere)),
            "{f:?}"
        ),
        other => panic!("{other:?}"),
    }
    let _ = ask(e, RequestBody::Close { doc: d });
    // Copies nobody sees, and a longer word, are no reason: the needle stays a needle of the whole
    // file, and the plan is refused (the copy is found).
    for page1 in [
        format!("BT 3 Tr /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
        format!("1 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
        format!("q 0 0 10 10 re W n BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET Q"),
        format!("BT /F1 18 Tf 40 600 Td ({SECRET}) Tj ET"),
        format!("BT /F1 12 Tf 40 200 Td ({SECRET}ia Holdings) Tj ET"),
    ] {
        let raw = copies(&page1, "Nothing here");
        let d = open(e, &raw, None).unwrap();
        let p = plan(e, d, marks()).unwrap();
        assert!(p.also_on.is_empty(), "{page1}: {:?}", p.also_on);
        assert!(p.also_marks.is_empty(), "{page1}");
        assert!(!p.applies(), "{page1}: {p:?}");
        assert!(
            p.spec
                .needles
                .iter()
                .all(|n| n.kind != NeedleKind::Elsewhere),
            "{page1}"
        );
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

/// A page whose text "Hidden Marzipan" is in marked content `/OC /MC0`, where `MC0` is object 21
/// (`membership`), with the groups 20 (on) and 22 (off), and the secret outside it.
fn layered(membership: &str) -> Vec<u8> {
    layered_with(membership, "/ON [20 0 R] /OFF [22 0 R]")
}

/// [`layered`] with the default configuration `d`.
fn layered_with(membership: &str, d: &str) -> Vec<u8> {
    layered_full(membership, "20 0 R 22 0 R", d)
}

/// [`layered`] with the groups `ocgs` of `/OCProperties` and the default configuration `d`.
fn layered_full(membership: &str, ocgs: &str, d: &str) -> Vec<u8> {
    let content = format!(
        "/OC /MC0 BDC BT /F1 18 Tf 40 200 Td (Hidden Marzipan) Tj ET EMC BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET"
    );
    doc(
        &[(
            &content,
            " /Resources << /Font << /F1 3 0 R >> /Properties << /MC0 21 0 R >> >>",
        )],
        &format!(" /OCProperties << /OCGs [{ocgs}] /D << {d} >> >>"),
        &[
            (20, v("<< /Type /OCG /Name (On) >>")),
            (21, v(membership)),
            (22, v("<< /Type /OCG /Name (Off) >>")),
            // The groups of a membership dictionary given by reference.
            (23, v("[22 0 R]")),
            // Parts of a visibility expression given by reference: an expression, a group that
            // does not say its type (on: it is not in /OFF), and something that is neither.
            (24, v("[/Not 22 0 R]")),
            (25, v("<< /Name (Untyped) >>")),
            (26, v("5")),
        ],
        "",
    )
}

#[test]
fn content_hidden_through_a_membership_dictionary_is_refused_as_a_hidden_layer() {
    let mut guard = engine();
    let e = &mut guard.0;
    for (membership, hidden) in [
        ("<< /Type /OCMD /OCGs [20 0 R] /P /AllOff >>", true),
        ("<< /Type /OCMD /OCGs [20 0 R] /P /AnyOff >>", true),
        ("<< /Type /OCMD /OCGs [20 0 R 22 0 R] /P /AnyOff >>", false),
        ("<< /Type /OCMD /OCGs [22 0 R] /P /AllOff >>", false),
        ("<< /Type /OCMD /OCGs [20 0 R 22 0 R] /P /AllOn >>", true),
        ("<< /Type /OCMD /OCGs [20 0 R] /P /AllOn >>", false),
        ("<< /Type /OCMD /OCGs [20 0 R 22 0 R] /P /AnyOn >>", false),
        ("<< /Type /OCMD /OCGs [20 0 R 22 0 R] >>", false),
        ("<< /Type /OCMD /OCGs 22 0 R >>", true),
        ("<< /Type /OCMD /OCGs 20 0 R >>", false),
        ("<< /Type /OCMD /VE [/Not 20 0 R] >>", true),
        ("<< /Type /OCMD /VE [/Not 22 0 R] >>", false),
        (
            "<< /Type /OCMD /VE [/And 20 0 R [/Or 22 0 R 20 0 R]] >>",
            false,
        ),
        ("<< /Type /OCMD /VE [/And 20 0 R 22 0 R] >>", true),
        // What cannot be evaluated counts as hidden.
        ("<< /Type /OCMD /OCGs [20 0 R] /P /Sometimes >>", true),
        ("<< /Type /OCMD /VE [/Xor 20 0 R 22 0 R] >>", true),
        ("<< /Type /OCMD /VE [/Not 20 0 R 22 0 R] >>", true),
        ("<< /Type /OCMD /VE [/And] >>", true),
        ("<< /Type /OCMD /VE (20 0 R) >>", true),
        // A group the configuration does not list is on, as a reader takes it.
        ("<< /Type /OCG /Name (Unlisted) >>", false),
    ] {
        let raw = layered(membership);
        let d = open(e, &raw, None).unwrap();
        let p = plan(e, d, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])).unwrap();
        let refused = p.refusals.iter().any(|r| r.why == Refusal::HiddenLayer);
        assert_eq!(refused, hidden, "{membership}: {p:?}");
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

#[test]
fn the_default_configuration_of_the_layers_is_read_with_its_base_state_and_its_uses() {
    let mut guard = engine();
    let e = &mut guard.0;
    for (membership, d, hidden) in [
        // Everything off but what /ON names.
        (
            "<< /Type /OCMD /OCGs [20 0 R] >>",
            "/BaseState /OFF /ON [20 0 R]",
            false,
        ),
        (
            "<< /Type /OCMD /OCGs [22 0 R] >>",
            "/BaseState /OFF /ON [20 0 R]",
            true,
        ),
        // States set by use cannot be evaluated: hidden.
        (
            "<< /Type /OCMD /OCGs [20 0 R] >>",
            "/ON [20 0 R] /AS [<< /Event /View /OCGs [20 0 R] /Category [/View] >>]",
            true,
        ),
        (
            "<< /Type /OCMD /OCGs [20 0 R] >>",
            "/ON [20 0 R] /AS []",
            false,
        ),
        // A membership dictionary of no groups has no say; one whose groups are given by
        // reference to an array is read through it.
        ("<< /Type /OCMD >>", "/ON [20 0 R] /OFF [22 0 R]", false),
        (
            "<< /Type /OCMD /OCGs 23 0 R >>",
            "/ON [20 0 R] /OFF [22 0 R]",
            true,
        ),
        // Parts of an expression by reference.
        (
            "<< /Type /OCMD /VE 24 0 R >>",
            "/ON [20 0 R] /OFF [22 0 R]",
            false,
        ),
        (
            "<< /Type /OCMD /VE [/And 25 0 R 20 0 R] >>",
            "/ON [20 0 R] /OFF [22 0 R]",
            false,
        ),
        (
            "<< /Type /OCMD /VE [/And 26 0 R 20 0 R] >>",
            "/ON [20 0 R] /OFF [22 0 R]",
            true,
        ),
        // A membership dictionary without its /Type, by its /OCGs.
        ("<< /OCGs [22 0 R] >>", "/ON [20 0 R] /OFF [22 0 R]", true),
        ("<< /OCGs [20 0 R] >>", "/ON [20 0 R] /OFF [22 0 R]", false),
        // An expression deeper than is followed: hidden (32 times /Not of a group that is on).
        (
            "<< /Type /OCMD /VE DEEP >>",
            "/ON [20 0 R] /OFF [22 0 R]",
            true,
        ),
        // As deep as is followed: read (31 times /Not of a group that is off).
        (
            "<< /Type /OCMD /VE NEARLY >>",
            "/ON [20 0 R] /OFF [22 0 R]",
            false,
        ),
    ] {
        let deep = format!("{}20 0 R{}", "[/Not ".repeat(32), "]".repeat(32));
        let nearly = format!("{}22 0 R{}", "[/Not ".repeat(31), "]".repeat(31));
        let membership = membership.replace("DEEP", &deep).replace("NEARLY", &nearly);
        let raw = layered_with(&membership, d);
        let doc_id = open(e, &raw, None).unwrap();
        let p = plan(e, doc_id, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])).unwrap();
        let refused = p.refusals.iter().any(|r| r.why == Refusal::HiddenLayer);
        assert_eq!(refused, hidden, "{membership} {d}: {p:?}");
        let _ = ask(e, RequestBody::Close { doc: doc_id });
    }
}

#[test]
fn a_group_without_its_type_is_known_by_the_list_of_groups() {
    let mut guard = engine();
    let e = &mut guard.0;
    // Object 21 is listed among the groups and is off: a group, though it does not say so.
    let raw = layered_full(
        "<< /Name (Untyped) >>",
        "20 0 R 21 0 R 22 0 R",
        "/ON [20 0 R] /OFF [21 0 R]",
    );
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])).unwrap();
    assert!(
        p.refusals.iter().any(|r| r.why == Refusal::HiddenLayer),
        "{p:?}"
    );
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn what_marked_content_says_of_what_goes_is_taken_out_of_what_stays() {
    // The description of the image is in the properties of marked content that a kept path shares.
    let content = "/Figure <</Alt (Passport photo of Zebracorn Quillfeather)>> BDC q 60 0 0 60 250 180 cm /Im1 Do Q 0 0 1 rg 20 20 40 40 re f EMC /Span <</ActualText (Zebracorn Quillfeather again)>> BDC q 60 0 0 60 250 100 cm /Im1 Do Q 0 0 1 rg 20 80 40 10 re f EMC BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET";
    let raw = doc(
        &[(
            content,
            " /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 20 0 R >> >>",
        )],
        "",
        &[(
            20,
            s(
                "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8",
                &[255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30],
            ),
        )],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [240.0, 90.0, 320.0, 250.0])])).unwrap();
    assert!(p.applies(), "{p:?}");
    apply(e, d, p.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, "Zebracorn"));
    assert!(!kit::text_in_file(&out, "Passport"));
    // The paths that shared the marked content stay.
    assert_eq!(check(e, &out, &p.spec), Verdict::Clean);
}

#[test]
fn a_page_with_more_characters_than_a_check_places_is_refused_or_made_flat() {
    let line = "x".repeat(200);
    let mut content = String::from("BT /F1 1 Tf 10 390 Td ");
    for _ in 0..201 {
        content.push_str(&format!("({line}) Tj 0 -1.5 Td "));
    }
    content.push_str(&format!("ET BT /F1 18 Tf 40 30 Td ({SECRET}) Tj ET"));
    let raw = doc(&[(&content, "")], "", &[], "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [30.0, 20.0, 330.0, 55.0])];
    let p = plan(e, d, spec(marks.clone())).unwrap();
    assert_eq!(
        p.refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(0, Refusal::TooManyGlyphs)]
    );
    let flat = plan(
        e,
        d,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks)
        },
    )
    .unwrap();
    assert_eq!(flat.flattened, vec![0]);
    assert!(flat.applies(), "{flat:?}");
    let _ = ask(e, RequestBody::Close { doc: d });
}

/// A page with the secret under a redaction mark another program never applied (object 20), and
/// a line that stays.
fn foreign_redact(page2: bool) -> Vec<u8> {
    let annot = v("<< /Type /Annot /Subtype /Redact /Rect [30 290 330 325] /QuadPoints [30 325 330 325 30 290 330 290] /IC [0 0 0] >>");
    let mut pages = vec![(text_page(), " /Annots [20 0 R]".to_string())];
    if page2 {
        pages.insert(
            0,
            (
                "BT /F1 12 Tf 40 200 Td (Cover page) Tj ET".to_string(),
                String::new(),
            ),
        );
    }
    let refs: Vec<(&str, &str)> = pages
        .iter()
        .map(|(c, k)| (c.as_str(), k.as_str()))
        .collect();
    doc(&refs, "", &[(20, annot)], "")
}

#[test]
fn redaction_marks_of_another_program_are_applied_or_removed_only_when_chosen() {
    let mut guard = engine();
    let e = &mut guard.0;
    // Kept: the plan is refused on the page that has one, even when only another page is marked.
    let raw = foreign_redact(true);
    let d = open(e, &raw, None).unwrap();
    let kept = plan(e, d, spec(vec![user(0, [30.0, 190.0, 200.0, 215.0])])).unwrap();
    assert_eq!(
        kept.refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(1, Refusal::ForeignRedact)]
    );
    assert!(!kept.applies());
    // Making pages flat is no answer to them.
    let flat = plan(
        e,
        d,
        PlanSpec {
            flatten_refused: true,
            ..spec(vec![user(0, [30.0, 190.0, 200.0, 215.0])])
        },
    )
    .unwrap();
    assert_eq!(flat.refusals[0].why, Refusal::ForeignRedact);
    assert!(flat.flattened.is_empty());
    // Applied as marks: what lies under them goes, and so do they.
    let applied = plan(
        e,
        d,
        PlanSpec {
            foreign: ForeignRedacts::Apply,
            ..spec(vec![user(0, [30.0, 190.0, 200.0, 215.0])])
        },
    )
    .unwrap();
    assert!(applied.applies(), "{applied:?}");
    assert!(applied
        .items
        .iter()
        .any(|i| i.page == 1 && i.kind == ItemKind::Text));
    apply(e, d, applied.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, SECRET));
    assert!(!kit::text_in_file(&out, "/Redact"));
    assert!(kit::text_in_file(&out, KEPT));
    assert_eq!(check(e, &out, &applied.spec), Verdict::Clean);
    // Removed: they go, and what lay under them stays (the person chose not to apply them).
    let d = open(e, &raw, None).unwrap();
    let removed = plan(
        e,
        d,
        PlanSpec {
            foreign: ForeignRedacts::Remove,
            ..spec(vec![user(0, [30.0, 190.0, 200.0, 215.0])])
        },
    )
    .unwrap();
    assert!(removed.applies(), "{removed:?}");
    apply(e, d, removed.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, "/Redact"));
    assert!(kit::text_in_file(&out, SECRET));
}

#[test]
fn replies_and_states_of_a_comment_that_goes_go_with_it() {
    let raw = doc(
        &[
            (
                "BT /F1 12 Tf 40 360 Td (Title line) Tj ET",
                " /Annots [20 0 R 21 0 R 22 0 R]",
            ),
            ("BT /F1 12 Tf 40 360 Td (Page two) Tj ET", " /Annots [23 0 R]"),
        ],
        "",
        &[
            (
                20,
                v("<< /Type /Annot /Subtype /Text /Rect [40 150 60 170] /Contents (Periwinkle Anvil) /NM (c1) >>"),
            ),
            // A reply placed elsewhere on the page, with its popup.
            (
                21,
                v("<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /IRT 20 0 R /RT /R /Contents (Agreed, the account is 1234 5678) /Popup 22 0 R >>"),
            ),
            (
                22,
                v("<< /Type /Annot /Subtype /Popup /Rect [300 200 380 260] /Parent 21 0 R >>"),
            ),
            // A review state of the comment, listed on another page, and a reply to the reply.
            (
                23,
                v("<< /Type /Annot /Subtype /Text /Rect [10 10 20 20] /IRT 21 0 R /StateModel /Review /State /Accepted /Contents (Accepted by Kari Holm) >>"),
            ),
        ],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [30.0, 140.0, 80.0, 180.0])])).unwrap();
    assert!(p.applies(), "{p:?}");
    apply(e, d, p.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    for t in ["Periwinkle Anvil", "1234 5678", "Kari Holm", "/Popup"] {
        assert!(!kit::text_in_file(&out, t), "{t}");
    }
    assert_eq!(check(e, &out, &p.spec), Verdict::Clean);
}

#[test]
fn letters_drawn_between_others_are_joined_into_one_needle_for_each_region() {
    // One run of text (one TJ): after each letter of the word, a letter far to the right of the
    // mark, then back. No run under the mark is longer than one letter; the object goes whole.
    let mut content = String::from("BT /F1 18 Tf 40 300 Td [");
    for c in "Zebracorn".chars() {
        content.push_str(&format!("({c}) -16000 (q) 16556 "));
    }
    content.push_str("] TJ ET");
    let raw = doc(
        &[(&content, "")],
        "",
        &[(50, v("<< /Title (Zebracorn) >>"))],
        " /Info 50 0 R",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [30.0, 290.0, 180.0, 325.0])])).unwrap();
    assert!(
        p.spec.needles.iter().any(|n| n.kind == NeedleKind::Text
            && n.as_text()
                .is_some_and(|t| t.replace(' ', "") == "Zebracorn")),
        "{p:?}"
    );
    // The title still names the word: the plan is refused.
    assert!(matches!(p.verdict, Verdict::Found(_)), "{p:?}");
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn reads_between_a_plan_and_its_apply_keep_it() {
    let raw = pdf(
        &[(&text_page(), ""), (&text_page(), "")],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).unwrap();
    assert!(p.applies(), "{p:?}");
    // Drawing, reading the text of a page, a search and a survey change nothing.
    for body in [
        RequestBody::Render {
            doc: d,
            page: 1,
            width: 100,
            height: 100,
        },
        RequestBody::PageText { doc: d, page: 1 },
        RequestBody::Search {
            doc: d,
            page: 1,
            query: "Kept".into(),
        },
        RequestBody::Redact(RedactRequest::Survey { doc: d }),
    ] {
        assert!(
            !matches!(ask(e, body), ResponseBody::Error { .. }),
            "a read failed"
        );
    }
    apply(e, d, p.id).unwrap();
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn applying_the_marks_of_another_program_counts_them_against_the_most_marks_of_a_plan() {
    let raw = foreign_redact(false);
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    // Tiny marks where nothing is drawn, as many as a plan takes with the one of the document.
    let marks = |n: usize| -> Vec<Mark> {
        (0..n)
            .map(|i| {
                let x = 5.0 + (i % 40) as f32 * 9.0;
                let y = 330.0 + (i / 40) as f32 * 2.5;
                user(0, [x, y, x + 1.0, y + 1.0])
            })
            .collect()
    };
    let apply_them = |n| PlanSpec {
        foreign: ForeignRedacts::Apply,
        ..spec(marks(n))
    };
    let at = plan(e, d, apply_them(partridge_protocol::MAX_MARKS - 1));
    assert!(at.is_ok(), "{at:?}");
    assert_eq!(
        plan(e, d, apply_them(partridge_protocol::MAX_MARKS)).err(),
        Some(ErrorCode::RedactRefused)
    );
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn the_popup_of_a_reply_goes_with_it_and_a_note_that_only_names_it_stays() {
    let raw = doc(
        &[(
            "BT /F1 12 Tf 40 360 Td (Title line) Tj ET",
            " /Annots [20 0 R 21 0 R 22 0 R 24 0 R]",
        )],
        "",
        &[
            (
                20,
                v("<< /Type /Annot /Subtype /Text /Rect [40 150 60 170] /Contents (Periwinkle Anvil) >>"),
            ),
            // A reply with no /Popup of its own; its popup names it as its parent.
            (
                21,
                v("<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /IRT 20 0 R /Contents (Agreed, the account is 1234 5678) >>"),
            ),
            (
                22,
                v("<< /Type /Annot /Subtype /Popup /Rect [300 200 380 260] /Parent 21 0 R >>"),
            ),
            // A note (no popup) that names the reply as its parent: it is no part of it.
            (
                24,
                v("<< /Type /Annot /Subtype /Text /Rect [200 50 220 70] /Parent 21 0 R /Contents (Stays here) >>"),
            ),
        ],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [30.0, 140.0, 80.0, 180.0])])).unwrap();
    assert!(p.applies(), "{p:?}");
    apply(e, d, p.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    for t in ["Periwinkle Anvil", "1234 5678", "/Popup"] {
        assert!(!kit::text_in_file(&out, t), "{t}");
    }
    assert!(kit::text_in_file(&out, "Stays here"));
}

/// A word, a line elsewhere on the page, and a letter of another text object drawn over the first
/// letter of the word (as the fragments of perf_structure_forms in the pdf.js corpus lie): the mark
/// takes text made of pieces that other readers may join in another order.
const SCATTERED: &str = "BT /F1 12 Tf 100 300 Td (Perf) Tj ET BT /F1 12 Tf 40 100 Td (A line elsewhere stays) Tj ET BT /F1 12 Tf 101 299 Td (P) Tj ET";

#[test]
fn text_a_mark_takes_from_pieces_drawn_over_each_other_is_refused_or_made_flat() {
    let raw = doc(&[(SCATTERED, "")], "", &[], "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let marks = vec![user(0, [98.0, 296.0, 130.0, 312.0])];
    let p = plan(e, d, spec(marks.clone())).unwrap();
    assert_eq!(
        p.refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(0, Refusal::ScatteredText)]
    );
    assert!(!p.applies());
    let flat = plan(
        e,
        d,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks)
        },
    )
    .unwrap();
    assert_eq!(flat.flattened, vec![0]);
    assert!(flat.applies(), "{flat:?}");
    apply(e, d, flat.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, "Perf"));
    assert_eq!(check(e, &out, &flat.spec), Verdict::Clean);
}

#[test]
fn text_a_mark_takes_from_lines_read_in_order_is_not_refused() {
    // Two lines of one paragraph in two text objects, and two words of one line in two more.
    let content =
        "BT /F1 12 Tf 100 300 Td (Quillfeather) Tj ET BT /F1 12 Tf 100 286 Td (Zebracorn) Tj ET \
                   BT /F1 12 Tf 100 200 Td (Passport) Tj ET BT /F1 12 Tf 160 200 Td (number) Tj ET";
    let raw = doc(&[(content, "")], "", &[], "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    for rect in [[95.0, 280.0, 200.0, 315.0], [95.0, 195.0, 220.0, 212.0]] {
        let p = plan(e, d, spec(vec![user(0, rect)])).unwrap();
        assert!(p.applies(), "{rect:?}: {p:?}");
    }
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn a_page_with_exactly_as_many_characters_as_allowed_is_redacted() {
    // One line of small letters, as many as PDFium counts on the page, and a mark where nothing is.
    let page = |n: usize| {
        // Strings of at most 10,000 bytes (PDFium cuts longer ones), drawn one after the other.
        let mut content = String::from("BT /F1 1 Tf 10 390 Td ");
        let mut left = n;
        while left > 0 {
            let k = left.min(10_000);
            content.push_str(&format!("({}) Tj ", "x".repeat(k)));
            left -= k;
        }
        content.push_str("ET");
        doc(&[(&content, "")], "", &[], "")
    };
    let mut guard = engine();
    let e = &mut guard.0;
    for (n, refused) in [
        (partridge_protocol::MAX_REDACT_CHARS, false),
        (partridge_protocol::MAX_REDACT_CHARS + 1, true),
    ] {
        let d = open(e, &page(n), None).unwrap();
        let p = plan(e, d, spec(vec![user(0, [200.0, 100.0, 300.0, 200.0])])).unwrap();
        assert_eq!(
            p.refusals.iter().any(|r| r.why == Refusal::TooManyGlyphs),
            refused,
            "{n}: {p:?}"
        );
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

#[test]
fn a_page_that_says_it_is_something_else_refuses_the_plan() {
    // The fuzz target found PDFium stopping while it wrote such a page again after a box was
    // drawn on another page.
    let raw = doc(
        &[
            (&text_page(), ""),
            ("BT /F1 12 Tf 40 360 Td (Two) Tj ET", ""),
        ],
        "",
        &[],
        "",
    );
    let odd = String::from_utf8_lossy(&raw).replacen(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R",
        "<< /Type /Pagex /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R",
        1,
    );
    assert_ne!(odd.as_bytes(), raw.as_slice());
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, odd.as_bytes(), None).unwrap();
    assert_eq!(
        plan(e, d, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])).err(),
        Some(ErrorCode::RedactRefused)
    );
    let _ = ask(e, RequestBody::Close { doc: d });
}

/// The page of the lying glyph (see [`type3`]) with `content`, its resources with the graphics
/// states `/G0` (transparent), `/G1` (blend mode Lighten) and `/G2` (overprint of zero ink).
fn type3_painted(content: &str) -> Vec<u8> {
    let mut extra = type3("100 0 0 0 100 100 d1", "1000 1000 500 500");
    extra.extend([
        (22, v("<< /Type /ExtGState /ca 0 /CA 0 >>")),
        (23, v("<< /Type /ExtGState /BM /Lighten >>")),
        (24, v("<< /Type /ExtGState /OP true /op true /OPM 1 >>")),
    ]);
    doc(
        &[(
            content,
            " /Resources << /Font << /F1 3 0 R /T3 20 0 R >> /ExtGState << /G0 22 0 R /G1 23 0 R /G2 24 0 R >> >>",
        )],
        "",
        &extra,
        "",
    )
}

/// The lying glyph painted in ways a reader does not see: (name, content, whether the x-ray, with
/// every object made to draw opaque black ink, can see it).
fn unseen_paints() -> Vec<(&'static str, String, bool)> {
    let kept = format!("BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET");
    vec![
        (
            "white on a banner the mark takes",
            format!("0 g 130 130 70 70 re f 1 g BT /T3 10 Tf 40 40 Td (a) Tj ET 0 g {kept}"),
            true,
        ),
        (
            "white",
            format!("1 g BT /T3 10 Tf 40 40 Td (a) Tj ET 0 g {kept}"),
            true,
        ),
        (
            "transparent",
            format!("q /G0 gs BT /T3 10 Tf 40 40 Td (a) Tj ET Q {kept}"),
            true,
        ),
        (
            "blended away",
            format!("q /G1 gs 0 g BT /T3 10 Tf 40 40 Td (a) Tj ET Q {kept}"),
            true,
        ),
        (
            "overprinted with no ink",
            format!("q /G2 gs 0 0 0 0 k BT /T3 10 Tf 40 40 Td (a) Tj ET Q {kept}"),
            true,
        ),
        (
            "invisible",
            format!("BT 3 Tr /T3 10 Tf 40 40 Td (a) Tj ET {kept}"),
            true,
        ),
        (
            "clip only",
            format!("q BT 7 Tr /T3 10 Tf 40 40 Td (a) Tj ET Q {kept}"),
            true,
        ),
        // A clip cannot be taken off through PDFium: only the rule for such glyphs sees this one.
        (
            "clipped away",
            format!("q 0 0 20 20 re W n BT /T3 10 Tf 40 40 Td (a) Tj ET Q {kept}"),
            false,
        ),
    ]
}

#[test]
fn a_glyph_that_paints_outside_its_box_is_refused_however_it_is_painted() {
    let mut guard = engine();
    let e = &mut guard.0;
    let marks = || spec(vec![user(0, [130.0, 130.0, 200.0, 200.0])]);
    for (name, content, seen) in unseen_paints() {
        let raw = type3_painted(&content);
        let d = open(e, &raw, None).unwrap();
        // The rule for such glyphs refuses the page, and making it flat takes the glyph.
        let p = plan(e, d, marks()).unwrap();
        assert_eq!(
            p.refusals
                .iter()
                .map(|r| (r.page, r.why))
                .collect::<Vec<_>>(),
            vec![(0, Refusal::Type3Unmeasured)],
            "{name}"
        );
        let flat = plan(
            e,
            d,
            PlanSpec {
                flatten_refused: true,
                ..marks()
            },
        )
        .unwrap();
        assert!(flat.applies(), "{name}: {flat:?}");
        assert_eq!(flat.flattened, vec![0], "{name}");
        // Behind the rule, the x-ray counts the ink however it is painted (a clip aside).
        partridge_engine::redact::trust_type3_for_tests(true);
        let behind = plan(e, d, marks());
        partridge_engine::redact::trust_type3_for_tests(false);
        let behind = behind.unwrap();
        if seen {
            // The x-ray, or (for the banner the mark takes, whose removal shows the white glyph
            // on the page) the look of the page around what went.
            let why: Vec<Refusal> = behind.refusals.iter().map(|r| r.why).collect();
            assert!(
                why == [Refusal::InkUnderMark] || why == [Refusal::Collateral],
                "{name}: {why:?}"
            );
            assert!(!behind.applies(), "{name}");
        } else {
            assert!(behind.refusals.is_empty(), "{name}: {behind:?}");
        }
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

#[test]
fn the_check_never_calls_a_region_clean_over_a_glyph_that_paints_outside_its_box() {
    let region = [130.0, 130.0, 200.0, 200.0];
    let spec = CheckSpec {
        regions: vec![partridge_protocol::CheckRegion {
            page: 0,
            rect: region,
            fill: [0, 0, 0],
        }],
        ..CheckSpec::default()
    };
    let mut guard = engine();
    let e = &mut guard.0;
    for (name, content, seen) in unseen_paints() {
        // The box over the region, as a redaction draws it, and the glyph under it.
        let raw = type3_painted(&format!("{content} 0 g 130 130 70 70 re f"));
        let d = open(e, &raw, None).unwrap();
        let written = save_all(e, d);
        let _ = ask(e, RequestBody::Close { doc: d });
        let verdict = check(e, &written, &spec);
        assert_ne!(verdict, Verdict::Clean, "{name}");
        // The x-ray alone (the rule for such glyphs off) counts the ink however it is painted.
        partridge_engine::redact::trust_type3_for_tests(true);
        let xray = check(e, &written, &spec);
        partridge_engine::redact::trust_type3_for_tests(false);
        let drawn = matches!(&xray, Verdict::Found(f) if f
            .iter()
            .any(|f| f.place == partridge_protocol::Place::RegionDrawing));
        assert_eq!(drawn, seen, "{name}: {xray:?}");
    }
    // An honest glyph of the same font beside the box: clean.
    let honest = doc(
        &[(
            "BT /T3 10 Tf 40 40 Td (a) Tj ET 0 g 130 130 70 70 re f",
            T3_RESOURCES,
        )],
        "",
        &type3("100 0 0 0 100 100 d1", "0 0 100 100"),
        "",
    );
    let d = open(e, &honest, None).unwrap();
    let written = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert_eq!(check(e, &written, &spec), Verdict::Clean);
}

#[test]
fn a_region_of_a_giant_page_is_drawn_at_full_resolution() {
    // A page of 5,000 points a side (more than one drawing of the whole page holds at two pixels a
    // point), the box of a redaction over the region, and a white sliver of three hundredths of a
    // point at its widest across it (allowed by what it is, a rule): drawn at full resolution, the
    // sliver shows; in one drawing of the whole page it would be too faint.
    // The region is wider and higher than one tile (2,048 pixels), and the sliver lies in the
    // last tile.
    let region = [1300.0, 1300.0, 2700.0, 2700.0];
    let spec = CheckSpec {
        regions: vec![partridge_protocol::CheckRegion {
            page: 0,
            rect: region,
            fill: [0, 0, 0],
        }],
        ..CheckSpec::default()
    };
    let giant = |content: &str| -> Vec<u8> {
        file(
            &[
                (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
                (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
                (
                    3,
                    v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 5000 5000] /Contents 4 0 R >>"),
                ),
                (4, s("", content.as_bytes())),
            ],
            "",
            false,
            &[],
        )
    };
    let mut guard = engine();
    let e = &mut guard.0;
    let box_ = "0 g 1300 1300 1400 1400 re f";
    for (content, clean) in [
        (box_.to_string(), true),
        (
            format!("{box_} 1 g 2500 1300 m 2500.03 1300 l 2500 2700 l h f"),
            false,
        ),
    ] {
        let d = open(e, &giant(&content), None).unwrap();
        let written = save_all(e, d);
        let _ = ask(e, RequestBody::Close { doc: d });
        let verdict = check(e, &written, &spec);
        if clean {
            assert_eq!(verdict, Verdict::Clean);
        } else {
            assert!(
                matches!(&verdict, Verdict::Found(f) if f.iter().any(|f| f.place == partridge_protocol::Place::RegionNotCovered)),
                "{verdict:?}"
            );
        }
    }
}

/// A document whose page 1 holds the secret under a mark and whose page 2 holds a copy that is
/// drawn as `page1` draws it, with the graphics state `/G0` (transparent) and the layer `/L1`
/// (off) among its resources.
fn unseen_copy(page1: &str) -> Vec<u8> {
    doc(
        &[
            (&text_page(), ""),
            (
                page1,
                " /Resources << /Font << /F1 3 0 R >> /ExtGState << /G0 22 0 R >> /Properties << /L1 21 0 R >> >>",
            ),
        ],
        " /OCProperties << /OCGs [21 0 R] /D << /OFF [21 0 R] >> >>",
        &[
            (21, v("<< /Type /OCG /Name (Layer) >>")),
            (22, v("<< /Type /ExtGState /ca 0 /CA 0 >>")),
        ],
        "",
    )
}

#[test]
fn a_copy_nobody_sees_is_not_shown_elsewhere_even_with_ink_in_its_box() {
    let marks = || spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])]);
    let mut guard = engine();
    let e = &mut guard.0;
    for page1 in [
        // Grey text on a grey bar.
        format!("0.5 g 30 190 330 30 re f 0.5 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
        // Transparent text over a rule.
        format!("0 g 40 203 300 2 re f q /G0 gs BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET Q"),
        // Text clipped away, over a rule.
        format!("0 g 40 203 300 2 re f q 0 0 1 1 re W n BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET Q"),
        // Text in a layer that is off, over a rule.
        format!("0 g 40 203 300 2 re f /OC /L1 BDC BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET EMC"),
        // Half of it under an opaque bar drawn after it.
        format!("BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET 0 g 120 190 200 30 re f"),
    ] {
        let raw = unseen_copy(&page1);
        let d = open(e, &raw, None).unwrap();
        let p = plan(e, d, marks()).unwrap();
        assert!(p.also_on.is_empty(), "{page1}: {:?}", p.also_on);
        assert!(!p.applies(), "{page1}: {p:?}");
        assert!(p
            .spec
            .needles
            .iter()
            .all(|n| n.kind != NeedleKind::Elsewhere));
        let _ = ask(e, RequestBody::Close { doc: d });
    }
    // A copy that is seen, over a rule and on a grey bar of another shade: shown on page 2.
    for page1 in [
        format!("0 g 40 203 300 2 re f BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
        format!("0.8 g 30 190 330 30 re f 0.2 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
    ] {
        let raw = unseen_copy(&page1);
        let d = open(e, &raw, None).unwrap();
        let p = plan(e, d, marks()).unwrap();
        assert!(p.applies(), "{page1}: {p:?}");
        assert_eq!(p.also_on, vec![1], "{page1}");
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

#[test]
fn ordinary_layouts_a_mark_takes_are_not_scattered() {
    // Two columns, one text object a line, read column by column.
    let mut two = String::new();
    for (i, w) in ["Alpha line one", "Bravo line two", "Charlie line three"]
        .iter()
        .enumerate()
    {
        two.push_str(&format!("BT /F1 12 Tf 40 {} Td ({w}) Tj ET ", 300 - 20 * i));
    }
    for (i, w) in ["Delta line four", "Echo line five", "Foxtrot line six"]
        .iter()
        .enumerate()
    {
        two.push_str(&format!(
            "BT /F1 12 Tf 220 {} Td ({w}) Tj ET ",
            300 - 20 * i
        ));
    }
    // Text turned a quarter (it reads up the page), one object a word.
    let turned = "BT /F1 14 Tf 0 1 -1 0 200 60 Tm (Golfword) Tj ET BT /F1 14 Tf 0 1 -1 0 200 140 Tm (Hotelword) Tj ET BT /F1 14 Tf 0 1 -1 0 200 220 Tm (Indiaword) Tj ET".to_string();
    // Letters drawn down the page, one object a letter, in two columns.
    let mut down = String::new();
    for (i, c) in "Juliett".chars().enumerate() {
        down.push_str(&format!(
            "BT /F1 14 Tf 100 {} Td ({c}) Tj ET ",
            300 - 16 * i
        ));
    }
    for (i, c) in "Kilo".chars().enumerate() {
        down.push_str(&format!("BT /F1 14 Tf 80 {} Td ({c}) Tj ET ", 300 - 16 * i));
    }
    // A word, a superscript drawn with `Ts`, and a word drawn narrow with `Tz`, each an object.
    let line = "BT /F1 14 Tf 40 300 Td (Lima) Tj ET BT /F1 14 Tf 5 Ts 80 300 Td (2) Tj ET BT /F1 14 Tf 60 Tz 90 300 Td (Mikeword) Tj ET".to_string();
    let mut guard = engine();
    let e = &mut guard.0;
    for (content, region) in [
        (two, [30.0, 240.0, 380.0, 320.0]),
        (turned, [180.0, 50.0, 210.0, 320.0]),
        (down, [70.0, 180.0, 120.0, 320.0]),
        (line, [30.0, 290.0, 200.0, 325.0]),
    ] {
        let raw = doc(&[(&content, "")], "", &[], "");
        let d = open(e, &raw, None).unwrap();
        let p = plan(e, d, spec(vec![user(0, region)])).unwrap();
        assert!(p.applies(), "{content}: {p:?}");
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

/// A document whose page 2 holds the secret and a redaction mark of another program over it,
/// written in place in its list of annotations; page 1 is a cover page.
fn foreign_redact_in_place() -> Vec<u8> {
    doc(
        &[
            ("BT /F1 12 Tf 40 200 Td (Cover page) Tj ET", ""),
            (
                &text_page(),
                " /Annots [<< /Type /Annot /Subtype /Redact /Rect [30 290 330 325] /IC [0 0 0] >>]",
            ),
        ],
        "",
        &[],
        "",
    )
}

#[test]
fn redaction_marks_of_another_program_written_in_place_are_offered_too() {
    let mut guard = engine();
    let e = &mut guard.0;
    let raw = foreign_redact_in_place();
    let cover = || spec(vec![user(0, [30.0, 190.0, 200.0, 215.0])]);
    // Kept: refused on its page, with the choice.
    let d = open(e, &raw, None).unwrap();
    let kept = plan(e, d, cover()).unwrap();
    assert_eq!(
        kept.refusals
            .iter()
            .map(|r| (r.page, r.why))
            .collect::<Vec<_>>(),
        vec![(1, Refusal::ForeignRedact)]
    );
    // Applied as marks: what lies under it goes, and so does the mark.
    let applied = plan(
        e,
        d,
        PlanSpec {
            foreign: ForeignRedacts::Apply,
            ..cover()
        },
    )
    .unwrap();
    assert!(applied.applies(), "{applied:?}");
    assert!(applied
        .items
        .iter()
        .any(|i| i.page == 1 && i.kind == ItemKind::Text));
    apply(e, d, applied.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, SECRET));
    assert!(!kit::text_in_file(&out, "/Redact"));
    assert!(kit::text_in_file(&out, KEPT));
    assert_eq!(check(e, &out, &applied.spec), Verdict::Clean);
    // Removed: the mark goes, what lay under it stays.
    let d = open(e, &raw, None).unwrap();
    let removed = plan(
        e,
        d,
        PlanSpec {
            foreign: ForeignRedacts::Remove,
            ..cover()
        },
    )
    .unwrap();
    assert!(removed.applies(), "{removed:?}");
    apply(e, d, removed.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, "/Redact"));
    assert!(kit::text_in_file(&out, SECRET));
    // The page with the mark marked itself, the mark applied.
    let d = open(e, &raw, None).unwrap();
    let own = plan(
        e,
        d,
        PlanSpec {
            foreign: ForeignRedacts::Apply,
            ..spec(vec![user(1, [30.0, 90.0, 330.0, 120.0])])
        },
    )
    .unwrap();
    assert!(own.applies(), "{own:?}");
    apply(e, d, own.id).unwrap();
    let out = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    assert!(!kit::text_in_file(&out, SECRET));
    assert!(!kit::text_in_file(&out, KEPT));
    assert!(!kit::text_in_file(&out, "/Redact"));
}

#[test]
fn a_region_is_held_to_the_colour_of_its_fill() {
    // A red box over the region: clean when the fill is red, not when it is blue or green.
    let raw = doc(&[("1 0 0 rg 130 130 70 70 re f", "")], "", &[], "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let written = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    for (fill, clean) in [
        ([255, 0, 0], true),
        ([0, 0, 255], false),
        ([0, 255, 0], false),
    ] {
        let spec = CheckSpec {
            regions: vec![partridge_protocol::CheckRegion {
                page: 0,
                rect: [130.0, 130.0, 200.0, 200.0],
                fill,
            }],
            ..CheckSpec::default()
        };
        let verdict = check(e, &written, &spec);
        if clean {
            assert_eq!(verdict, Verdict::Clean, "{fill:?}");
        } else {
            assert!(
                matches!(&verdict, Verdict::Found(f) if f.iter().any(|f| f.place == partridge_protocol::Place::RegionNotCovered)),
                "{fill:?}: {verdict:?}"
            );
        }
    }
}

#[test]
fn ink_in_a_form_is_drawn_as_ink_and_text_that_strokes_and_clips_is_drawn_as_it_shows() {
    let mut guard = engine();
    let e = &mut guard.0;
    let marks = || spec(vec![user(0, [130.0, 130.0, 200.0, 200.0])]);
    // The lying glyph drawn white inside a form object: behind the rule for such glyphs, the
    // x-ray still counts it.
    let mut extra = type3("100 0 0 0 100 100 d1", "1000 1000 500 500");
    extra.push((
        25,
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /Font << /T3 20 0 R >> >>",
            b"1 g BT /T3 10 Tf 40 40 Td (a) Tj ET",
        ),
    ));
    let raw = doc(
        &[(
            &format!("/Fm Do BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET"),
            " /Resources << /Font << /F1 3 0 R >> /XObject << /Fm 25 0 R >> >>",
        )],
        "",
        &extra,
        "",
    );
    let d = open(e, &raw, None).unwrap();
    partridge_engine::redact::trust_type3_for_tests(true);
    let p = plan(e, d, marks());
    partridge_engine::redact::trust_type3_for_tests(false);
    assert_eq!(
        p.unwrap()
            .refusals
            .iter()
            .map(|r| r.why)
            .collect::<Vec<_>>(),
        vec![Refusal::InkUnderMark]
    );
    let _ = ask(e, RequestBody::Close { doc: d });
    // Text that strokes and clips (render modes 5 and 6) away from a region with its box: the
    // check of the page is clean (its x-ray draws such text as it shows).
    let content = "q BT 5 Tr /F1 18 Tf 40 300 Td (Stroked and clipped) Tj ET Q q BT 6 Tr /F1 18 Tf 40 60 Td (Filled stroked clipped) Tj ET Q 0 g 130 130 70 70 re f";
    let raw = doc(&[(content, "")], "", &[], "");
    let d = open(e, &raw, None).unwrap();
    let written = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    let spec = CheckSpec {
        regions: vec![partridge_protocol::CheckRegion {
            page: 0,
            rect: [130.0, 130.0, 200.0, 200.0],
            fill: [0, 0, 0],
        }],
        ..CheckSpec::default()
    };
    assert_eq!(check(e, &written, &spec), Verdict::Clean);
}

#[test]
fn only_the_redaction_marks_written_in_place_go_with_them() {
    // A comment written in place on another page stays when the marks are removed or applied.
    let raw = doc(
        &[
            (
                "BT /F1 12 Tf 40 200 Td (Cover page) Tj ET",
                " /Annots [<< /Type /Annot /Subtype /Square /Rect [300 300 320 320] /Contents (A note in place) >>]",
            ),
            (
                &text_page(),
                " /Annots [<< /Type /Annot /Subtype /Redact /Rect [30 290 330 325] /IC [0 0 0] >>]",
            ),
        ],
        "",
        &[],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    for foreign in [ForeignRedacts::Remove, ForeignRedacts::Apply] {
        let d = open(e, &raw, None).unwrap();
        let p = plan(
            e,
            d,
            PlanSpec {
                foreign,
                ..spec(vec![user(1, [30.0, 90.0, 330.0, 120.0])])
            },
        )
        .unwrap();
        if p.applies() {
            apply(e, d, p.id).unwrap();
            let out = save_all(e, d);
            assert!(!kit::text_in_file(&out, "/Redact"), "{foreign:?}");
            assert!(kit::text_in_file(&out, "A note in place"), "{foreign:?}");
        } else {
            // A result outside the shape the check reads is refused, never written without it.
            assert!(
                p.refusals.iter().all(|r| r.why == Refusal::Unchecked),
                "{foreign:?}: {p:?}"
            );
        }
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

/// A Type 3 font (object 20, font matrix 0.01) whose glyph `a` has the procedure `proc_`.
fn type3_proc(proc_: &str) -> Vec<(u32, O)> {
    vec![
        (
            20,
            v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >> >>"),
        ),
        (21, s("", proc_.as_bytes())),
    ]
}

/// The refusals of a plan over `rect` of a page that draws the glyph `proc_` at `size` points at
/// (40, 40), with a kept line of text.
fn glyph_refusals(proc_: &str, size: u32, rect: [f32; 4]) -> Vec<Refusal> {
    let content =
        format!("BT /T3 {size} Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET");
    let raw = doc(&[(&content, T3_RESOURCES)], "", &type3_proc(proc_), "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, rect)])).unwrap();
    let _ = ask(e, RequestBody::Close { doc: d });
    if p.refusals.is_empty() {
        assert!(p.applies(), "{proc_}: {p:?}");
    }
    p.refusals.iter().map(|r| r.why).collect()
}

#[test]
fn a_glyph_just_outside_its_box_on_any_side_is_refused_and_just_inside_its_slack_is_not() {
    // At 10 pt a unit is a tenth of a point: the slack is a hundredth of the box (1 unit), less
    // than half a point. The mark takes the glyph (its box 40..50).
    let mark = [30.0, 30.0, 60.0, 60.0];
    let box_ = "100 0 0 0 100 100 d1";
    for (ink, trusted) in [
        // Fills on each side: 1.5 units out, and 0.5 units out.
        ("-1.5 0 50 50 re f", false),
        ("-0.5 0 50 50 re f", true),
        ("50 0 51.5 50 re f", false),
        ("50 0 50.5 50 re f", true),
        ("0 -1.5 50 50 re f", false),
        ("0 -0.5 50 50 re f", true),
        ("0 50 50 51.5 re f", false),
        ("0 50 50 50.5 re f", true),
        // Strokes on each side: round joins of width 3 reach 2.1 units out; of width 0.5 at half a
        // unit inside, 0.15 units in.
        ("1 j 3 w 10 0 m 90 0 l S", false),
        ("1 j 3 w 10 100 m 90 100 l S", false),
        ("1 j 3 w 0 10 m 0 90 l S", false),
        ("1 j 3 w 100 10 m 100 90 l S", false),
        ("1 j 0.5 w 10 0.5 m 90 0.5 l S", true),
        ("1 j 0.5 w 10 99.5 m 90 99.5 l S", true),
        ("1 j 0.5 w 0.5 10 m 0.5 90 l S", true),
        ("1 j 0.5 w 99.5 10 m 99.5 90 l S", true),
    ] {
        let why = glyph_refusals(&format!("{box_} {ink}"), 10, mark);
        let want: Vec<Refusal> = if trusted {
            Vec::new()
        } else {
            vec![Refusal::Type3Unmeasured]
        };
        assert_eq!(why, want, "{ink}");
    }
    // At 100 pt a unit is a point: a hundredth of the box (1 point) is more than half a point, so
    // the slack is half a point.
    let mark = [30.0, 30.0, 150.0, 150.0];
    for (ink, trusted) in [
        ("0 0 100.4 100.4 re f", true),
        ("-0.4 -0.4 100 100 re f", true),
        ("0 0 100.6 100 re f", false),
        ("0 0 100 100.6 re f", false),
        ("-0.6 0 100 100 re f", false),
        ("0 -0.6 100 100 re f", false),
    ] {
        let why = glyph_refusals(&format!("{box_} {ink}"), 100, mark);
        let want: Vec<Refusal> = if trusted {
            Vec::new()
        } else {
            vec![Refusal::Type3Unmeasured]
        };
        assert_eq!(why, want, "100 pt: {ink}");
    }
    // A wide, thin box (5,000 x 10 points at 100 pt with a font matrix of a thousandth: 50 x 0.1
    // here at 10 pt and 0.01) lends nothing of its width to its height.
    let wide = "50000 0 0 0 50000 100 d1";
    assert_eq!(
        glyph_refusals(
            &format!("{wide} 1000 300 4000 280 re f"),
            10,
            [30.0, 30.0, 400.0, 60.0]
        ),
        vec![Refusal::Type3Unmeasured]
    );
}

#[test]
fn a_thin_region_is_drawn_finer_and_never_passed_for_having_nothing_to_look_at() {
    // The lying glyph (box 40..50, ink 140..190), behind the rule for such glyphs: a mark of 2 or
    // 1.2 points over the ink, across or up, is drawn finer and sees it; one under a point tall has
    // nothing left inside to look at and is refused as too small.
    let content = format!("BT /T3 10 Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET");
    let raw = doc(
        &[(&content, T3_RESOURCES)],
        "",
        &type3("100 0 0 0 100 100 d1", "1000 1000 500 500"),
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    partridge_engine::redact::trust_type3_for_tests(true);
    for rect in [
        [150.0, 160.0, 180.0, 162.0],
        [150.0, 160.0, 180.0, 161.2],
        [160.0, 150.0, 162.0, 180.0],
        [160.0, 150.0, 161.2, 180.0],
        [150.0, 160.0, 180.0, 160.8],
    ] {
        let p = plan(e, d, spec(vec![user(0, rect)]));
        let p = p.unwrap();
        let want = if rect[3] - rect[1] < 1.0 {
            Refusal::TooSmall
        } else {
            Refusal::InkUnderMark
        };
        assert_eq!(
            p.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
            vec![want],
            "{rect:?}"
        );
    }
    // Thin marks over nothing: 2 and 1.2 points are drawn finer and pass; under a point cannot be
    // checked.
    for (rect, passes) in [
        ([150.0, 300.0, 180.0, 302.0], true),
        ([150.0, 300.0, 180.0, 301.2], true),
        ([300.0, 150.0, 301.2, 180.0], true),
        ([150.0, 300.0, 180.0, 300.8], false),
    ] {
        let p = plan(e, d, spec(vec![user(0, rect)])).unwrap();
        assert_eq!(p.refusals.is_empty(), passes, "{rect:?}: {p:?}");
    }
    partridge_engine::redact::trust_type3_for_tests(false);
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn a_thin_region_whose_finer_drawing_would_be_too_big_is_refused() {
    // A page of 1,500 points a side: one drawing of it at two pixels a point (3,000 x 3,000) is
    // allowed. A mark 2 points tall over nothing keeps 1 point inside once the x-ray's half-point
    // edge is left out, so it needs eight pixels a point up: a drawing of 3,000 x 12,000 pixels,
    // more than one drawing of a whole page may hold. It cannot be checked and is refused (on the
    // page of 400 points above, the same mark is drawn finer and passes). A mark 6 points tall
    // needs no finer drawing and passes.
    let raw = file(
        &[
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
            ),
            (
                4,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1500 1500] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"),
            ),
            (
                5,
                s(
                    "",
                    format!("BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET").as_bytes(),
                ),
            ),
        ],
        "",
        false,
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    for (rect, passes) in [
        ([150.0, 700.0, 180.0, 702.0], false),
        ([150.0, 700.0, 180.0, 706.0], true),
    ] {
        let p = plan(e, d, spec(vec![user(0, rect)])).unwrap();
        assert_eq!(p.refusals.is_empty(), passes, "{rect:?}: {p:?}");
        if !passes {
            assert_eq!(
                p.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
                vec![Refusal::InkUnderMark],
                "{rect:?}"
            );
        }
    }
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn the_check_of_a_thin_region_draws_it_finer_or_cannot_check_it() {
    let spec_of = |rect: [f32; 4]| CheckSpec {
        regions: vec![partridge_protocol::CheckRegion {
            page: 0,
            rect,
            fill: [0, 0, 0],
        }],
        ..CheckSpec::default()
    };
    let mut guard = engine();
    let e = &mut guard.0;
    // The lying glyph under a box of 2 points over its ink, behind the rule for such glyphs: the
    // x-ray sees the ink (at two pixels a point nothing would be left inside after the edge).
    let raw = type3_painted(&format!(
        "BT /T3 10 Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET 0 g 150 160 30 2 re f"
    ));
    let d = open(e, &raw, None).unwrap();
    let written = save_all(e, d);
    let _ = ask(e, RequestBody::Close { doc: d });
    partridge_engine::redact::trust_type3_for_tests(true);
    let xray = check(e, &written, &spec_of([150.0, 160.0, 180.0, 162.0]));
    partridge_engine::redact::trust_type3_for_tests(false);
    assert!(
        matches!(&xray, Verdict::Found(f) if f.iter().any(|f| f.place == partridge_protocol::Place::RegionDrawing)),
        "{xray:?}"
    );
    // A thin box over nothing: clean when drawn finer; a box too thin to hold four pixels up at
    // the finest drawing: could not check.
    let plain = |e: &mut partridge_engine::Engine, content: &str| {
        let raw = doc(&[(content, "")], "", &[], "");
        let d = open(e, &raw, None).unwrap();
        let written = save_all(e, d);
        let _ = ask(e, RequestBody::Close { doc: d });
        written
    };
    let thin = plain(
        e,
        &format!(
            "BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET 0 g 150 160 30 2 re f 0 g 150 200 30 0.1 re f"
        ),
    );
    assert_eq!(
        check(e, &thin, &spec_of([150.0, 160.0, 180.0, 162.0])),
        Verdict::Clean
    );
    assert!(matches!(
        check(e, &thin, &spec_of([150.0, 200.0, 180.0, 200.1])),
        Verdict::CouldNotCheck(_)
    ));
    // White ink under the 2-point box shows as not covered.
    let spoiled = plain(
        e,
        &format!(
            "BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET 0 g 150 160 30 2 re f 1 g 160 160.5 5 1 re f"
        ),
    );
    assert!(matches!(
        check(e, &spoiled, &spec_of([150.0, 160.0, 180.0, 162.0])),
        Verdict::Found(f) if f.iter().any(|f| f.place == partridge_protocol::Place::RegionNotCovered)
    ));
}

#[test]
fn copies_in_near_white_or_without_contrast_are_not_shown_elsewhere() {
    let marks = || spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])]);
    let mut guard = engine();
    let e = &mut guard.0;
    for (page1, seen) in [
        (
            format!("0.96 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            false,
        ),
        (
            format!("0.9 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            false,
        ),
        (
            format!("0.6 g 30 190 330 30 re f 0.5 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            false,
        ),
        (
            format!("0.7 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            true,
        ),
        (
            format!("0 0 0.6 rg BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            true,
        ),
    ] {
        let raw = unseen_copy(&page1);
        let d = open(e, &raw, None).unwrap();
        let p = plan(e, d, marks()).unwrap();
        if seen {
            assert!(p.applies(), "{page1}: {p:?}");
            assert_eq!(p.also_on, vec![1], "{page1}");
        } else {
            assert!(p.also_on.is_empty(), "{page1}: {:?}", p.also_on);
            assert!(!p.applies(), "{page1}: {p:?}");
        }
        let _ = ask(e, RequestBody::Close { doc: d });
    }
}

#[test]
fn text_of_one_run_drawn_over_itself_is_scattered_without_a_joined_needle() {
    // Two words drawn one over the other, both wholly under the mark: one run, whose joined needle
    // the run already holds (so only the run's own pieces can tell that it is scattered).
    let content = format!(
        "BT /F1 12 Tf 100 200 Td (Alpha) Tj ET BT /F1 12 Tf 101 200 Td (Omega) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET"
    );
    let raw = doc(&[(&content, "")], "", &[], "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [95.0, 195.0, 160.0, 215.0])])).unwrap();
    assert_eq!(
        p.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
        vec![Refusal::ScatteredText],
        "{p:?}"
    );
    let _ = ask(e, RequestBody::Close { doc: d });
}

#[test]
fn text_of_objects_turned_different_ways_under_one_mark_is_scattered() {
    // A word turned 15 degrees above a straight one, both under the mark (as the fragments of
    // perf_structure_forms lie): no reading order joins them as every reader does.
    let content = format!(
        "BT /F1 12 Tf 0.9659 0.2588 -0.2588 0.9659 100 200 Tm (Alpha) Tj ET BT /F1 12 Tf 100 180 Td (Omega) Tj ET BT /F1 12 Tf 40 360 Td ({KEPT}) Tj ET"
    );
    let raw = doc(&[(&content, "")], "", &[], "");
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, &raw, None).unwrap();
    let p = plan(e, d, spec(vec![user(0, [95.0, 175.0, 150.0, 225.0])])).unwrap();
    assert_eq!(
        p.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
        vec![Refusal::ScatteredText],
        "{p:?}"
    );
    // Each alone is read in order.
    for rect in [[95.0, 196.0, 150.0, 225.0], [95.0, 175.0, 150.0, 192.0]] {
        let p = plan(e, d, spec(vec![user(0, rect)])).unwrap();
        assert!(p.refusals.is_empty(), "{rect:?}: {p:?}");
    }
    let _ = ask(e, RequestBody::Close { doc: d });
}
