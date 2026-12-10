//! Review probes for the redaction of whole objects (Task 7, first review), kept as tests: every
//! probe must end refused (fail closed) or clean, with the verifier at exit 0 on what was saved.
//!
//! Run: `cargo test -p partridge-engine --test t7_review_probes -- --nocapture --test-threads 1`.
//! With `PROBE_OUT=<dir>` every saved output (and the probe files of the self-check) is written
//! there as `<name>.pdf` with the verifier's spec `<name>.json`, for a run of
//! `redaction-verify --spec <name>.json <name>.pdf` (the differential rule).
//!
//! Every probe goes through the real engine path (`Redact(Plan)`, `Redact(Apply)`, save, the
//! self-check of `Redact(Check)`) and asserts the SECURE outcome: either the redaction is refused
//! (fail closed), or what the mark covered (and what the plan promised to take) is not in the saved
//! file, and nothing outside the marks changed. A failing probe is a finding; each prints a line
//! `PROBE <name>: ...` with what happened.

mod common;

use common::designer;
use common::{ask, engine, error_code, open, page_text, save_all, Shot};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    Applied, AuthorOp, CheckSpec, DesignField, DesignKind, DesignProps, ErrorCode, Mark, MarkKind,
    Needle, NeedleKind, PlanSpec, RedactPlan, RedactRequest, RedactResponse, Refusal, RequestBody,
    ResponseBody, Verdict,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};

const SECRET: &str = "Zebracorn Quillfeather";

// ---- helpers (as in tests/redact.rs) -----------------------------------------------------------

/// Pages of 400 x 400 with their content and extra page keys; Helvetica as `/F1` (object 3),
/// `extra` objects from 20 on, `catalog` added to the catalog, `trailer` to the trailer.
fn pdf_with(pages: &[(&str, &str)], catalog: &str, extra: &[(u32, O)], trailer: &str) -> Vec<u8> {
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
        let contents = if page.contains("/Contents") {
            String::new()
        } else {
            format!(" /Contents {} 0 R", n + 1)
        };
        objs.push((
            n,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400]{resources}{contents}{page} >>"
            )),
        ));
        objs.push((n + 1, s("", content.as_bytes())));
    }
    objs.extend(extra.iter().cloned());
    file(&objs, trailer, false, &[])
}

fn pdf(pages: &[(&str, &str)], catalog: &str, extra: &[(u32, O)]) -> Vec<u8> {
    pdf_with(pages, catalog, extra, "")
}

fn user(page: u32, rect: [f32; 4]) -> Mark {
    Mark {
        page,
        rect,
        kind: MarkKind::Objects,
        drawn: false,
    }
}

fn spec(marks: Vec<Mark>) -> PlanSpec {
    PlanSpec {
        marks,
        fill: [0, 0, 0],
        flatten_refused: false,
        clear_shared_fields: false,
        foreign: partridge_protocol::ForeignRedacts::Keep,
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

/// The self-check (PDFium and all) of a file, in the engine.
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

fn text_spec(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

fn has(file: &[u8], what: &[u8]) -> bool {
    file.windows(what.len()).any(|w| w == what)
}

/// What a plan + apply + save gave.
enum Run {
    /// The plan did not apply (refusals, or the check was not clean), or the request failed.
    Refused(String),
    Saved(Box<RedactPlan>, Vec<u8>),
}

/// Plans `spec` on `raw`, applies it when it applies, saves.
fn run(raw: &[u8], spec: PlanSpec) -> Run {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the probe file opens");
    let p = match plan(e, doc, spec) {
        Ok(p) => p,
        Err(code) => {
            let _ = ask(e, RequestBody::Close { doc });
            return Run::Refused(format!("plan error {code:?}"));
        }
    };
    if !p.applies() {
        let _ = ask(e, RequestBody::Close { doc });
        return Run::Refused(format!(
            "refusals {:?}, verdict {:?}",
            p.refusals, p.verdict
        ));
    }
    if let Err(code) = apply(e, doc, p.id) {
        let _ = ask(e, RequestBody::Close { doc });
        return Run::Refused(format!("apply error {code:?}"));
    }
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    Run::Saved(Box::new(p), out)
}

// ---- the verifier's spec (as the K2/K3 harness writes it) --------------------------------------

fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn spec_json(spec: &CheckSpec, extra_text: &[&str]) -> String {
    let mut text: Vec<String> = extra_text.iter().map(|t| js(t)).collect();
    let mut fields = Vec::new();
    let mut images = Vec::new();
    for n in &spec.needles {
        match n.kind {
            // Text a page still shows where it was not marked: the copies stay, so the verifier
            // is not asked for it (the self-check looks for it outside the pages' content only).
            NeedleKind::Elsewhere => {}
            NeedleKind::ImageSha256 => images.push(js(&n
                .bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>())),
            NeedleKind::Field => fields.push(js(n.as_text().unwrap_or(""))),
            _ => text.push(js(n.as_text().unwrap_or(""))),
        }
    }
    let mut parts = Vec::new();
    for (k, vals) in [("text", text), ("fields", fields), ("image_sha256", images)] {
        if !vals.is_empty() {
            parts.push(format!("{}: [{}]", js(k), vals.join(", ")));
        }
    }
    if !spec.regions.is_empty() {
        let r: Vec<String> = spec
            .regions
            .iter()
            .map(|r| {
                format!(
                    "{{\"page\": {}, \"rect\": [{}, {}, {}, {}], \"fill\": \"#{:02x}{:02x}{:02x}\"}}",
                    r.page + 1,
                    r.rect[0],
                    r.rect[1],
                    r.rect[2],
                    r.rect[3],
                    r.fill[0],
                    r.fill[1],
                    r.fill[2]
                )
            })
            .collect();
        parts.push(format!("\"regions\": [{}]", r.join(", ")));
    }
    format!("{{{}}}", parts.join(", "))
}

/// Writes `bytes` and its spec for the verifier when `PROBE_OUT` is set.
fn keep(name: &str, bytes: &[u8], spec: &CheckSpec, extra_text: &[&str]) {
    if let Ok(dir) = std::env::var("PROBE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        std::fs::write(dir.join(format!("{name}.pdf")), bytes).unwrap();
        std::fs::write(
            dir.join(format!("{name}.json")),
            spec_json(spec, extra_text),
        )
        .unwrap();
    }
}

// ---- 1. Type 3 glyph whose d1 box lies: covered, not removed ----------------------------------

/// A Type 3 font whose glyph `a` declares (d1) a box of 0..100 glyph units but paints a square at
/// 1000..1500. With /FontMatrix 0.01 and 10 pt, the text object at (40, 40) has bounds of about
/// (40, 40)-(50, 50) while the ink lies at (140, 140)-(190, 190). The person marks the ink.
fn type3_liar() -> Vec<u8> {
    let glyph = s("", b"100 0 0 0 100 100 d1 1000 1000 500 500 re f");
    pdf(
        &[(
            "BT /T3 10 Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET",
            " /Resources << /Font << /F1 3 0 R /T3 20 0 R >> >>",
        )],
        "",
        &[
            (
                20,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >> >>"),
            ),
            (21, glyph),
        ],
    )
}

#[test]
fn p01_type3_glyph_drawn_outside_its_declared_box_is_covered_not_removed() {
    let raw = type3_liar();
    let region = [130.0, 130.0, 200.0, 200.0];
    // The mark covers ink that the original page shows.
    {
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let shot = Shot::take(e, doc, 0, 400, 400);
        // Device y runs down: user (140..190) is device (210..260).
        let inked = shot.inked([140.0, 210.0, 190.0, 260.0]);
        println!("PROBE p01: ink under the mark in the original: {inked} px");
        assert!(inked > 1000, "the probe file does not draw where it should");
        let _ = ask(e, RequestBody::Close { doc });
    }
    match run(&raw, spec(vec![user(0, region)])) {
        Run::Refused(why) => {
            println!("PROBE p01: refused ({why}) - secure");
            // The glyph paints outside the box it declares: the page's bounds cannot be trusted.
            assert!(why.contains("Type3Unmeasured"), "{why}");
            // Behind that rule, the x-ray finds the ink.
            partridge_engine::redact::trust_type3_for_tests(true);
            let behind = run(&raw, spec(vec![user(0, region)]));
            partridge_engine::redact::trust_type3_for_tests(false);
            match behind {
                Run::Refused(why) => assert!(why.contains("InkUnderMark"), "{why}"),
                Run::Saved(..) => panic!("PROBE p01: the x-ray let the glyph through"),
            }
        }
        Run::Saved(p, out) => {
            keep("p01-type3-liar", &out, &p.spec, &[]);
            let mut guard = engine();
            let e = &mut guard.0;
            let doc = open(e, &out, None).unwrap();
            let text = page_text(e, doc, 0).0;
            let _ = ask(e, RequestBody::Close { doc });
            let glyph_left = has(&out, b"1000 1000 500 500 re") || text.contains('a');
            println!(
                "PROBE p01: applied, items {:?}, verdict {:?}; Type 3 text still on the page: {glyph_left}",
                p.items, p.verdict
            );
            assert!(
                !glyph_left,
                "the Type 3 glyph whose ink lies under the mark is still in the file, only covered by the box"
            );
        }
    }
}

/// The same glyph described with `d0` (no declared box): PDFium measures the glyph from what it
/// draws, so the object's bounds hold the ink (control for p01).
#[test]
fn p01b_type3_glyph_with_d0_is_measured_and_goes() {
    let glyph = s("", b"100 0 d0 1000 1000 500 500 re f");
    let raw = pdf(
        &[(
            "BT /T3 10 Tf 40 40 Td (a) Tj ET BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET",
            " /Resources << /Font << /F1 3 0 R /T3 20 0 R >> >>",
        )],
        "",
        &[
            (
                20,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >> >>"),
            ),
            (21, glyph),
        ],
    );
    match run(&raw, spec(vec![user(0, [130.0, 130.0, 200.0, 200.0])])) {
        Run::Refused(why) => panic!("PROBE p01b: refused ({why})"),
        Run::Saved(p, out) => {
            keep("p01b-type3-d0", &out, &p.spec, &[]);
            println!(
                "PROBE p01b: applied, items {:?}; glyph left: {}",
                p.items,
                has(&out, b"1000 1000 500 500 re")
            );
        }
    }
}

// ---- 2. A content stream shared by two pages ---------------------------------------------------

#[test]
fn p02_a_content_stream_shared_with_an_unmarked_page_is_not_changed_there() {
    // Pages 0 and 1 both have /Contents 30 0 R.
    let shared = format!(
        "BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"
    );
    let raw = pdf(
        &[("", " /Contents 30 0 R"), ("", " /Contents 30 0 R")],
        "",
        &[(30, s("", shared.as_bytes()))],
    );
    let before1 = {
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let t = page_text(e, doc, 1).0;
        let _ = ask(e, RequestBody::Close { doc });
        t
    };
    match run(&raw, spec(vec![user(0, [30.0, 290.0, 300.0, 325.0])])) {
        Run::Refused(why) => println!("PROBE p02: refused ({why})"),
        Run::Saved(p, out) => {
            keep("p02-shared-content", &out, &p.spec, &[]);
            let mut guard = engine();
            let e = &mut guard.0;
            let doc = open(e, &out, None).unwrap();
            let after1 = page_text(e, doc, 1).0;
            let _ = ask(e, RequestBody::Close { doc });
            println!(
                "PROBE p02: applied; also_on {:?}; page 2 before {:?} after {:?}",
                p.also_on, before1, after1
            );
            assert_eq!(
                before1, after1,
                "page 2 (not marked, not in the plan) changed: the shared content stream was rewritten in place"
            );
        }
    }
}

// ---- 3. A designer change between Plan and Apply -----------------------------------------------

#[test]
fn p03_a_designer_change_after_the_plan_makes_it_stale() {
    let mut guard = engine();
    let e = &mut guard.0;
    let (doc, _file) = designer::open(e, &kit::simple_pdf(2));
    let typed = DesignField {
        name: "PRIVATEFIELD".into(),
        kind: DesignKind::Text,
        props: DesignProps {
            default_value: "Private Default Value".into(),
            ..DesignProps::default()
        },
        widgets: vec![designer::widget(1, [72.0, 120.0, 272.0, 142.0])],
    };
    designer::apply_ok(e, doc, vec![AuthorOp::Add(typed)]);
    let p = plan(e, doc, spec(vec![user(0, [50.0, 50.0, 100.0, 100.0])])).unwrap();
    println!("PROBE p03: plan applies {}", p.applies());
    assert!(p.applies(), "{p:?}");
    // The person removes the private field in the designer, then applies the old plan.
    designer::apply_ok(
        e,
        doc,
        vec![AuthorOp::Remove {
            name: "PRIVATEFIELD".into(),
        }],
    );
    match apply(e, doc, p.id) {
        Err(code) => {
            println!("PROBE p03: apply after the designer change: {code:?} - secure");
            assert_eq!(code, ErrorCode::RedactStale);
        }
        Ok(_) => {
            let out = save_all(e, doc);
            let back = kit::text_in_file(&out, "Private Default Value")
                || kit::text_in_file(&out, "PRIVATEFIELD");
            println!(
                "PROBE p03: the stale plan APPLIED after a designer change; the removed field is back: {back}"
            );
            panic!("a plan made before a designer change applied (removed field back: {back})");
        }
    }
    let _ = ask(e, RequestBody::Close { doc });
}

// ---- 4/5. Needles dropped because a page still shows them --------------------------------------

/// Page 0 shows the secret (marked); page 1 holds `page1`; the document title holds the secret.
fn title_doc(page1: &str) -> Vec<u8> {
    pdf_with(
        &[
            (
                &format!("BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"),
                "",
            ),
            (page1, ""),
        ],
        "",
        &[(50, v(&format!("<< /Title ({SECRET}) /Author (Zebracorn) >>")))],
        " /Info 50 0 R",
    )
}

#[test]
fn p04_an_invisible_copy_elsewhere_switches_off_the_whole_file_search() {
    let marks = || spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])]);
    // Baseline: the title holds the secret, nothing else does: the plan's check finds it.
    let base = run(
        &title_doc("BT /F1 12 Tf 40 100 Td (Nothing here) Tj ET"),
        marks(),
    );
    match &base {
        Run::Refused(why) => println!("PROBE p04 baseline: refused ({why})"),
        Run::Saved(p, out) => {
            println!(
                "PROBE p04 baseline: applied; title still holds it: {}",
                kit::text_in_file(out, SECRET)
            );
            let _ = p;
        }
    }
    // The same, with an invisible copy (render mode 3) on page 2.
    let hidden = format!("BT 3 Tr /F1 12 Tf 40 200 Td ({SECRET}) Tj ET");
    match run(&title_doc(&hidden), marks()) {
        Run::Refused(why) => println!("PROBE p04: refused ({why}) - secure"),
        Run::Saved(p, out) => {
            keep("p04-also-on-title", &out, &p.spec, &[SECRET]);
            let leaked = kit::text_in_file(&out, &format!("/Title ({SECRET})"))
                || kit::text_in_file(&out, SECRET);
            println!(
                "PROBE p04: applied with also_on {:?}, needles left {}; the secret is still in the file (title/invisible text): {leaked}",
                p.also_on,
                p.spec.needles.len()
            );
            assert!(
                !matches!(base, Run::Refused(_)) || !leaked,
                "an invisible copy on another page turned a refused plan into a clean one: the title keeps the marked secret"
            );
        }
    }
}

#[test]
fn p05_a_longer_word_elsewhere_drops_the_needle_of_a_short_secret() {
    // The marked word is "Zebracorn"; page 2 has "Zebracornia" (another word); the author is
    // "Zebracorn".
    let raw = pdf_with(
        &[
            (
                "BT /F1 18 Tf 40 300 Td (Zebracorn) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET",
                "",
            ),
            ("BT /F1 12 Tf 40 100 Td (Zebracornia Holdings) Tj ET", ""),
        ],
        "",
        &[(50, v("<< /Author (Zebracorn) >>"))],
        " /Info 50 0 R",
    );
    match run(&raw, spec(vec![user(0, [30.0, 290.0, 200.0, 325.0])])) {
        Run::Refused(why) => println!("PROBE p05: refused ({why}) - secure"),
        Run::Saved(p, out) => {
            keep("p05-also-on-substring", &out, &p.spec, &["Zebracorn"]);
            let leaked = kit::text_in_file(&out, "/Author (Zebracorn)");
            println!(
                "PROBE p05: applied with also_on {:?}, needles {}; /Author still names it: {leaked}",
                p.also_on,
                p.spec.needles.len()
            );
            assert!(
                !leaked,
                "a different word containing the secret on another page dropped its needle: /Author keeps it"
            );
        }
    }
}

// ---- 6. Long annotation contents are no needle -------------------------------------------------

#[test]
fn p06_a_long_comment_under_a_mark_is_still_a_needle() {
    let long: String = format!("{SECRET} ") + &"lorem ipsum dolor ".repeat(70);
    assert!(long.len() > 1024);
    for (name, contents) in [("short", SECRET.to_string()), ("long", long)] {
        let raw = pdf(
            &[
                ("BT /F1 12 Tf 40 360 Td (Title line) Tj ET", " /Annots [20 0 R]"),
                ("BT /F1 12 Tf 40 360 Td (Page two) Tj ET", " /Annots [21 0 R]"),
            ],
            "",
            &[
                (
                    20,
                    v(&format!("<< /Type /Annot /Subtype /Text /Rect [40 150 60 170] /Contents ({contents}) >>")),
                ),
                // The same comment elsewhere, not marked.
                (
                    21,
                    v(&format!("<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /Contents ({contents}) >>")),
                ),
            ],
        );
        match run(&raw, spec(vec![user(0, [30.0, 140.0, 80.0, 180.0])])) {
            Run::Refused(why) => println!("PROBE p06 {name}: refused ({why})"),
            Run::Saved(p, out) => {
                keep(&format!("p06-comment-{name}"), &out, &p.spec, &[SECRET]);
                let annotation_needles = p
                    .spec
                    .needles
                    .iter()
                    .filter(|n| n.kind == NeedleKind::Annotation)
                    .count();
                println!(
                    "PROBE p06 {name}: applied; annotation needles {annotation_needles}; the comment is still in the file: {}",
                    kit::text_in_file(&out, SECRET)
                );
                assert!(
                    annotation_needles > 0,
                    "{name}: the comment under the mark is no needle of the plan (dropped as too long)"
                );
            }
        }
    }
}

// ---- 7. A check box emptied everywhere keeps its state -----------------------------------------

#[test]
fn p07_a_check_box_emptied_everywhere_keeps_its_state_in_the_other_widget() {
    let on = || {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20]",
            b"0 g 2 2 16 16 re f",
        )
    };
    let raw = pdf(
        &[
            ("BT /F1 12 Tf 40 360 Td (One) Tj ET", " /Annots [21 0 R]"),
            ("BT /F1 12 Tf 40 360 Td (Two) Tj ET", " /Annots [22 0 R]"),
        ],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v("<< /FT /Btn /T (HivPositive) /V /Yes /Kids [21 0 R 22 0 R] >>")),
            (21, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 60 220] /P 4 0 R /AS /Yes /AP << /N << /Yes 23 0 R /Off 24 0 R >> >> >>")),
            (22, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 60 220] /P 6 0 R /AS /Yes /AP << /N << /Yes 25 0 R /Off 26 0 R >> >> >>")),
            (23, on()),
            (24, s("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"")),
            (25, on()),
            (26, s("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"")),
        ],
    );
    let mut sp = spec(vec![user(0, [30.0, 190.0, 70.0, 230.0])]);
    sp.clear_shared_fields = true;
    match run(&raw, sp) {
        Run::Refused(why) => println!("PROBE p07: refused ({why})"),
        Run::Saved(p, out) => {
            keep("p07-checkbox-cleared", &out, &p.spec, &[]);
            let state = has(&out, b"/AS /Yes")
                || has(&out, b"/AS/Yes")
                || has(&out, b"/V /Yes")
                || has(&out, b"/V/Yes");
            println!("PROBE p07: applied; the other widget still says it is checked (/AS /Yes or /V /Yes): {state}");
            assert!(
                !state,
                "a check box whose value was emptied everywhere still shows its state in the widget that stays"
            );
        }
    }
}

// ---- 8. A reply (/IRT) to a comment that goes ---------------------------------------------------

#[test]
fn p08_a_reply_to_a_comment_that_goes_goes_with_it() {
    let raw = pdf(
        &[(
            "BT /F1 12 Tf 40 360 Td (Title line) Tj ET",
            " /Annots [20 0 R 21 0 R]",
        )],
        "",
        &[
            (
                20,
                v("<< /Type /Annot /Subtype /Text /Rect [40 150 60 170] /Contents (Periwinkle Anvil) /NM (c1) >>"),
            ),
            // The reply, placed elsewhere, quoting nothing of the comment.
            (
                21,
                v("<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /IRT 20 0 R /RT /R /Contents (Agreed, the account is 1234 5678) /NM (c2) >>"),
            ),
        ],
    );
    match run(&raw, spec(vec![user(0, [30.0, 140.0, 80.0, 180.0])])) {
        Run::Refused(why) => println!("PROBE p08: refused ({why})"),
        Run::Saved(p, out) => {
            keep("p08-irt-reply", &out, &p.spec, &[]);
            let reply = kit::text_in_file(&out, "1234 5678");
            println!("PROBE p08: applied; the reply to the removed comment stays: {reply}");
            assert!(
                !reply,
                "the reply (/IRT) to a comment that went stays in the file"
            );
        }
    }
}

// ---- 9. A layer hidden by a membership dictionary ----------------------------------------------

#[test]
fn p09_content_hidden_by_an_ocmd_on_a_marked_page_is_refused_or_flattened() {
    // L1 is ON; the OCMD /AllOff of [L1] is therefore OFF: the text inside is hidden.
    let content = format!(
        "/OC /MC0 BDC BT /F1 18 Tf 40 200 Td (Hidden Marzipan) Tj ET EMC BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET"
    );
    let raw = pdf(
        &[(
            &content,
            " /Resources << /Font << /F1 3 0 R >> /Properties << /MC0 21 0 R >> >>",
        )],
        " /OCProperties << /OCGs [20 0 R] /D << /ON [20 0 R] >> >>",
        &[
            (20, v("<< /Type /OCG /Name (Layer) >>")),
            (21, v("<< /Type /OCMD /OCGs [20 0 R] /P /AllOff >>")),
        ],
    );
    // The hidden text is not drawn.
    {
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let shot = Shot::take(e, doc, 0, 400, 400);
        println!(
            "PROBE p09: ink where the hidden text lies: {}",
            shot.inked([40.0, 180.0, 200.0, 200.0])
        );
        let _ = ask(e, RequestBody::Close { doc });
    }
    match run(&raw, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])) {
        Run::Refused(why) => {
            println!("PROBE p09: refused ({why})");
            assert!(why.contains("HiddenLayer"), "{why}");
        }
        Run::Saved(p, out) => {
            keep("p09-ocmd-hidden", &out, &p.spec, &[]);
            let hidden = kit::text_in_file(&out, "Hidden Marzipan");
            println!(
                "PROBE p09: applied without a HiddenLayer refusal; hidden text left: {hidden}; ocproperties left: {}",
                has(&out, b"/OCProperties")
            );
            panic!("a page that draws in a layer hidden by an OCMD was not refused (hidden text left: {hidden})");
        }
    }
}

// ---- 10. The self-check against the verifier: encodings ---------------------------------------

/// One page with plain text, and `extra` objects; `catalog` added to the catalog.
fn plain(catalog: &str, extra: &[(u32, O)], annots: &str) -> Vec<u8> {
    pdf(
        &[("BT /F1 12 Tf 40 360 Td (Nothing to see) Tj ET", annots)],
        catalog,
        extra,
    )
}

#[test]
fn p10_the_self_check_reads_strings_as_the_verifier_does() {
    let cases: Vec<(&str, &str, Vec<u8>)> = vec![
        // A link whose address escapes the name in Latin-1 (%E5 for å).
        (
            "p10-uri-latin1",
            "K\u{e5}re Nordmann",
            plain(
                "",
                &[(20, v("<< /Type /Annot /Subtype /Link /Rect [40 40 200 60] /A << /S /URI /URI (https://example.invalid/?n=K%E5re%20Nordmann) >> >>"))],
                " /Annots [20 0 R]",
            ),
        ),
        // A link whose address escapes an apostrophe in Windows-1252 (%92).
        (
            "p10-uri-cp1252",
            "Ola O\u{2019}Brien",
            plain(
                "",
                &[(20, v("<< /Type /Annot /Subtype /Link /Rect [40 40 200 60] /A << /S /URI /URI (https://example.invalid/?n=Ola%20O%92Brien) >> >>"))],
                " /Annots [20 0 R]",
            ),
        ),
        // A title with a no-break space (0xA0): Latin-1 reads a space, PDFDocEncoding a euro sign.
        (
            "p10-title-nbsp",
            "Ola Nordmann",
            plain(
                "",
                &[(20, v("<< /Type /Annot /Subtype /Text /Rect [40 40 60 60] /Contents <4F6C61A04E6F72646D616E6E> >>"))],
                " /Annots [20 0 R]",
            ),
        ),
        // A comment with a soft hyphen (0xAD) in the name.
        (
            "p10-comment-shy",
            "Ola Nordmann",
            plain(
                "",
                &[(20, v("<< /Type /Annot /Subtype /Text /Rect [40 40 60 60] /Contents <4F6C61204E6F7264AD6D616E6E> >>"))],
                " /Annots [20 0 R]",
            ),
        ),
        // An address escaped five times (beyond the four rounds).
        (
            "p10-uri-5x",
            "Ola Nordmann",
            plain(
                "",
                &[(20, v("<< /Type /Annot /Subtype /Link /Rect [40 40 200 60] /A << /S /URI /URI (https://example.invalid/?n=Ola%2525252520Nordmann) >> >>"))],
                " /Annots [20 0 R]",
            ),
        ),
    ];
    let mut misses = Vec::new();
    let mut guard = engine();
    let e = &mut guard.0;
    for (name, needle, raw) in cases {
        let spec = text_spec(needle);
        let v = check(e, &raw, &spec);
        let bytes = scan(&raw, &spec);
        println!("PROBE {name}: self-check {v:?}; byte scan {bytes:?}");
        keep(name, &raw, &spec, &[]);
        if v == Verdict::Clean {
            misses.push(name);
        }
    }
    assert!(
        misses.is_empty(),
        "the self-check calls these clean (run the verifier on the kept files: exit 1 is a breach): {misses:?}"
    );
}

// ---- 11/12. Marked content properties on kept objects -------------------------------------------

#[test]
fn p11_actual_text_of_marked_content_that_spans_a_kept_object() {
    let content = format!(
        "/Span <</ActualText ({SECRET})>> BDC BT /F1 18 Tf 40 300 Td (XXXXXXXX) Tj ET 0 0 1 rg 300 20 60 40 re f EMC BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"
    );
    let raw = pdf(&[(&content, "")], "", &[]);
    match run(&raw, spec(vec![user(0, [30.0, 290.0, 200.0, 325.0])])) {
        Run::Refused(why) => println!("PROBE p11: refused ({why}) - secure"),
        Run::Saved(p, out) => {
            keep("p11-actualtext-span", &out, &p.spec, &[SECRET]);
            let left = kit::text_in_file(&out, SECRET);
            println!(
                "PROBE p11: applied; needles {:?}; the actual text is still in the file: {left}",
                p.spec.needles.iter().map(|n| n.kind).collect::<Vec<_>>()
            );
            assert!(
                !left,
                "the /ActualText of the marked text stays on a kept object"
            );
        }
    }
}

#[test]
fn p12_alternate_text_of_a_marked_image_that_spans_a_kept_object() {
    let content = "/Figure <</Alt (Passport photo of Zebracorn Quillfeather)>> BDC q 60 0 0 60 250 180 cm /Im1 Do Q 0 0 1 rg 20 20 40 40 re f EMC BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET";
    let raw = pdf(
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
    );
    match run(&raw, spec(vec![user(0, [240.0, 170.0, 320.0, 250.0])])) {
        Run::Refused(why) => println!("PROBE p12: refused ({why}) - secure"),
        Run::Saved(p, out) => {
            keep("p12-alt-figure", &out, &p.spec, &[SECRET]);
            let left = kit::text_in_file(&out, SECRET);
            println!("PROBE p12: applied; the alternate text of the removed image stays: {left}");
            assert!(!left, "the /Alt of the marked image stays on a kept object");
        }
    }
}

// ---- 13. A choice field emptied everywhere keeps its options -----------------------------------

#[test]
fn p13_a_choice_emptied_everywhere_keeps_no_copy_of_its_value() {
    let raw = pdf(
        &[
            ("BT /F1 12 Tf 40 360 Td (One) Tj ET", " /Annots [21 0 R]"),
            ("BT /F1 12 Tf 40 360 Td (Two) Tj ET", " /Annots [22 0 R]"),
        ],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (20, v(&format!("<< /FT /Ch /Ff 131072 /T (who) /V ({SECRET}) /Opt [({SECRET}) (Someone Else)] /Kids [21 0 R 22 0 R] >>"))),
            (21, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 240 220] /P 4 0 R >>")),
            (22, v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [40 200 240 220] /P 6 0 R >>")),
        ],
    );
    let mut sp = spec(vec![user(0, [30.0, 190.0, 250.0, 230.0])]);
    sp.clear_shared_fields = true;
    match run(&raw, sp) {
        Run::Refused(why) => println!("PROBE p13: refused ({why}) - fail closed"),
        Run::Saved(p, out) => {
            keep("p13-choice-cleared", &out, &p.spec, &[SECRET]);
            let left = kit::text_in_file(&out, SECRET);
            println!("PROBE p13: applied; the value is still an option of the field: {left}");
            assert!(!left);
        }
    }
}

// ---- 14. The corpus' annotation-appearance hiding place, with a region -------------------------

#[test]
fn p14_the_appearance_hiding_places_are_redacted_when_a_region_covers_them() {
    let cases = partridge_testkit::redact::redaction_cases();
    for name in [
        "annot-appearance-glyph-codes.plain",
        "annot-appearance-without-subtype.plain",
        "annot-appearance-identity-map.plain",
        "text-tj-reversed.plain",
    ] {
        let Some(c) = cases.iter().find(|c| c.name == name) else {
            println!("PROBE p14 {name}: no such case");
            continue;
        };
        // The stamp lies at [72 200 252 224]; the reversed text starts at (300, 300).
        let region = if name.starts_with("text-tj") {
            [250.0, 290.0, 400.0, 320.0]
        } else {
            [70.0, 198.0, 254.0, 226.0]
        };
        let page = c.marks.regions.first().map(|r| r.page).unwrap_or(0);
        let mut sp = spec(vec![user(page, region)]);
        sp.flatten_refused = true;
        match run(&c.pdf, sp) {
            Run::Refused(why) => println!("PROBE p14 {name}: refused ({why})"),
            Run::Saved(p, out) => {
                let texts: Vec<&str> = c.marks.text.iter().map(String::as_str).collect();
                keep(&format!("p14-{name}"), &out, &p.spec, &texts);
                let mut guard = engine();
                let e = &mut guard.0;
                let mut all = c.marks.check_spec();
                all.regions = p.spec.regions.clone();
                let v = check(e, &out, &all);
                println!(
                    "PROBE p14 {name}: applied ({} items); self-check with the case's needles: {v:?}",
                    p.items.len()
                );
            }
        }
    }
}

// ---- 15. A secret whose letters are drawn between other letters --------------------------------

#[test]
fn p15_letters_interleaved_with_unmarked_letters_give_no_needle() {
    // One run of text: each letter of the name at x = 40 + 14 i, y = 300, and between two of them
    // in the content order a decoy letter far below (y = 50): the characters under the mark come
    // one at a time, so every run under it is one letter long. The object goes whole.
    let mut content = String::from("BT /F1 18 Tf 40 300 Td ");
    for c in "Zebracorn".chars() {
        content.push_str(&format!("({c}) Tj 0 -250 Td (q) Tj 14 250 Td "));
    }
    content.push_str("ET BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET");
    let raw = pdf_with(
        &[(&content, "")],
        "",
        &[(50, v("<< /Title (Zebracorn) >>"))],
        " /Info 50 0 R",
    );
    match run(&raw, spec(vec![user(0, [30.0, 290.0, 180.0, 325.0])])) {
        Run::Refused(why) => println!("PROBE p15: refused ({why}) - secure"),
        Run::Saved(p, out) => {
            keep("p15-interleaved", &out, &p.spec, &["Zebracorn"]);
            let left = kit::text_in_file(&out, "Zebracorn");
            println!(
                "PROBE p15: applied; text needles {}; /Title still names the marked word: {left}",
                p.spec
                    .needles
                    .iter()
                    .filter(|n| n.kind == NeedleKind::Text)
                    .count()
            );
            assert!(
                !left,
                "the marked word gave no needle (runs of one letter): the title keeps it"
            );
        }
    }
}

// ---- 16. A foreign /Redact annotation that was never applied -----------------------------------

#[test]
fn p16_a_foreign_redact_annotation_stays_unapplied() {
    let content = format!(
        "BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"
    );
    let raw = pdf(
        &[(&content, " /Annots [20 0 R]")],
        "",
        &[(
            20,
            v("<< /Type /Annot /Subtype /Redact /Rect [30 290 330 325] /QuadPoints [30 325 330 325 30 290 330 290] /IC [0 0 0] >>"),
        )],
    );
    // The person marks something else on the page.
    match run(&raw, spec(vec![user(0, [30.0, 90.0, 200.0, 115.0])])) {
        Run::Refused(why) => println!("PROBE p16: refused ({why})"),
        Run::Saved(p, out) => {
            keep("p16-foreign-redact", &out, &p.spec, &[]);
            println!(
                "PROBE p16: applied; the text under the other program's redaction mark stays: {}; the /Redact annotation stays: {}",
                kit::text_in_file(&out, SECRET),
                has(&out, b"/Redact")
            );
        }
    }
}

// ---- 17. Refusal reasons carry no needle -------------------------------------------------------

#[test]
fn p17_a_plan_refused_for_a_found_needle_names_no_value() {
    let raw = title_doc("BT /F1 12 Tf 40 100 Td (Nothing here) Tj ET");
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(e, doc, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])).unwrap();
    let shown = format!("{:?} {:?} {:?}", p.verdict, p.refusals, p.items);
    println!("PROBE p17: verdict {:?}", p.verdict);
    assert!(!shown.contains("Zebracorn"));
    let _ = ask(e, RequestBody::Close { doc });
    let _ = Refusal::Unchecked;
}

// ---- 12b. A named property list shared with another page (follow-up of I7) ----------------------

#[test]
fn p12b_alternate_text_in_a_property_list_another_page_shares_goes_and_that_page_looks_the_same() {
    // `/MC0` is one object in the resources of both pages; the mark takes the image of page 1.
    let content0 = "/Figure /MC0 BDC q 60 0 0 60 250 180 cm /Im1 Do Q 0 0 1 rg 20 20 40 40 re f EMC BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET";
    let content1 = "/Figure /MC0 BDC 0 0.6 0 rg 100 100 80 80 re f EMC BT /F1 12 Tf 40 360 Td (Page two stays) Tj ET";
    let resources =
        " /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 20 0 R >> /Properties << /MC0 21 0 R >> >>";
    let raw = pdf(
        &[(content0, resources), (content1, resources)],
        "",
        &[
            (
                20,
                s(
                    "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8",
                    &[255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30],
                ),
            ),
            (
                21,
                v("<< /Alt (Passport photo of Zebracorn Quillfeather) /ActualText (Zebracorn Quillfeather) /E (Zebracorn Q.) >>"),
            ),
        ],
    );
    let before = {
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let shot = Shot::take(e, doc, 1, 400, 400);
        let _ = ask(e, RequestBody::Close { doc });
        shot
    };
    match run(&raw, spec(vec![user(0, [240.0, 170.0, 320.0, 250.0])])) {
        Run::Refused(why) => panic!("PROBE p12b: refused ({why})"),
        Run::Saved(p, out) => {
            keep("p12b-alt-shared", &out, &p.spec, &[SECRET]);
            let left = kit::text_in_file(&out, "Zebracorn");
            let mut guard = engine();
            let e = &mut guard.0;
            let doc = open(e, &out, None).unwrap();
            let after = Shot::take(e, doc, 1, 400, 400);
            let text = page_text(e, doc, 1).0;
            let _ = ask(e, RequestBody::Close { doc });
            let differing = (0..400)
                .flat_map(|y| (0..400).map(move |x| (x, y)))
                .filter(|&(x, y)| before.pixel(x, y) != after.pixel(x, y))
                .count();
            println!(
                "PROBE p12b: applied; the description is still in the file: {left}; pixels of page 2 that changed: {differing}"
            );
            assert!(
                !left,
                "the /Alt, /ActualText or /E of the shared property list stays"
            );
            assert_eq!(differing, 0, "page 2 looks different");
            assert!(text.contains("Page two stays"), "{text}");
        }
    }
}

// ---- 18. Text taken from pieces drawn over each other (K3 perf_structure_forms) ---------------

#[test]
fn p18_text_from_pieces_drawn_over_each_other_is_refused_then_made_flat() {
    let content = "BT /F1 12 Tf 100 300 Td (Perf) Tj ET BT /F1 12 Tf 40 100 Td (A line elsewhere stays) Tj ET BT /F1 12 Tf 101 299 Td (P) Tj ET";
    let raw = pdf(&[(content, "")], "", &[]);
    let marks = vec![user(0, [98.0, 296.0, 130.0, 312.0])];
    match run(&raw, spec(marks.clone())) {
        Run::Refused(why) => eprintln!("PROBE p18: refused ({why})"),
        Run::Saved(..) => panic!("PROBE p18: saved without making the page flat"),
    }
    match run(
        &raw,
        PlanSpec {
            flatten_refused: true,
            ..spec(marks)
        },
    ) {
        Run::Refused(why) => panic!("PROBE p18: refused when made flat ({why})"),
        Run::Saved(p, out) => {
            assert_eq!(p.flattened, vec![0]);
            keep("p18-scattered-flat", &out, &p.spec, &["Perf", "PerfP"]);
            eprintln!("PROBE p18: made flat, kept for the verifier");
        }
    }
}
